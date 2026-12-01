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

#[cfg(test)]
mod tests {
    use super::start_with_input;
    use std::io;
    use std::thread;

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
