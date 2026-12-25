use std::collections::BTreeSet;
use std::io;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Mutex, MutexGuard};

/// Transfer the input only after the worker has started, so a failed launch
/// cannot drop it along with the thread closure.
pub(super) fn start_with_input<T, W>(
    input: T,
    start: impl FnOnce(Receiver<T>) -> io::Result<W>,
) -> Result<W, (T, Option<W>)> {
    let (send, receive) = mpsc::channel();
    let worker = match start(receive) {
        Ok(worker) => worker,
        Err(_) => return Err((input, None)),
    };
    match send.send(input) {
        Ok(()) => Ok(worker),
        Err(error) => Err((error.0, Some(worker))),
    }
}

/// Keep waiting for the same owner after the diagnostic grace period. A
/// disconnected sender is the only terminal outcome without a returned value.
pub(super) fn wait_for_return<T>(
    returned: &Receiver<T>,
    grace: std::time::Duration,
    delayed: impl FnOnce(),
) -> Result<T, mpsc::RecvError> {
    match returned.recv_timeout(grace) {
        Ok(value) => Ok(value),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            delayed();
            returned.recv()
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(mpsc::RecvError),
    }
}

/// Keep retrying a caller-supplied safety action while waiting for the same
/// worker owner to return after the diagnostic grace period.
pub(super) fn wait_for_return_while_retrying<T>(
    returned: &Receiver<T>,
    grace: std::time::Duration,
    delayed: impl FnOnce(),
    mut retry: impl FnMut(),
) -> Result<T, mpsc::RecvError> {
    let deadline = std::time::Instant::now() + grace;
    let mut delayed = Some(delayed);
    loop {
        match returned.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(value) => return Ok(value),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(mpsc::RecvError),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if std::time::Instant::now() >= deadline {
                    if let Some(delayed) = delayed.take() {
                        delayed();
                    }
                }
                retry();
            }
        }
    }
}

