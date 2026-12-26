//! Standalone synthetic process for exercising M16 request framing over one
//! inherited socket. No model files, product runtime, or Session adapter.

#![forbid(unsafe_code)]

use nagi_local_ai_channel::{
    read_frame, write_frame, Admission, Client, Failure, FrameError, Lifecycle, Message, Stage,
    Stop, Terminal,
};
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

const WORK_LIMIT: Duration = Duration::from_secs(2);
const WRITE_LIMIT: Duration = Duration::from_millis(500);

struct DeadlineWriter<'a> {
    stream: &'a UnixStream,
    deadline: Instant,
}

impl Write for DeadlineWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let remaining = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|duration| !duration.is_zero())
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
    message: &Message,
    deadline: Instant,
) -> Result<(), FrameError> {
    write_frame(&mut DeadlineWriter { stream, deadline }, id, message)
}

fn failure(stream: &UnixStream, id: u64, reason: Failure) -> Result<(), FrameError> {
    send(
        stream,
        id,
        &Message::Terminal(Terminal::Failed(reason)),
        Instant::now() + WRITE_LIMIT,
    )
}

struct Work {
    id: u64,
    deadline: Instant,
    hold: bool,
}

fn stop_work(
    work: &mut Option<Work>,
    lifecycle: &mut Lifecycle,
    id: u64,
) -> Result<(), FrameError> {
    if work.as_ref().map(|active| active.id) != Some(id) {
        return Err(FrameError::Invalid);
    }
    // Synthetic work runs only in this loop. Clearing it leaves no worker
    // that can resume the request after the acknowledgement.
    *work = None;
    if !lifecycle.confirm_stopped(id, Instant::now()) {
        return Err(FrameError::Invalid);
    }
    Ok(())
}

fn serve(stream: UnixStream, mut hold_first: bool) -> Result<(), FrameError> {
    let mut reader = stream.try_clone().map_err(FrameError::Io)?;
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || loop {
        let frame = read_frame(&mut reader);
        let done = !matches!(&frame, Ok(Some(_)));
        if tx.send(frame).is_err() || done {
            break;
        }
    });

    let mut lifecycle = Lifecycle::default();
    let mut work: Option<Work> = None;
    loop {
        let now = Instant::now();
        if let Some(Stop::WorkDeadline(id)) = lifecycle.expire(now) {
            stop_work(&mut work, &mut lifecycle, id)?;
            failure(&stream, id, Failure::Deadline)?;
        }

        let event = match &work {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(active) => rx.recv_timeout(if active.hold {
                active.deadline.saturating_duration_since(now)
            } else {
                Duration::ZERO
            }),
        };
        match event {
            Ok(Ok(None)) | Err(RecvTimeoutError::Disconnected) => {
                lifecycle.revoke();
                return Ok(());
            }
            Ok(Err(error)) => return Err(error),
            Ok(Ok(Some((id, Message::Client(Client::Start(_)))))) => {
                let now = Instant::now();
                let deadline = now + WORK_LIMIT;
                match lifecycle.start(id, deadline) {
                    Admission::Accepted => {
                        work = Some(Work {
                            id,
                            deadline,
                            hold: std::mem::take(&mut hold_first),
                        });
                        send(
                            &stream,
                            id,
                            &Message::Stage(Stage::Generating),
                            now + WRITE_LIMIT,
                        )?;
                    }
                    Admission::Busy => failure(&stream, id, Failure::Busy)?,
                    Admission::Stale | Admission::Closed => return Err(FrameError::Invalid),
                }
            }
            Ok(Ok(Some((id, Message::Client(Client::Cancel))))) => {
                if lifecycle.cancel(id, Instant::now()).is_some() {
                    stop_work(&mut work, &mut lifecycle, id)?;
                    failure(&stream, id, Failure::Cancelled)?;
                }
            }
            Ok(Ok(Some(_))) => return Err(FrameError::Invalid),
            Err(RecvTimeoutError::Timeout) => {
                if let Some(active) = work.as_ref().filter(|active| !active.hold) {
                    let now = Instant::now();
                    let id = active.id;
                    if lifecycle.stage_allowed(id, now) {
                        work = None;
                        let answer = Terminal::Answer("synthetic answer".to_owned());
                        if !lifecycle.approve(id, answer, now) {
                            return Err(FrameError::Invalid);
                        }
                        let terminal = lifecycle
                            .begin_write(id, now, WRITE_LIMIT)
                            .ok_or(FrameError::Invalid)?;
                        let sent =
                            send(&stream, id, &Message::Terminal(terminal), now + WRITE_LIMIT);
                        if !lifecycle.finish_write(id, Instant::now(), sent.is_ok()) {
                            return sent.and(Err(FrameError::Io(io::ErrorKind::TimedOut.into())));
                        }
                    }
                }
            }
        }
    }
}

fn main() -> Result<(), FrameError> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let hold_first = match args.as_slice() {
        [] => false,
        [flag] if flag == "--hold-first" => true,
        _ => return Err(FrameError::Invalid),
    };
    let fd = io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map_err(FrameError::Io)?;
    let stream = UnixStream::from(fd);
    stream.peer_addr().map_err(FrameError::Io)?;
    serve(stream, hold_first)
}
