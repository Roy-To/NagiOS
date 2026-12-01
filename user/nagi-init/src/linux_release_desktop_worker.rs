use std::collections::BTreeSet;
use std::io;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::Mutex;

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

pub(super) struct LatestFrame<T>(Mutex<Option<T>>);

impl<T> LatestFrame<T> {
    pub(super) fn new() -> Self {
        Self(Mutex::new(None))
    }

    pub(super) fn publish(&self, frame: T) {
        let previous = self.0.lock().unwrap().replace(frame);
        drop(previous);
    }

    pub(super) fn take(&self) -> Option<T> {
        self.0.lock().unwrap().take()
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

#[cfg(test)]
mod tests {
    use super::{
        flush_input, start_with_input, wait_for_return, with_nonblocking_socket, AppKey,
        AppKeyInput, LatestFrame,
    };
    use std::io;
    use std::thread;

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
