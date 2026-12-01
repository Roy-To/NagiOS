use std::io;
use std::sync::mpsc::{self, Receiver};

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
    use super::{start_with_input, with_nonblocking_socket};
    use std::io;
    use std::thread;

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
