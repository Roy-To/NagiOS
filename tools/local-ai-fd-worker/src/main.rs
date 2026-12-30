//! Engine worker for a trusted launcher's verified model FD and private socket.

mod native;

use std::{
    ffi::c_int,
    fs::File,
    io::{self, Write},
    net::Shutdown,
    os::fd::{FromRawFd, OwnedFd},
    os::unix::net::UnixStream,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

use nagi_local_ai_channel::{
    read_frame, write_frame, Admission, Client, Failure, FrameError, Lifecycle, Message, Stage,
    Stop, Terminal,
};

const POLL: Duration = Duration::from_millis(2);
const WORK_BUDGET: Duration = Duration::from_secs(60);
const SEND_BUDGET: Duration = Duration::from_secs(1);

type Incoming = Result<Option<(u64, Message)>, FrameError>;

extern "C" {
    fn dup(fd: c_int) -> c_int;
}

fn inherited_fd(argument: Option<String>) -> io::Result<c_int> {
    argument
        .and_then(|value| value.parse().ok())
        .filter(|number| *number >= 3)
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

fn duplicate_inherited(fd: c_int) -> io::Result<OwnedFd> {
    // dup validates the descriptor and creates a distinct owned handle.
    let duplicate = unsafe { dup(fd) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(duplicate) })
}

fn set_up() -> io::Result<(File, u64, UnixStream)> {
    let mut arguments = std::env::args().skip(1);
    let socket = inherited_fd(arguments.next())?;
    let model = inherited_fd(arguments.next())?;
    let expected_size: u64 = arguments
        .next()
        .and_then(|value| value.parse().ok())
        .filter(|size| *size != 0)
        .ok_or(io::ErrorKind::InvalidInput)?;
    if socket == model || arguments.next().is_some() {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    let model = File::from(duplicate_inherited(model)?);
    let metadata = model.metadata()?;
    if !metadata.is_file() || metadata.len() != expected_size {
        return Err(io::ErrorKind::InvalidData.into());
    }

    let stream = UnixStream::from(duplicate_inherited(socket)?);
    stream.peer_addr()?;
    Ok((model, expected_size, stream))
}

struct DeadlineWriter<'a> {
    stream: &'a UnixStream,
    deadline: Instant,
}

impl Write for DeadlineWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let remaining = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|time| !time.is_zero())
            .ok_or(io::ErrorKind::TimedOut)?;
        self.stream.set_write_timeout(Some(remaining))?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn send(
    stream: &UnixStream,
    id: u64,
    message: Message,
    deadline: Instant,
) -> Result<(), FrameError> {
    write_frame(&mut DeadlineWriter { stream, deadline }, id, &message)
}

fn send_terminal(
    stream: &UnixStream,
    state: &mut Lifecycle,
    id: u64,
    reply: Terminal,
    now: Instant,
) -> Result<(), FrameError> {
    if !state.approve(id, reply, now) {
        return Err(FrameError::Invalid);
    }
    let reply = state
        .begin_write(id, now, SEND_BUDGET)
        .ok_or(FrameError::Invalid)?;
    let sent = send(stream, id, Message::Terminal(reply), now + SEND_BUDGET);
    if !state.finish_write(id, Instant::now(), sent.is_ok()) {
        return sent.and(Err(FrameError::Io(io::ErrorKind::TimedOut.into())));
    }
    sent
}

fn observe_deadline(
    state: &mut Lifecycle,
    id: u64,
    now: Instant,
) -> Result<Option<Failure>, FrameError> {
    match state.expire(now) {
        Some(Stop::WorkDeadline(active)) if active == id => Ok(Some(Failure::Deadline)),
        Some(_) => Err(FrameError::Io(io::ErrorKind::TimedOut.into())),
        None => Ok(None),
    }
}

