//! One request on the dedicated worker transport. The socket is closed by
//! its lifecycle owner after success or failure, including a partial frame.

use std::io::{self, ErrorKind, Read, Write};
use std::num::NonZeroU64;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use nagi_local_ai_channel::{
    read_frame, write_frame, Client, Failure, FrameError, Message, Stage, Terminal,
};

const POLL_SLICE: Duration = Duration::from_millis(25);

pub(super) fn generate(
    stream: &UnixStream,
    attempt: NonZeroU64,
    prompt: String,
    deadline: Instant,
    stop_requested: impl Fn() -> bool,
    mut observe_checkpoint: impl FnMut(&'static str),
) -> Result<(String, Option<u8>), Failure> {
    let mut io = DeadlineIo {
        stream,
        deadline,
        stop_requested,
    };
    io.check_deadline().map_err(io_failure)?;
    stream
        .set_read_timeout(Some(POLL_SLICE))
        .map_err(io_failure)?;
    stream
        .set_write_timeout(Some(POLL_SLICE))
        .map_err(io_failure)?;
    let id = attempt.get();
    write_frame(&mut io, id, &Message::Client(Client::Start(prompt))).map_err(frame_failure)?;
    let mut stage = 0;
    let mut loading_observed = false;
    loop {
        let (received, message) = read_frame(&mut io)
            .map_err(frame_failure)?
            .ok_or(Failure::EngineExited)?;
        io.check_deadline().map_err(io_failure)?;
        if received != id {
            return Err(Failure::Transport);
        }
        let (next_stage, checkpoint) = match message {
            Message::Stage(Stage::CheckingModel) => (1, "checking_model"),
            Message::Stage(Stage::LoadingModel) => {
                loading_observed = true;
                (2, "loading_model")
            }
            Message::Stage(Stage::Generating) => (3, "generating"),
            Message::Terminal(Terminal::Answer(text)) if loading_observed => {
                return Ok((text, None));
            }
            Message::Terminal(Terminal::MeasuredAnswer {
                text,
                generated_tokens,
            }) if loading_observed => {
                return Ok((text, Some(generated_tokens)));
            }
            Message::Terminal(Terminal::Answer(_) | Terminal::MeasuredAnswer { .. }) => {
                return Err(Failure::Transport);
            }
            Message::Terminal(Terminal::Failed(failure)) => return Err(failure),
            Message::Client(_) => return Err(Failure::Transport),
        };
        if next_stage <= stage {
            return Err(Failure::Transport);
        }
        stage = next_stage;
        observe_checkpoint(checkpoint);
    }
}

struct DeadlineIo<'a, Stop> {
    stream: &'a UnixStream,
    deadline: Instant,
    stop_requested: Stop,
}

impl<Stop: Fn() -> bool> DeadlineIo<'_, Stop> {
    fn check_deadline(&self) -> io::Result<()> {
        if (self.stop_requested)() {
            return Err(io::Error::other(ExchangeCancelled));
        }
        if Instant::now() >= self.deadline {
            return Err(ErrorKind::TimedOut.into());
        }
        Ok(())
    }

    fn wait<T>(&self, mut io: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        loop {
            self.check_deadline()?;
            match io() {
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                result => return result,
            }
        }
    }
}

impl<Stop: Fn() -> bool> Read for DeadlineIo<'_, Stop> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.wait(|| {
            let mut stream = self.stream;
            stream.read(buffer)
        })
    }
}

impl<Stop: Fn() -> bool> Write for DeadlineIo<'_, Stop> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.wait(|| {
            let mut stream = self.stream;
            stream.write(bytes)
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        self.check_deadline()
    }
}

#[derive(Debug)]
struct ExchangeCancelled;

impl std::fmt::Display for ExchangeCancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("local AI exchange cancelled")
    }
}

impl std::error::Error for ExchangeCancelled {}

fn io_failure(error: io::Error) -> Failure {
    if error
        .get_ref()
        .is_some_and(|cause| cause.is::<ExchangeCancelled>())
    {
        return Failure::Cancelled;
    }
    match error.kind() {
        ErrorKind::TimedOut => Failure::Deadline,
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof => {
            Failure::EngineExited
        }
        _ => Failure::Transport,
    }
}