/// Keep a key in FIFO order when the bounded worker queue is temporarily full.
pub(super) fn flush_input<T: Copy>(
    pending: &mut Option<T>,
    worker: &SyncSender<T>,
) -> Result<Option<T>, mpsc::SendError<T>> {
    let Some(input) = *pending else {
        return Ok(None);
    };
    match worker.try_send(input) {
        Ok(()) => Ok(pending.take()),
        Err(TrySendError::Full(_)) => Ok(None),
        Err(TrySendError::Disconnected(input)) => Err(mpsc::SendError(input)),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct AppKey {
    pub(super) code: u16,
    pub(super) pressed: bool,
}

#[derive(Default)]
pub(super) struct AppKeyInput {
    pending: Option<AppKey>,
    pressed: BTreeSet<u16>,
    resetting: bool,
}

impl AppKeyInput {
    pub(super) fn queue(&mut self, key: AppKey) {
        debug_assert!(self.pending.is_none() && !self.resetting);
        self.pending = Some(key);
    }

    pub(super) fn reset_after_sync_loss(&mut self) {
        // Key events already accepted by the FIFO precede the synthetic
        // releases. A key still held only in the producer was never sent.
        self.pending = None;
        self.resetting = !self.pressed.is_empty();
    }

    pub(super) fn flush(
        &mut self,
        worker: &SyncSender<AppKey>,
    ) -> Result<bool, mpsc::SendError<AppKey>> {
        if self.resetting && self.pending.is_none() {
            self.pending = self.pressed.first().map(|&code| AppKey {
                code,
                pressed: false,
            });
        }
        if let Some(key) = flush_input(&mut self.pending, worker)? {
            if key.pressed {
                self.pressed.insert(key.code);
            } else {
                self.pressed.remove(&key.code);
            }
        }
        self.resetting &= !self.pressed.is_empty();
        Ok(self.pending.is_none() && !self.resetting)
    }
}

/// The next key for the app. A key that is still queued when the app may show
/// no more frames is thrown away.
pub(super) fn next_key<Key, Frame>(
    input: &Receiver<Key>,
    frames: &LatestFrame<Frame>,
) -> Result<Key, mpsc::TryRecvError> {
    loop {
        let key = input.try_recv()?;
        if !frames.is_terminal() {
            return Ok(key);
        }
    }
}

struct LatestFrameState<T> {
    frame: Option<T>,
    terminal: bool,
}

pub(super) struct LatestFrame<T>(Mutex<LatestFrameState<T>>);

impl<T> LatestFrame<T> {
    pub(super) fn new() -> Self {
        Self(Mutex::new(LatestFrameState {
            frame: None,
            terminal: false,
        }))
    }

    pub(super) fn publish(&self, frame: T) {
        let mut state = self.lock();
        if state.terminal {
            return;
        }
        let previous = state.frame.replace(frame);
        drop(previous);
    }

    pub(super) fn take(&self) -> Option<T> {
        let mut state = self.lock();
        if state.terminal {
            None
        } else {
            state.frame.take()
        }
    }

    pub(super) fn mark_terminal(&self) {
        let mut state = self.lock();
        state.terminal = true;
        state.frame = None;
    }

    pub(super) fn is_terminal(&self) -> bool {
        self.lock().terminal
    }

    fn lock(&self) -> MutexGuard<'_, LatestFrameState<T>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub(super) struct LatestFrameTerminalGuard<'a, T>(&'a LatestFrame<T>);

impl<'a, T> LatestFrameTerminalGuard<'a, T> {
    pub(super) fn new(frames: &'a LatestFrame<T>) -> Self {
        Self(frames)
    }
}

impl<T> Drop for LatestFrameTerminalGuard<'_, T> {
    fn drop(&mut self) {
        self.0.mark_terminal();
    }
}

/// The stream and its duplicated server endpoint share the blocking mode.
pub(super) fn with_nonblocking_socket<T>(
    stream: &std::os::unix::net::UnixStream,
    effect: impl FnOnce() -> T,
) -> io::Result<T> {
    stream.set_nonblocking(true)?;
    let result = effect();
    stream.set_nonblocking(false)?;
    Ok(result)
}

#[cfg(any(
    feature = "linux-files-app",
    feature = "linux-notes-app",
    feature = "linux-calendar-app",
    feature = "linux-home-app",
    test
))]
pub(super) mod files {
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    pub(in super::super) struct OwnerWorker<Owner> {
        control: UnixStream,
        worker: Option<JoinHandle<()>>,
        stopped: Arc<AtomicBool>,
        // Replicate the worker's ownership until exact reap and worker exit
        // have both been confirmed, including if the worker exits first.
        _owner: Arc<Owner>,
    }

