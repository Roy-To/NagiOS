use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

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
    pub(super) monotonic_ns: Option<u64>,
}

/// One pass reads no more than the kernel can hold for this reader, so a key
/// that never stops cannot postpone the liveness checks or the next frame.
pub(super) const KEY_BATCH_RECORDS: usize = 64;

/// One keyboard read. `Other` consumed a record that is not a key edge, so
/// more records may follow; `Quiet` found nothing to read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum KeyRecord {
    Quiet,
    Other,
    Key(AppKey),
    SyncLost,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum KeyBatchEnd {
    Quiet,
    Limit,
    SyncLost,
    Close,
    /// The keyboard could not be read. Keys read before that are still queued.
    Failed,
}

#[derive(Default)]
pub(super) struct AppKeyInput {
    pending: VecDeque<AppKey>,
    pressed: BTreeSet<u16>,
    resetting: bool,
    lost_after_pending: bool,
}

impl AppKeyInput {
    pub(super) fn queue(&mut self, key: AppKey) {
        debug_assert!(!self.resetting && !self.lost_after_pending);
        self.pending.push_back(key);
    }

    /// Queue the records that are already waiting, in order. Only the first
    /// read may wait. The batch stops at a sync loss, and at a key that closes
    /// the app: that key is consumed and everything after it stays unread.
    ///
    /// Call this only after `flush` returned `true`, which bounds the queue to
    /// one batch.
    pub(super) fn read_batch(
        &mut self,
        wait: Duration,
        closes_app: impl Fn(AppKey) -> bool,
        mut read: impl FnMut(Duration) -> io::Result<KeyRecord>,
    ) -> KeyBatchEnd {
        debug_assert!(self.pending.is_empty());
        let mut wait = wait;
        for _ in 0..KEY_BATCH_RECORDS {
            match read(std::mem::take(&mut wait)) {
                Ok(KeyRecord::Quiet) => return KeyBatchEnd::Quiet,
                Ok(KeyRecord::Other) => {}
                Ok(KeyRecord::Key(key)) if closes_app(key) => return KeyBatchEnd::Close,
                Ok(KeyRecord::Key(key)) => self.queue(key),
                Ok(KeyRecord::SyncLost) => {
                    // The keys read before the loss are intact and go first.
                    self.lost_after_pending = true;
                    return KeyBatchEnd::SyncLost;
                }
                Err(_) => return KeyBatchEnd::Failed,
            }
        }
        KeyBatchEnd::Limit
    }

    pub(super) fn reset_after_sync_loss(&mut self) {
        // Key events already accepted by the FIFO precede the synthetic
        // releases. A key still held only in the producer was never sent.
        self.pending.clear();
        self.resetting = !self.pressed.is_empty();
    }

    /// Forward the remaining keys in order until they are handed off or the
    /// close deadline expires. The caller then cancels I/O and retires the app.
    pub(super) fn finish_close(
        &mut self,
        worker: &SyncSender<AppKey>,
        deadline: Instant,
        now: Instant,
    ) -> Result<bool, mpsc::SendError<AppKey>> {
        if now >= deadline {
            return Ok(true);
        }
        self.flush(worker)
    }

    /// Hand over queued keys until the worker queue is full. Returns `true`
    /// once nothing is left, including the releases that follow a sync loss.
    pub(super) fn flush(
        &mut self,
        worker: &SyncSender<AppKey>,
    ) -> Result<bool, mpsc::SendError<AppKey>> {
        self.flush_with(|key| Ok(flush_input(&mut Some(key), worker)?.is_some()))
    }

