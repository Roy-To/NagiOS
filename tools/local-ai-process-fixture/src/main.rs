//! Standalone fixture for M16 request framing over one inherited socket.

#![forbid(unsafe_code)]

mod admission;
mod llama;

use nagi_local_ai_channel::{
    read_frame, write_frame, Admission, Client, Failure, FrameError, Lifecycle, Message, Stage,
    Stop, Terminal,
};
use nagi_model::{MemoryAdmissionAccount, MemoryMeasurement, MemoryReservation};
use std::io::{self, Write};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

const WORK_LIMIT: Duration = Duration::from_secs(2);
const LLAMA_WORK_LIMIT: Duration = Duration::from_secs(150);
const POLL: Duration = Duration::from_millis(20);
// Granite's existing fixture minimum, pending E-11 product measurements.
const FIXTURE_MODEL_MINIMUM_BYTES: u64 = 3 * 1024 * 1024 * 1024;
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

struct Work<'a, M> {
    id: u64,
    deadline: Instant,
    hold: bool,
    inference: Option<llama::Inference>,
    // Drop the child before releasing its reservation on every exit path.
    _reservation: Option<MemoryReservation<'a, M>>,
}

impl<M> Work<'_, M> {
    fn wait_time(&self, now: Instant) -> Duration {
        let left = self.deadline.saturating_duration_since(now);
        if self.hold {
            left
        } else if self.inference.is_some() {
            left.min(POLL)
        } else {
            Duration::ZERO
        }
    }

    fn result(&mut self) -> io::Result<Option<Terminal>> {
        if let Some(inference) = self.inference.as_mut() {
            inference.result()
        } else if self.hold {
            Ok(None)
        } else {
            Ok(Some(Terminal::Answer("synthetic answer".to_owned())))
        }
    }
}

fn stop_work<M>(
    work: &mut Option<Work<'_, M>>,
    lifecycle: &mut Lifecycle,
    id: u64,
) -> Result<(), FrameError> {
    if work.as_ref().map(|active| active.id) != Some(id) {
        return Err(FrameError::Invalid);
    }
    let mut active = work.take().ok_or(FrameError::Invalid)?;
    if let Some(inference) = active.inference.as_mut() {
        inference.stop().map_err(FrameError::Io)?;
    }
    if !lifecycle.confirm_stopped(id, Instant::now()) {
        return Err(FrameError::Invalid);
    }
    Ok(())
}

fn write_reply(
    stream: &UnixStream,
    lifecycle: &mut Lifecycle,
    id: u64,
    now: Instant,
) -> Result<(), FrameError> {
    let terminal = lifecycle
        .begin_write(id, now, WRITE_LIMIT)
        .ok_or(FrameError::Invalid)?;
    let sent = send(stream, id, &Message::Terminal(terminal), now + WRITE_LIMIT);
    if !lifecycle.finish_write(id, Instant::now(), sent.is_ok()) {
        return sent.and(Err(FrameError::Io(io::ErrorKind::TimedOut.into())));
    }
    Ok(())
}

fn reject_before_start(
    stream: &UnixStream,
    lifecycle: &mut Lifecycle,
    id: u64,
    reason: Failure,
    now: Instant,
) -> Result<(), FrameError> {
    if lifecycle.approve(id, Terminal::Failed(reason), now) {
        return write_reply(stream, lifecycle, id, now);
    }
    // This path has no child. Only the matching work deadline can retire
    // the request before replying and releasing the connection for reuse.
    if lifecycle.expire(now) != Some(Stop::WorkDeadline(id)) || !lifecycle.confirm_stopped(id, now)
    {
        return Err(FrameError::Invalid);
    }
    failure(stream, id, Failure::Deadline)
}