    impl<Owner: Send + Sync + 'static> OwnerWorker<Owner> {
        pub(in super::super) fn start(
            owner: Owner,
            socket: UnixStream,
            serve: impl FnOnce(&Owner, &UnixStream, &AtomicBool) + Send + 'static,
        ) -> Result<Self, Arc<Owner>> {
            let owner = Arc::new(owner);
            let Ok(control) = socket.try_clone() else {
                return Err(owner);
            };
            if socket.set_nonblocking(true).is_err() {
                return Err(owner);
            }
            let stopped = Arc::new(AtomicBool::new(false));
            let worker_stop = Arc::clone(&stopped);
            let worker_owner = Arc::clone(&owner);
            let Ok(worker) = thread::Builder::new()
                .name("nagi-files-owner".into())
                .spawn(move || {
                    let socket = ShutdownOnDrop(socket);
                    serve(&worker_owner, &socket.0, &worker_stop);
                })
            else {
                return Err(owner);
            };
            Ok(Self {
                control,
                worker: Some(worker),
                stopped,
                _owner: owner,
            })
        }
    }

    impl<Owner> OwnerWorker<Owner> {
        pub(in super::super) fn stop(&self) {
            self.stopped.store(true, Ordering::Release);
            let _ = self.control.shutdown(Shutdown::Both);
        }

        /// A blocked Data operation cannot postpone exact reap. With uncertain
        /// reap the caller retains the entire worker and owner in its fence.
        /// A panic confirms thread exit, but cannot report operation success.
        pub(in super::super) fn reap_and_wait<E>(
            &mut self,
            reap: impl FnOnce() -> Result<(), E>,
            grace: Duration,
            delayed: impl FnOnce(),
            mut retry: impl FnMut(),
        ) -> Result<bool, E> {
            self.stop();
            reap()?;
            let Some(worker) = self.worker.take() else {
                return Ok(true);
            };
            let start = Instant::now();
            let mut delayed = Some(delayed);
            while !worker.is_finished() {
                if start.elapsed() >= grace {
                    if let Some(delayed) = delayed.take() {
                        delayed();
                    }
                }
                retry();
                thread::park_timeout(Duration::from_millis(10));
            }
            Ok(worker.join().is_ok())
        }
    }

    impl<Owner> Drop for OwnerWorker<Owner> {
        fn drop(&mut self) {
            self.stop();
        }
    }

    struct ShutdownOnDrop(UnixStream);

    impl Drop for ShutdownOnDrop {
        fn drop(&mut self) {
            let _ = self.0.shutdown(Shutdown::Both);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        flush_input, next_key, start_with_input, wait_for_return, with_nonblocking_socket, AppKey,
        AppKeyInput, LatestFrame,
    };
    use std::io;
    use std::thread;

    #[test]
    fn queued_keys_are_dropped_after_the_last_frame() {
        use std::sync::mpsc::{sync_channel, TryRecvError};

        let (send, input) = sync_channel(16);
        let frames = LatestFrame::<()>::new();
        for key in 1..=3 {
            send.send(key).unwrap();
        }
        assert_eq!(next_key(&input, &frames), Ok(1));
        frames.mark_terminal();
        assert_eq!(next_key(&input, &frames), Err(TryRecvError::Empty));
        assert_eq!(next_key(&input, &frames), Err(TryRecvError::Empty));
        assert!(input.try_recv().is_err(), "nothing is left in the queue");
        drop(send);
        let ended = next_key(&input, &frames);
        assert_eq!(ended, Err(TryRecvError::Disconnected));
    }

    #[test]
    fn files_reaps_the_child_while_the_data_worker_is_blocked() {
        use super::files::OwnerWorker;
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;
        use std::sync::{mpsc, Arc};
        use std::time::Duration;

        let (socket, mut peer) = UnixStream::pair().unwrap();
        let owner = Arc::new(());
        let retained = Arc::downgrade(&owner);
        let (started, in_data_io) = mpsc::channel();
        let (unblock, blocked) = mpsc::channel();
        let mut worker = OwnerWorker::start(owner, socket, move |_, socket, _| {
            started.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(socket.try_clone().unwrap().write_all(b"reply").is_err());
        })
        .unwrap();
        in_data_io.recv_timeout(Duration::from_secs(1)).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();

        assert_eq!(
            worker.reap_and_wait(
                || {
                    assert_eq!(peer.read(&mut [0]).unwrap(), 0, "close before reap");
                    assert!(retained.upgrade().is_some());
                    Ok::<_, ()>(())
                },
                Duration::ZERO,
                || unblock.send(()).unwrap(),
                || {},
            ),
            Ok(true)
        );
        assert!(retained.upgrade().is_some());
        drop(worker);
        assert!(retained.upgrade().is_none());
    }

    #[test]
    fn files_retains_the_owner_when_the_worker_exits_before_exact_reap() {
        use super::files::OwnerWorker;
        use std::io::Read;
        use std::os::unix::net::UnixStream;
        use std::sync::Arc;
        use std::time::Duration;

        let (socket, mut peer) = UnixStream::pair().unwrap();
        let owner = Arc::new(());
        let retained = Arc::downgrade(&owner);
        let mut worker = OwnerWorker::start(owner, socket, |_, _, _| {}).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        assert_eq!(peer.read(&mut [0]).unwrap(), 0, "worker closed its socket");

        assert_eq!(
            worker.reap_and_wait(
                || Err(()),
                Duration::ZERO,
                || panic!("unconfirmed reap"),
                || panic!("unconfirmed reap retry"),
            ),
            Err(())
        );
        assert!(retained.upgrade().is_some());
        assert_eq!(
            worker.reap_and_wait(|| Ok::<_, ()>(()), Duration::from_secs(1), || {}, || {},),
            Ok(true)
        );
        drop(worker);
        assert!(retained.upgrade().is_none());
    }

    #[test]
    fn files_retries_display_safety_action_while_data_worker_drains() {
        use super::files::OwnerWorker;
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;
        use std::sync::{mpsc, Arc};
        use std::time::Duration;

        let (socket, mut peer) = UnixStream::pair().unwrap();
        let owner = Arc::new(());
        let (started, in_data_io) = mpsc::channel();
        let (unblock, blocked) = mpsc::channel();
        let mut worker = OwnerWorker::start(owner, socket, move |_, socket, _| {
            started.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(socket.try_clone().unwrap().write_all(b"reply").is_err());
        })
        .unwrap();
        in_data_io.recv_timeout(Duration::from_secs(1)).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();

        let mut retries = 0;
        assert_eq!(
            worker.reap_and_wait(
                || {
                    assert_eq!(peer.read(&mut [0]).unwrap(), 0, "close before reap");
                    Ok::<_, ()>(())
                },
                Duration::from_secs(5),
                || panic!("worker drain completed before the retry was needed"),
                || {
                    retries += 1;
                    if retries == 2 {
                        unblock.send(()).unwrap();
                    }
                },
            ),
            Ok(true)
        );
        assert_eq!(retries, 2);
    }

    #[test]
    fn sync_loss_releases_only_accepted_keys_in_fifo_order_before_new_input() {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let mut input = AppKeyInput::default();
        let pressed = AppKey {
            code: 42,
            pressed: true,
        };
        let released = AppKey {
            pressed: false,
            ..pressed
        };
        input.queue(pressed);
        assert!(input.flush(&send).unwrap());
        input.queue(AppKey {
            code: 44,
            pressed: true,
        });
        assert!(!input.flush(&send).unwrap());

        input.reset_after_sync_loss();
        assert!(!input.flush(&send).unwrap());
        assert_eq!(receive.try_recv().unwrap(), pressed);
        assert!(input.flush(&send).unwrap());
        assert_eq!(receive.try_recv().unwrap(), released);
        assert!(receive.try_recv().is_err());

        let fresh = AppKey {
            code: 45,
            pressed: true,
        };
        input.queue(fresh);
        assert!(input.flush(&send).unwrap());
        assert_eq!(receive.try_recv().unwrap(), fresh);
    }

    #[test]
    fn full_input_queue_retains_the_pending_key_and_distinguishes_disconnect() {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        send.try_send((42, true)).unwrap();
        let mut pending = Some((42, false));
        assert_eq!(flush_input(&mut pending, &send).unwrap(), None);
        assert_eq!(pending, Some((42, false)));
        assert_eq!(receive.try_recv().unwrap(), (42, true));
        assert_eq!(flush_input(&mut pending, &send).unwrap(), Some((42, false)));
        assert_eq!(pending, None);
        assert_eq!(receive.try_recv().unwrap(), (42, false));

        drop(receive);
        pending = Some((44, true));
        assert!(flush_input(&mut pending, &send).is_err());
    }

    #[test]
    fn latest_frame_replaces_pending_frames_without_replaying_stale_pixels() {
        let frames = LatestFrame::new();
        frames.publish(1);
        frames.publish(2);
        frames.publish(3);
        assert_eq!(frames.take(), Some(3));
        assert_eq!(frames.take(), None);
        frames.publish(4);
        assert_eq!(frames.take(), Some(4));
    }

    #[test]
    fn terminal_surface_discards_pending_frame_and_rejects_later_frames() {
        let frames = LatestFrame::new();
        frames.publish(17);
        frames.mark_terminal();
        frames.publish(18);
        assert!(frames.is_terminal());
        assert_eq!(frames.take(), None);
    }

    #[test]
    fn panicking_surface_worker_marks_its_frame_stream_terminal() {
        let frames = LatestFrame::new();
        frames.publish(23);
        let worker_frames = &frames;
        let result = std::panic::catch_unwind(|| {
            let _terminal = super::LatestFrameTerminalGuard::new(worker_frames);
            panic!("worker stopped unexpectedly");
        });
        assert!(result.is_err());
        assert!(frames.is_terminal());
        assert_eq!(frames.take(), None);
    }

    #[test]
    fn late_worker_hands_back_the_same_owner_after_the_grace_period() {
        let (send, returned) = std::sync::mpsc::channel();
        let owned = Box::new(19);
        let original = std::ptr::from_ref(owned.as_ref());
        let result = wait_for_return(&returned, std::time::Duration::ZERO, || {
            send.send(owned).unwrap();
        });
        assert!(std::ptr::eq(result.unwrap().as_ref(), original));
    }

    #[test]
    fn disconnected_worker_has_no_return_to_reconcile() {
        let (send, returned) = std::sync::mpsc::channel::<u8>();
        drop(send);
        assert!(wait_for_return(&returned, std::time::Duration::ZERO, || {
            panic!("confirmed disconnection is not a delay");
        })
        .is_err());
    }

    #[test]
    fn safety_action_retries_while_waiting_for_the_same_worker() {
        let (send, returned) = std::sync::mpsc::channel();
        let mut retries = 0;
        let result = super::wait_for_return_while_retrying(
            &returned,
            std::time::Duration::ZERO,
            || {},
            || {
                retries += 1;
                if retries == 2 {
                    send.send(37).unwrap();
                }
            },
        );
        assert_eq!(result, Ok(37));
        assert_eq!(retries, 2);
    }

    #[test]
    fn bounded_socket_effect_restores_blocking_reads_on_the_server_duplicate() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;
        use std::time::Duration;

        let (observer, mut peer) = UnixStream::pair().unwrap();
        let mut server = observer.try_clone().unwrap();
        let mut bytes = [0; 1];
        let result = with_nonblocking_socket(&observer, || server.read_exact(&mut bytes)).unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock);

        server
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(25));
            peer.write_all(&[41]).unwrap();
        });
        server.read_exact(&mut bytes).unwrap();
        writer.join().unwrap();
        assert_eq!(bytes, [41]);
    }

    #[test]
    fn spawn_failure_returns_the_original_input() {
        let input = Box::new(17);
        let expected = std::ptr::from_ref(input.as_ref());
        let result = start_with_input(input, |_| Err::<(), _>(io::Error::other("spawn failed")));
        let (retained, worker) = result.unwrap_err();
        assert!(std::ptr::eq(retained.as_ref(), expected));
        assert!(worker.is_none());
    }

    #[test]
    fn disconnected_worker_returns_the_original_input_and_join_handle() {
        let input = Box::new(23);
        let expected = std::ptr::from_ref(input.as_ref());
        let (retained, worker) = start_with_input(input, |receive| {
            drop(receive);
            thread::Builder::new().spawn(|| ())
        })
        .unwrap_err();
        assert!(std::ptr::eq(retained.as_ref(), expected));
        worker.unwrap().join().unwrap();
    }

    #[test]
    fn started_worker_receives_the_input() {
        let worker = start_with_input(Box::new(31), |receive| {
            thread::Builder::new().spawn(move || receive.recv().unwrap())
        })
        .unwrap();
        assert_eq!(*worker.join().unwrap(), 31);
    }
}