    pub(super) fn flush_with<E>(
        &mut self,
        mut send: impl FnMut(AppKey) -> Result<bool, E>,
    ) -> Result<bool, E> {
        loop {
            if self.pending.is_empty() {
                if std::mem::take(&mut self.lost_after_pending) {
                    self.reset_after_sync_loss();
                }
                self.resetting &= !self.pressed.is_empty();
                if self.resetting {
                    self.pending
                        .extend(self.pressed.first().map(|&code| AppKey {
                            code,
                            pressed: false,
                            monotonic_ns: None,
                        }));
                }
            }
            let Some(key) = self.pending.front().copied() else {
                return Ok(true);
            };
            if !send(key)? {
                return Ok(false);
            }
            self.pending.pop_front();
            if key.pressed {
                self.pressed.insert(key.code);
            } else {
                self.pressed.remove(&key.code);
            }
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

    /// Recheck the frame stream at the delivery boundary, after dequeuing input.
    pub(super) fn dispatch_if_current<R>(&self, dispatch: impl FnOnce() -> R) -> Option<R> {
        (!self.is_terminal()).then(dispatch)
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
    feature = "linux-settings-surface",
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
        flush_input, start_with_input, wait_for_return, with_nonblocking_socket, AppKey,
        AppKeyInput, KeyBatchEnd, KeyRecord, LatestFrame, KEY_BATCH_RECORDS,
    };
    use std::collections::VecDeque;
    use std::io;
    use std::thread;
    use std::time::Duration;

    const WAIT: Duration = Duration::from_millis(10);
    const SHIFT: u16 = 42;
    const ESCAPE: u16 = 1;

    const fn key(code: u16, pressed: bool) -> AppKey {
        AppKey {
            code,
            pressed,
            monotonic_ns: None,
        }
    }

    /// The kernel's evdev client buffer: unread records are thrown away and
    /// replaced by one loss marker when a new record does not fit.
    #[derive(Default)]
    struct Evdev {
        records: VecDeque<KeyRecord>,
        waits: Vec<Duration>,
    }

    impl Evdev {
        const CAPACITY: usize = 64;

        fn push(&mut self, record: KeyRecord) {
            if self.records.len() == Self::CAPACITY {
                self.records.clear();
                self.records.push_back(KeyRecord::SyncLost);
            }
            self.records.push_back(record);
        }

        /// One key edge as a PS/2 keyboard reports it: scan code, key, sync.
        fn edge(&mut self, edge: AppKey) {
            self.push(KeyRecord::Other);
            self.push(KeyRecord::Key(edge));
            self.push(KeyRecord::Other);
        }

        fn read(&mut self, wait: Duration) -> io::Result<KeyRecord> {
            self.waits.push(wait);
            Ok(self.records.pop_front().unwrap_or(KeyRecord::Quiet))
        }
    }

    fn read_all(input: &mut AppKeyInput, evdev: &mut Evdev) -> KeyBatchEnd {
        input.read_batch(WAIT, |_| false, |wait| evdev.read(wait))
    }

    #[test]
    fn queued_records_are_read_in_order_up_to_the_batch_limit() {
        assert_eq!(KEY_BATCH_RECORDS, 64);
        let edges: Vec<_> = (0..KEY_BATCH_RECORDS as u16 + 1)
            .map(|index| key(100 + index / 2, index % 2 == 0))
            .collect();
        let mut evdev = Evdev::default();
        evdev
            .records
            .extend(edges.iter().copied().map(KeyRecord::Key));
        let (send, receive) = std::sync::mpsc::sync_channel(KEY_BATCH_RECORDS + 1);
        let mut input = AppKeyInput::default();

        assert_eq!(read_all(&mut input, &mut evdev), KeyBatchEnd::Limit);
        assert_eq!(evdev.records.len(), 1, "the 65th record stays queued");
        assert!(input.flush(&send).unwrap());
        assert_eq!(
            receive.try_iter().collect::<Vec<_>>(),
            edges[..KEY_BATCH_RECORDS]
        );

        assert_eq!(read_all(&mut input, &mut evdev), KeyBatchEnd::Quiet);
        assert!(input.flush(&send).unwrap());
        assert_eq!(
            receive.try_iter().collect::<Vec<_>>(),
            edges[KEY_BATCH_RECORDS..]
        );
    }

    #[test]
    fn only_the_first_record_of_a_batch_is_waited_for() {
        let mut evdev = Evdev::default();
        evdev.edge(key(30, true));
        let mut input = AppKeyInput::default();
        assert_eq!(read_all(&mut input, &mut evdev), KeyBatchEnd::Quiet);
        assert_eq!(
            evdev.waits,
            [WAIT, Duration::ZERO, Duration::ZERO, Duration::ZERO]
        );

        let (send, _receive) = std::sync::mpsc::sync_channel(1);
        assert!(input.flush(&send).unwrap());
        evdev.waits.clear();
        assert_eq!(read_all(&mut input, &mut evdev), KeyBatchEnd::Quiet);
        assert_eq!(evdev.waits, [WAIT], "an idle keyboard is polled once");
    }

    #[test]
    fn a_slow_painter_keeps_every_key_typed_at_32_characters_a_second() {
        // Virtual time: every pass paints for 80 ms before it reads. Each
        // character is a press and a release, six records, every 31.25 ms.
        let mut evdev = Evdev::default();
        let mut input = AppKeyInput::default();
        let (send, receive) = std::sync::mpsc::sync_channel(16);
        let typed: Vec<_> = (0..500u16)
            .flat_map(|index| [key(index, true), key(index, false)])
            .collect();
        let (mut sent, mut received, mut losses) = (0, Vec::new(), 0);
        for pass in 1..=2_000u64 {
            while sent < typed.len() && sent as u64 * 15_625 <= pass * 80_000 {
                evdev.edge(typed[sent]);
                sent += 1;
            }
            if input.flush(&send).unwrap()
                && read_all(&mut input, &mut evdev) == KeyBatchEnd::SyncLost
            {
                losses += 1;
            }
            received.extend(receive.try_iter());
        }
        assert_eq!(losses, 0);
        assert!(
            received == typed,
            "{} of {} edges",
            received.len(),
            typed.len()
        );
    }

    #[test]
    fn close_drain_stops_at_deadline_with_a_full_worker_queue() {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let first = key(30, true);
        let pending = key(30, false);
        send.try_send(first).unwrap();
        let mut input = AppKeyInput::default();
        input.queue(pending);

        let now = super::Instant::now();
        let deadline = now + WAIT;
        assert!(!input.finish_close(&send, deadline, now).unwrap());
        assert!(input.finish_close(&send, deadline, deadline).unwrap());
        assert_eq!(receive.try_recv().unwrap(), first);
        assert!(receive.try_recv().is_err());
    }

    #[test]
    fn close_drain_preserves_input_order_when_the_worker_makes_progress() {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let mut input = AppKeyInput::default();
        let mut evdev = Evdev::default();
        let edges = [key(30, true), key(30, false)];
        for edge in edges {
            evdev.edge(edge);
        }
        evdev.edge(key(ESCAPE, true));
        evdev.edge(key(48, true));
        assert_eq!(
            input.read_batch(WAIT, |key| key.code == ESCAPE, |wait| evdev.read(wait)),
            KeyBatchEnd::Close
        );

        let now = super::Instant::now();
        let deadline = now + WAIT;
        assert!(!input.finish_close(&send, deadline, now).unwrap());
        assert_eq!(receive.try_recv().unwrap(), edges[0]);
        assert!(input.finish_close(&send, deadline, now).unwrap());
        assert_eq!(receive.try_recv().unwrap(), edges[1]);
        assert!(receive.try_recv().is_err());
        assert!(evdev.records.contains(&KeyRecord::Key(key(48, true))));
    }

    #[test]
    fn a_full_worker_queue_keeps_the_rest_of_the_batch_in_order() {
        let mut evdev = Evdev::default();
        let edges = [key(30, true), key(48, true), key(30, false), key(48, false)];
        for edge in edges {
            evdev.edge(edge);
        }
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let mut input = AppKeyInput::default();
        assert_eq!(read_all(&mut input, &mut evdev), KeyBatchEnd::Quiet);
        for (index, edge) in edges.into_iter().enumerate() {
            assert_eq!(input.flush(&send).unwrap(), index == edges.len() - 1);
            assert_eq!(receive.try_recv().unwrap(), edge);
        }
        assert!(input.flush(&send).unwrap());
        assert!(receive.try_recv().is_err());
    }

    #[test]
    fn sync_loss_delivers_the_keys_read_before_it_then_releases_the_held_ones() {
        let mut evdev = Evdev::default();
        evdev.edge(key(SHIFT, true));
        evdev.edge(key(30, true));
        evdev.edge(key(30, false));
        evdev.edge(key(48, true));
        evdev.push(KeyRecord::SyncLost);
        evdev.edge(key(46, true));
        // A one-slot queue also covers a loss that waits behind the batch.
        for capacity in [1, 16] {
            let mut evdev = Evdev {
                records: evdev.records.clone(),
                waits: Vec::new(),
            };
            let (send, receive) = std::sync::mpsc::sync_channel(capacity);
            let mut input = AppKeyInput::default();
            let mut received = Vec::new();
            assert_eq!(read_all(&mut input, &mut evdev), KeyBatchEnd::SyncLost);
            assert_eq!(evdev.records.len(), 3, "nothing after the loss is read");
            while !input.flush(&send).unwrap() {
                received.extend(receive.try_iter());
            }
            assert_eq!(read_all(&mut input, &mut evdev), KeyBatchEnd::Quiet);
            while !input.flush(&send).unwrap() {
                received.extend(receive.try_iter());
            }
            received.extend(receive.try_iter());
            assert_eq!(
                received,
                [
                    key(SHIFT, true),
                    key(30, true),
                    key(30, false),
                    key(48, true),
                    key(SHIFT, false),
                    key(48, false),
                    key(46, true),
                ]
            );
        }
    }

    #[test]
    fn a_closing_key_ends_the_batch_and_leaves_later_keys_for_the_desktop() {
        let mut evdev = Evdev::default();
        evdev.edge(key(28, true));
        evdev.edge(key(ESCAPE, true));
        evdev.edge(key(ESCAPE, false));
        let (send, receive) = std::sync::mpsc::sync_channel(16);
        let mut input = AppKeyInput::default();
        let end = input.read_batch(
            WAIT,
            |key| key.code == ESCAPE && key.pressed,
            |wait| evdev.read(wait),
        );
        assert_eq!(end, KeyBatchEnd::Close);
        assert!(input.flush(&send).unwrap());
        assert_eq!(receive.try_iter().collect::<Vec<_>>(), [key(28, true)]);
        assert_eq!(
            evdev.records,
            [
                KeyRecord::Other,
                KeyRecord::Other,
                KeyRecord::Key(key(ESCAPE, false)),
                KeyRecord::Other
            ]
        );
    }

    #[test]
    fn a_read_error_or_a_finished_worker_ends_input_after_the_keys_already_read() {
        let mut input = AppKeyInput::default();
        let mut reads = 0;
        let end = input.read_batch(
            WAIT,
            |_| false,
            |_| {
                reads += 1;
                match reads {
                    1 => Ok(KeyRecord::Key(key(30, true))),
                    _ => Err(io::Error::other("keyboard is gone")),
                }
            },
        );
        assert_eq!(end, KeyBatchEnd::Failed);
        assert_eq!(reads, 2);

        let (send, receive) = std::sync::mpsc::sync_channel(16);
        assert!(input.flush(&send).unwrap());
        assert_eq!(receive.try_iter().collect::<Vec<_>>(), [key(30, true)]);

        input.queue(key(30, false));
        drop(receive);
        assert!(input.flush(&send).is_err());
    }

    #[test]
    fn input_dequeued_before_the_last_frame_is_not_dispatched_after_it() {
        let (send, input) = std::sync::mpsc::sync_channel(2);
        let frames = LatestFrame::<()>::new();
        let mut dispatched = Vec::new();
        for event in [key(30, true), key(30, false)] {
            send.send(event).unwrap();
        }

        let press = input.try_recv().unwrap();
        assert_eq!(
            frames.dispatch_if_current(|| dispatched.push(press)),
            Some(())
        );
        let release = input.try_recv().unwrap();
        frames.mark_terminal();
        assert_eq!(
            frames.dispatch_if_current(|| dispatched.push(release)),
            None
        );
        assert_eq!(dispatched, [key(30, true)]);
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
            monotonic_ns: None,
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
            monotonic_ns: None,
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
            monotonic_ns: None,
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