fn serve<M: MemoryMeasurement>(
    stream: UnixStream,
    hold_first: bool,
    engine: Option<llama::Llama>,
    measurement: M,
) -> Result<(), FrameError> {
    let mut reader = stream.try_clone().map_err(FrameError::Io)?;
    let (tx, rx) = mpsc::sync_channel(1);
    let reader_task = std::thread::Builder::new()
        .spawn(move || loop {
            let frame = read_frame(&mut reader);
            let done = !matches!(&frame, Ok(Some(_)));
            if tx.send(frame).is_err() || done {
                break;
            }
        })
        .map_err(FrameError::Io)?;

    let work_limit = if engine.is_some() {
        LLAMA_WORK_LIMIT
    } else {
        WORK_LIMIT
    };
    let result = serve_requests(&stream, &rx, hold_first, engine, measurement, work_limit);
    // Release both possible waits: a socket read and a send to the bounded queue.
    let _ = stream.shutdown(Shutdown::Both);
    drop(rx);
    let joined = reader_task
        .join()
        .map_err(|_| FrameError::Io(io::Error::other("fixture reader panicked")));
    result.and(joined)
}

type IncomingFrame = Result<Option<(u64, Message)>, FrameError>;

fn serve_requests<M: MemoryMeasurement>(
    stream: &UnixStream,
    rx: &mpsc::Receiver<IncomingFrame>,
    mut hold_first: bool,
    engine: Option<llama::Llama>,
    measurement: M,
    work_limit: Duration,
) -> Result<(), FrameError> {
    let mut lifecycle = Lifecycle::default();
    let resources = MemoryAdmissionAccount::new(measurement, 0);
    let mut work = None;
    loop {
        let now = Instant::now();
        if let Some(Stop::WorkDeadline(id)) = lifecycle.expire(now) {
            stop_work(&mut work, &mut lifecycle, id)?;
            failure(stream, id, Failure::Deadline)?;
        }

        let event = match &work {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(active) => rx.recv_timeout(active.wait_time(now)),
        };
        match event {
            Ok(Ok(None)) | Err(RecvTimeoutError::Disconnected) => {
                lifecycle.revoke();
                return Ok(());
            }
            Ok(Err(error)) => return Err(error),
            Ok(Ok(Some((id, Message::Client(Client::Start(prompt)))))) => {
                let now = Instant::now();
                let deadline = now + work_limit;
                match lifecycle.start(id, deadline) {
                    Admission::Accepted => {
                        let reservation = if engine.is_some() {
                            match admission::reserve(&resources, FIXTURE_MODEL_MINIMUM_BYTES) {
                                Ok(token) => Some(token),
                                Err(reason) => {
                                    reject_before_start(
                                        stream,
                                        &mut lifecycle,
                                        id,
                                        reason,
                                        Instant::now(),
                                    )?;
                                    continue;
                                }
                            }
                        } else {
                            None
                        };
                        let before_spawn = Instant::now();
                        if !lifecycle.stage_allowed(id, before_spawn) {
                            drop(reservation);
                            reject_before_start(
                                stream,
                                &mut lifecycle,
                                id,
                                Failure::Deadline,
                                before_spawn,
                            )?;
                            continue;
                        }
                        let inference = match engine
                            .as_ref()
                            .map(|engine| engine.start(prompt))
                            .transpose()
                        {
                            Ok(inference) => inference,
                            Err(_) => {
                                drop(reservation);
                                reject_before_start(
                                    stream,
                                    &mut lifecycle,
                                    id,
                                    Failure::EngineExited,
                                    Instant::now(),
                                )?;
                                continue;
                            }
                        };
                        let stage = if inference.is_some() {
                            Stage::LoadingModel
                        } else {
                            Stage::Generating
                        };
                        work = Some(Work {
                            id,
                            deadline,
                            hold: std::mem::take(&mut hold_first),
                            inference,
                            _reservation: reservation,
                        });
                        let ready = Instant::now();
                        if lifecycle.stage_allowed(id, ready) {
                            send(stream, id, &Message::Stage(stage), ready + WRITE_LIMIT)?;
                        }
                        continue;
                    }
                    Admission::Busy => failure(stream, id, Failure::Busy)?,
                    Admission::Stale | Admission::Closed => return Err(FrameError::Invalid),
                }
            }
            Ok(Ok(Some((id, Message::Client(Client::Cancel))))) => {
                if lifecycle.cancel(id, Instant::now()).is_some() {
                    stop_work(&mut work, &mut lifecycle, id)?;
                    failure(stream, id, Failure::Cancelled)?;
                }
            }
            Ok(Ok(Some(_))) => return Err(FrameError::Invalid),
            Err(RecvTimeoutError::Timeout) => {}
        }

        // Check for completion even if incoming frames keep the queue busy.
        // A matching cancel or disconnect is handled above before publishing.
        let Some(active) = work.as_mut() else {
            continue;
        };
        let id = active.id;
        if !lifecycle.stage_allowed(id, Instant::now()) {
            continue;
        }
        let Some(answer) = active.result().map_err(FrameError::Io)? else {
            continue;
        };
        let ready = Instant::now();
        if !lifecycle.approve(id, answer, ready) {
            continue;
        }
        work = None;
        write_reply(stream, &mut lifecycle, id, ready)?;
    }
}