fn finish_work(
    stream: &UnixStream,
    state: &mut Lifecycle,
    id: u64,
    cancelling: Option<Failure>,
    result: Result<native::Answer, Failure>,
    now: Instant,
) -> Result<(), FrameError> {
    let reason = observe_deadline(state, id, now)?.or(cancelling);
    if let Some(reason) = reason {
        if !state.confirm_stopped(id, now) {
            return Err(FrameError::Io(io::ErrorKind::TimedOut.into()));
        }
        return send(
            stream,
            id,
            Message::Terminal(Terminal::Failed(reason)),
            now + SEND_BUDGET,
        );
    }

    let reply = match result {
        Ok(answer) => Terminal::MeasuredAnswer {
            text: answer.text,
            generated_tokens: answer.generated_tokens,
        },
        Err(reason) => Terminal::Failed(reason),
    };
    send_terminal(stream, state, id, reply, now)
}

fn serve(
    stream: &UnixStream,
    incoming: &mpsc::Receiver<Incoming>,
    model: File,
    size: u64,
    start_engine: impl Fn(
        File,
        u64,
        String,
        Arc<AtomicBool>,
    ) -> thread::JoinHandle<Result<native::Answer, Failure>>,
) -> Result<(), FrameError> {
    let mut state = Lifecycle::default();
    loop {
        let (id, prompt) = match incoming.recv() {
            Ok(Ok(Some((id, Message::Client(Client::Start(prompt)))))) => (id, prompt),
            Ok(Ok(Some((_, Message::Client(Client::Cancel))))) => continue,
            Ok(Ok(None)) | Err(_) => return Ok(()),
            Ok(Err(error)) => return Err(error),
            Ok(Ok(Some(_))) => return Err(FrameError::Invalid),
        };
        let deadline = Instant::now() + WORK_BUDGET;
        if state.start(id, deadline) != Admission::Accepted {
            return Err(FrameError::Invalid);
        }
        let file = model.try_clone().map_err(FrameError::Io)?;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        send(
            stream,
            id,
            Message::Stage(Stage::LoadingModel),
            deadline.min(Instant::now() + SEND_BUDGET),
        )?;
        let work = start_engine(file, size, prompt, worker_cancel);
        let mut cancelling = None;
        loop {
            let command = incoming.recv_timeout(POLL);
            let now = Instant::now();
            match observe_deadline(&mut state, id, now) {
                Ok(Some(reason)) => {
                    cancel.store(true, Ordering::Release);
                    cancelling = Some(reason);
                }
                Ok(None) => {}
                Err(error) => {
                    cancel.store(true, Ordering::Release);
                    return Err(error);
                }
            }
            match command {
                Ok(Ok(Some((incoming_id, Message::Client(Client::Cancel))))) => {
                    if state.cancel(incoming_id, now).is_some() {
                        cancel.store(true, Ordering::Release);
                        cancelling = Some(Failure::Cancelled);
                    }
                }
                Ok(Ok(Some((next, Message::Client(Client::Start(_)))))) => {
                    if state.start(next, Instant::now() + WORK_BUDGET) != Admission::Busy {
                        cancel.store(true, Ordering::Release);
                        return Err(FrameError::Invalid);
                    }
                    let rejected = Message::Terminal(Terminal::Failed(Failure::Busy));
                    let budget = if cancelling.is_some() {
                        POLL
                    } else {
                        SEND_BUDGET
                    };
                    if let Err(error) = send(stream, next, rejected, Instant::now() + budget) {
                        cancel.store(true, Ordering::Release);
                        return Err(error);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Ok(Ok(None)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    state.revoke();
                    cancel.store(true, Ordering::Release);
                    return Ok(());
                }
                Ok(Ok(Some(_))) => {
                    cancel.store(true, Ordering::Release);
                    return Err(FrameError::Invalid);
                }
                Ok(Err(error)) => {
                    cancel.store(true, Ordering::Release);
                    return Err(error);
                }
            }
            if work.is_finished() {
                let result = work.join().map_err(|_| FrameError::Invalid)?;
                finish_work(stream, &mut state, id, cancelling, result, Instant::now())?;
                break;
            }
        }
    }
}

fn run() -> Result<(), FrameError> {
    let (model, size, stream) = set_up().map_err(FrameError::Io)?;
    let mut input = stream.try_clone().map_err(FrameError::Io)?;
    let (send, recv) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || loop {
        let frame = read_frame(&mut input);
        let at_end = !matches!(&frame, Ok(Some(_)));
        if send.send(frame).is_err() || at_end {
            break;
        }
    });
    let result = serve(&stream, &recv, model, size, |file, size, prompt, cancel| {
        thread::spawn(move || native::infer(file, size, prompt, &cancel))
    });
    let _ = stream.shutdown(Shutdown::Both);
    drop(recv);
    reader.join().map_err(|_| FrameError::Invalid)?;
    // On deadline or transport loss the dedicated process exits. The launcher
    // keeps the resource lease until it has reaped this exact child.
    result
}

fn main() -> std::process::ExitCode {
    if run().is_ok() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn answer(text: impl Into<String>) -> native::Answer {
        native::Answer {
            text: text.into(),
            generated_tokens: 3,
        }
    }

    #[test]
    fn queued_input_does_not_delay_a_completed_request() {
        let (server, mut peer) = UnixStream::pair().unwrap();
        let (send, recv) = mpsc::channel();
        for (id, request) in [
            (1, Client::Start("first".into())),
            (99, Client::Cancel),
            (2, Client::Start("second".into())),
        ] {
            send.send(Ok(Some((id, Message::Client(request))))).unwrap();
        }
        send.send(Ok(None)).unwrap();
        let model = File::open(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
        let size = model.metadata().unwrap().len();
        serve(&server, &recv, model, size, |_, _, prompt, _| {
            let work = thread::spawn(move || Ok(answer(prompt)));
            while !work.is_finished() {
                thread::yield_now();
            }
            work
        })
        .unwrap();

        assert!(matches!(
            read_frame(&mut peer).unwrap(),
            Some((1, Message::Stage(Stage::LoadingModel)))
        ));
        assert!(matches!(
            read_frame(&mut peer).unwrap(),
            Some((1, Message::Terminal(Terminal::MeasuredAnswer { text, generated_tokens: 3 })))
                if text == "first"
        ));
        assert!(matches!(
            read_frame(&mut peer).unwrap(),
            Some((2, Message::Stage(Stage::LoadingModel)))
        ));
    }

    #[test]
    fn completion_at_the_work_deadline_returns_deadline_and_allows_a_retry() {
        let (server, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let now = Instant::now();
        let mut state = Lifecycle::default();
        assert_eq!(state.start(1, now), Admission::Accepted);
        finish_work(&server, &mut state, 1, None, Ok(answer("late")), now).unwrap();

        assert_eq!(
            state.start(2, now + Duration::from_secs(1)),
            Admission::Accepted
        );
        finish_work(&server, &mut state, 2, None, Ok(answer("retry")), now).unwrap();

        assert!(matches!(
            read_frame(&mut peer).unwrap(),
            Some((1, Message::Terminal(Terminal::Failed(Failure::Deadline))))
        ));
        assert!(matches!(
            read_frame(&mut peer).unwrap(),
            Some((2, Message::Terminal(Terminal::MeasuredAnswer { text, generated_tokens: 3 })))
                if text == "retry"
        ));
        peer.set_nonblocking(true).unwrap();
        assert_eq!(
            peer.read(&mut [0; 1]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn a_partial_reply_cannot_resume_after_its_deadline() {
        let (sender, mut peer) = UnixStream::pair().unwrap();
        peer.set_nonblocking(true).unwrap();
        let mut writer = DeadlineWriter {
            stream: &sender,
            deadline: Instant::now() + Duration::from_secs(1),
        };
        writer.write_all(b"prefix").unwrap();
        writer.deadline = Instant::now();
        let error = writer.write_all(b"late body").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);

        let mut observed = [0; 6];
        peer.read_exact(&mut observed).unwrap();
        assert_eq!(&observed, b"prefix");
        assert_eq!(
            peer.read(&mut [0; 1]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}