fn frame_failure(error: FrameError) -> Failure {
    match error {
        FrameError::Io(error) => io_failure(error),
        _ => Failure::Transport,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;

    fn exchange(
        stream: &UnixStream,
        attempt: NonZeroU64,
        prompt: String,
        deadline: Instant,
        stop_requested: impl Fn() -> bool,
    ) -> Result<(String, Option<u8>), Failure> {
        generate(stream, attempt, prompt, deadline, stop_requested, |_| {})
    }

    #[test]
    fn exit_retains_the_last_valid_checkpoint_for_this_attempt() {
        for (stages, expected_exit, expected_checkpoint) in [
            (&[][..], Failure::EngineExited, "awaiting_worker_stage"),
            (
                &[(1, Stage::CheckingModel)][..],
                Failure::EngineExited,
                "checking_model",
            ),
            (
                &[(1, Stage::LoadingModel)][..],
                Failure::EngineExited,
                "loading_model",
            ),
            (
                &[(1, Stage::LoadingModel), (1, Stage::Generating)][..],
                Failure::EngineExited,
                "generating",
            ),
            (
                &[(1, Stage::LoadingModel), (2, Stage::Generating)][..],
                Failure::Transport,
                "loading_model",
            ),
        ] {
            let (owner, mut worker) = UnixStream::pair().unwrap();
            thread::scope(|threads| {
                threads.spawn(move || {
                    read_frame(&mut worker).unwrap().unwrap();
                    for (id, stage) in stages {
                        write_frame(&mut worker, *id, &Message::Stage(*stage)).unwrap();
                    }
                });
                let mut checkpoint = "awaiting_worker_stage";
                let result = generate(
                    &owner,
                    NonZeroU64::MIN,
                    "Question".into(),
                    Instant::now() + Duration::from_secs(2),
                    || false,
                    |observed| checkpoint = observed,
                );
                assert_eq!(result, Err(expected_exit));
                assert_eq!(checkpoint, expected_checkpoint);
            });
        }
    }

    #[test]
    fn partial_frame_survives_several_poll_slices() {
        let (owner, mut worker) = UnixStream::pair().unwrap();
        thread::scope(|threads| {
            threads.spawn(move || {
                assert_eq!(
                    read_frame(&mut worker).unwrap(),
                    Some((1, Message::Client(Client::Start("Question".into()))))
                );
                write_frame(&mut worker, 1, &Message::Stage(Stage::LoadingModel)).unwrap();
                let mut frame = Vec::new();
                write_frame(
                    &mut frame,
                    1,
                    &Message::Terminal(Terminal::Answer("答え".into())),
                )
                .unwrap();
                worker.write_all(&frame[..2]).unwrap();
                thread::sleep(POLL_SLICE * 3);
                worker.write_all(&frame[2..]).unwrap();
            });
            assert_eq!(
                exchange(
                    &owner,
                    NonZeroU64::MIN,
                    "Question".into(),
                    Instant::now() + Duration::from_secs(2),
                    || false
                ),
                Ok(("答え".into(), None))
            );
        });
    }

    #[test]
    fn wrong_attempt_never_returns_an_answer() {
        let (owner, mut worker) = UnixStream::pair().unwrap();
        write_frame(
            &mut worker,
            2,
            &Message::Terminal(Terminal::Answer("wrong".into())),
        )
        .unwrap();
        assert_eq!(
            exchange(
                &owner,
                NonZeroU64::MIN,
                "Question".into(),
                Instant::now() + Duration::from_secs(2),
                || false
            ),
            Err(Failure::Transport)
        );
    }

    #[test]
    fn only_the_matching_terminal_after_loading_carries_a_token_count() {
        for (id, expected) in [
            (1, Ok(("answer".into(), Some(4)))),
            (2, Err(Failure::Transport)),
        ] {
            let (owner, mut worker) = UnixStream::pair().unwrap();
            write_frame(&mut worker, 1, &Message::Stage(Stage::LoadingModel)).unwrap();
            write_frame(
                &mut worker,
                id,
                &Message::Terminal(Terminal::MeasuredAnswer {
                    text: "answer".into(),
                    generated_tokens: 4,
                }),
            )
            .unwrap();
            assert_eq!(
                exchange(
                    &owner,
                    NonZeroU64::MIN,
                    "Question".into(),
                    Instant::now() + Duration::from_secs(2),
                    || false
                ),
                expected
            );
        }
    }

    #[test]
    fn matching_answer_without_model_loading_is_rejected() {
        let (owner, mut worker) = UnixStream::pair().unwrap();
        write_frame(
            &mut worker,
            1,
            &Message::Terminal(Terminal::Answer("no model loading".into())),
        )
        .unwrap();
        assert_eq!(
            exchange(
                &owner,
                NonZeroU64::MIN,
                "Question".into(),
                Instant::now() + Duration::from_secs(2),
                || false
            ),
            Err(Failure::Transport)
        );
    }

    #[test]
    fn stalled_answer_is_cancelled_or_times_out() {
        let (owner, mut worker) = UnixStream::pair().unwrap();
        let cancel = AtomicBool::new(false);
        thread::scope(|threads| {
            threads.spawn(|| {
                read_frame(&mut worker).unwrap().unwrap();
                worker.write_all(&[0, 0]).unwrap();
                cancel.store(true, Ordering::Release);
            });
            assert_eq!(
                exchange(
                    &owner,
                    NonZeroU64::MIN,
                    "Question".into(),
                    Instant::now() + Duration::from_secs(2),
                    || cancel.load(Ordering::Acquire)
                ),
                Err(Failure::Cancelled)
            );
        });
        let (owner, _silent_worker) = UnixStream::pair().unwrap();
        assert_eq!(
            exchange(
                &owner,
                NonZeroU64::MIN,
                "Question".into(),
                Instant::now() + POLL_SLICE * 2,
                || false
            ),
            Err(Failure::Deadline)
        );
    }
}