fn main() -> Result<(), FrameError> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (hold_first, engine) = match args.as_slice() {
        [] => (false, None),
        [flag] if flag == "--hold-first" => (true, None),
        [flag, executable, model] if flag == "--llama" => (
            false,
            Some(llama::Llama::verify(executable.into(), model.into()).map_err(FrameError::Io)?),
        ),
        [flag, baseline, optimized, model] if flag == "--llama-profiles" => {
            llama::validate_completion_pair(baseline.as_ref(), optimized.as_ref())
                .map_err(FrameError::Io)?;
            let profile = admission::CpuProfile::detected();
            let chosen = profile.executable(baseline, optimized);
            let engine =
                llama::Llama::verify(chosen.into(), model.into()).map_err(FrameError::Io)?;
            eprintln!("nagi-ai-fixture: completion-profile={}", profile.label());
            (false, Some(engine))
        }
        _ => return Err(FrameError::Invalid),
    };
    let fd = io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map_err(FrameError::Io)?;
    let stream = UnixStream::from(fd);
    stream.peer_addr().map_err(FrameError::Io)?;
    serve(stream, hold_first, engine, admission::HostMemory)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixedMemory;
    impl MemoryMeasurement for FixedMemory {
        fn currently_available_bytes(&self) -> Option<u64> {
            Some(FIXTURE_MODEL_MINIMUM_BYTES)
        }
    }

    struct TestEngine(std::path::PathBuf);

    impl TestEngine {
        fn new(script: &str) -> Self {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            use std::sync::atomic::{AtomicU64, Ordering};

            static NEXT_FIXTURE_ID: AtomicU64 = AtomicU64::new(0);
            let sequence = NEXT_FIXTURE_ID.fetch_add(1, Ordering::Relaxed);
            let unique = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let directory = std::env::temp_dir().join(format!(
                "nagi-files-m16-engine-{}-{unique}-{sequence}",
                std::process::id()
            ));
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory)
                .unwrap();
            let fixture = Self(directory);
            let mut executable = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o700)
                .open(fixture.0.join("completion"))
                .unwrap();
            writeln!(executable, "#!/bin/sh\n{script}").unwrap();
            fixture
        }

        fn engine(&self) -> llama::Llama {
            llama::Llama::synthetic_executable(self.0.join("completion"))
        }
    }

    impl Drop for TestEngine {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0.join("completion"));
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn completion_profile_requires_execute_access_for_the_fixture_user() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        use std::path::Path;

        let fixture = TestEngine::new("exit 0");
        let executable = fixture.0.join("completion");
        let baseline = Path::new("/usr/bin/true");
        assert!(llama::validate_completion_pair(baseline, &executable).is_ok());

        // A privileged runner can execute with any execute bit set.
        let uid = std::fs::metadata(&executable).unwrap().uid();
        let mode = if uid == 0 { 0o000 } else { 0o001 };
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(
            llama::validate_completion_pair(baseline, &executable)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput,
        );
    }

    #[test]
    fn cancelling_and_rejecting_engine_output_release_admission_for_the_next_answer() {
        let fixture = TestEngine::new(
            r#"
IFS= read -r prompt || exit 1
if [ "$prompt" = hold ]; then exec /bin/sleep 30; fi
if [ "$prompt" = fail ]; then printf '%s' 'discarded text'; exit 9; fi
printf '%s' "$prompt"
"#,
        );
        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let worker =
            std::thread::spawn(move || serve(server, false, Some(fixture.engine()), FixedMemory));
        for (id, prompt, expected) in [
            (1, "hold\n", Terminal::Failed(Failure::Cancelled)),
            (2, "fail\n", Terminal::Failed(Failure::EngineExited)),
            (3, "次の質問\n", Terminal::Answer("次の質問".into())),
        ] {
            write_frame(
                &mut client,
                id,
                &Message::Client(Client::Start(prompt.into())),
            )
            .unwrap();
            assert_eq!(
                read_frame(&mut client).unwrap(),
                Some((id, Message::Stage(Stage::LoadingModel)))
            );
            if id == 1 {
                write_frame(&mut client, id, &Message::Client(Client::Cancel)).unwrap();
            }
            assert_eq!(
                read_frame(&mut client).unwrap(),
                Some((id, Message::Terminal(expected)))
            );
        }
        client.shutdown(Shutdown::Both).unwrap();
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn disconnect_with_a_spawned_engine_closes_the_fixture_promptly() {
        let fixture = TestEngine::new("exec /bin/sleep 30");
        let (mut client, server) = UnixStream::pair().unwrap();
        let timeout = Duration::from_secs(5);
        client.set_read_timeout(Some(timeout)).unwrap();
        let (finished, result) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            finished
                .send(serve(server, false, Some(fixture.engine()), FixedMemory))
                .unwrap();
        });
        write_frame(
            &mut client,
            1,
            &Message::Client(Client::Start("fixture".into())),
        )
        .unwrap();
        assert_eq!(
            read_frame(&mut client).unwrap(),
            Some((1, Message::Stage(Stage::LoadingModel)))
        );
        client.shutdown(Shutdown::Both).unwrap();
        result.recv_timeout(timeout).unwrap().unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn buffered_unrelated_cancels_do_not_defer_completed_work() {
        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let (tx, rx) = mpsc::channel();
        for (id, request) in [
            (1, Client::Start("first".into())),
            (10, Client::Cancel),
            (2, Client::Start("second".into())),
            (11, Client::Cancel),
        ] {
            tx.send(Ok(Some((id, Message::Client(request))))).unwrap();
        }
        tx.send(Ok(None)).unwrap();
        serve_requests(&server, &rx, false, None, FixedMemory, WORK_LIMIT).unwrap();
        for id in [1, 2] {
            assert_eq!(
                read_frame(&mut client).unwrap(),
                Some((id, Message::Stage(Stage::Generating)))
            );
            assert_eq!(
                read_frame(&mut client).unwrap(),
                Some((
                    id,
                    Message::Terminal(Terminal::Answer("synthetic answer".into()))
                ))
            );
        }
    }

    #[test]
    fn rejecting_a_wrong_direction_frame_closes_the_connection_in_process() {
        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let worker = std::thread::spawn(move || serve(server, true, None, FixedMemory));
        write_frame(
            &mut client,
            1,
            &Message::Client(Client::Start("fixture".into())),
        )
        .unwrap();
        assert_eq!(
            read_frame(&mut client).unwrap(),
            Some((1, Message::Stage(Stage::Generating)))
        );
        write_frame(&mut client, 1, &Message::Stage(Stage::Generating)).unwrap();
        assert!(matches!(worker.join().unwrap(), Err(FrameError::Invalid)));
        assert!(read_frame(&mut client).unwrap().is_none());
    }

    #[test]
    fn engine_spawn_failure_is_a_terminal_reply_and_allows_the_next_request() {
        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let worker = std::thread::spawn(move || {
            serve(
                server,
                false,
                Some(llama::Llama::missing_fixture_executable()),
                FixedMemory,
            )
        });
        for id in [1, 2] {
            write_frame(
                &mut client,
                id,
                &Message::Client(Client::Start("fixture".into())),
            )
            .unwrap();
            assert_eq!(
                read_frame(&mut client).unwrap(),
                Some((
                    id,
                    Message::Terminal(Terminal::Failed(Failure::EngineExited))
                ))
            );
        }
        client.shutdown(Shutdown::Both).unwrap();
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn memory_rejection_keeps_the_connection_available_for_a_fresh_measurement() {
        struct Samples(std::cell::Cell<usize>);

        impl MemoryMeasurement for Samples {
            fn currently_available_bytes(&self) -> Option<u64> {
                let index = self.0.get();
                self.0.set(index + 1);
                [
                    None,
                    Some(FIXTURE_MODEL_MINIMUM_BYTES - 1),
                    Some(FIXTURE_MODEL_MINIMUM_BYTES),
                ]
                .get(index)
                .copied()
                .flatten()
            }
        }

        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let worker = std::thread::spawn(move || {
            serve(
                server,
                false,
                Some(llama::Llama::missing_fixture_executable()),
                Samples(std::cell::Cell::new(0)),
            )
        });
        for (id, expected) in [
            (1, Failure::MemoryUnavailable),
            (2, Failure::InsufficientMemory),
            (3, Failure::EngineExited),
        ] {
            write_frame(
                &mut client,
                id,
                &Message::Client(Client::Start("fixture".into())),
            )
            .unwrap();
            assert_eq!(
                read_frame(&mut client).unwrap(),
                Some((id, Message::Terminal(Terminal::Failed(expected))))
            );
        }
        client.shutdown(Shutdown::Both).unwrap();
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn expiration_before_spawn_is_a_request_scoped_deadline() {
        for elapsed in [Duration::ZERO, POLL] {
            let (mut client, server) = UnixStream::pair().unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let now = Instant::now();
            let mut lifecycle = Lifecycle::default();
            assert_eq!(lifecycle.start(1, now - elapsed), Admission::Accepted);
            reject_before_start(&server, &mut lifecycle, 1, Failure::EngineExited, now).unwrap();
            assert_eq!(
                read_frame(&mut client).unwrap(),
                Some((1, Message::Terminal(Terminal::Failed(Failure::Deadline))))
            );
            assert_eq!(lifecycle.start(2, now + WORK_LIMIT), Admission::Accepted);
            reject_before_start(&server, &mut lifecycle, 2, Failure::EngineExited, now).unwrap();
            assert_eq!(
                read_frame(&mut client).unwrap(),
                Some((
                    2,
                    Message::Terminal(Terminal::Failed(Failure::EngineExited))
                ))
            );
        }
    }

    #[test]
    fn a_late_memory_admission_releases_its_reservation_before_the_next_request() {
        const TEST_WORK_LIMIT: Duration = Duration::from_millis(300);

        struct DelayedFirstAdmission(std::cell::Cell<bool>);
        impl MemoryMeasurement for DelayedFirstAdmission {
            fn currently_available_bytes(&self) -> Option<u64> {
                if !self.0.replace(true) {
                    std::thread::sleep(TEST_WORK_LIMIT + POLL);
                }
                Some(FIXTURE_MODEL_MINIMUM_BYTES)
            }
        }

        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let (tx, rx) = mpsc::channel();
        for id in [1, 2] {
            tx.send(Ok(Some((
                id,
                Message::Client(Client::Start("fixture".into())),
            ))))
            .unwrap();
        }
        tx.send(Ok(None)).unwrap();
        serve_requests(
            &server,
            &rx,
            false,
            Some(llama::Llama::missing_fixture_executable()),
            DelayedFirstAdmission(std::cell::Cell::new(false)),
            TEST_WORK_LIMIT,
        )
        .unwrap();
        for (id, reason) in [(1, Failure::Deadline), (2, Failure::EngineExited)] {
            assert_eq!(
                read_frame(&mut client).unwrap(),
                Some((id, Message::Terminal(Terminal::Failed(reason))))
            );
        }
    }

    #[test]
    fn admission_latency_does_not_spend_the_stage_write_budget() {
        struct SlowMemory;
        impl MemoryMeasurement for SlowMemory {
            fn currently_available_bytes(&self) -> Option<u64> {
                std::thread::sleep(WRITE_LIMIT + POLL);
                Some(FIXTURE_MODEL_MINIMUM_BYTES)
            }
        }

        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let worker = std::thread::spawn(move || {
            serve(
                server,
                false,
                Some(llama::Llama::synthetic_executable("/usr/bin/true".into())),
                SlowMemory,
            )
        });
        write_frame(
            &mut client,
            1,
            &Message::Client(Client::Start("fixture".into())),
        )
        .unwrap();
        assert_eq!(
            read_frame(&mut client).unwrap(),
            Some((1, Message::Stage(Stage::LoadingModel)))
        );
        assert_eq!(
            read_frame(&mut client).unwrap(),
            Some((
                1,
                Message::Terminal(Terminal::Failed(Failure::EngineExited))
            ))
        );
        client.shutdown(Shutdown::Both).unwrap();
        worker.join().unwrap().unwrap();
    }
}
