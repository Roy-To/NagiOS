#![cfg(unix)]

use nagi_local_ai_channel::{read_frame, write_frame, Client, Failure, Message, Stage, Terminal};
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Fixture {
    connection: UnixStream,
    child: Child,
}

impl Fixture {
    fn start(hold_first: bool) -> Self {
        let args: &[&str] = if hold_first { &["--hold-first"] } else { &[] };
        Self::start_with(args, Duration::from_secs(5))
    }

    fn start_with(args: &[&str], timeout: Duration) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nagi-local-ai-process-fixture"));
        command.args(args);
        Self::start_command(command, timeout)
    }

    fn start_command(mut command: Command, timeout: Duration) -> Self {
        let (connection, child_socket) = UnixStream::pair().unwrap();
        connection.set_read_timeout(Some(timeout)).unwrap();
        command.stdin(Stdio::from(OwnedFd::from(child_socket)));
        Self {
            connection,
            child: command.spawn().unwrap(),
        }
    }

    fn send(&mut self, id: u64, request: Client) {
        write_frame(&mut self.connection, id, &Message::Client(request)).unwrap();
    }

    fn next(&mut self) -> (u64, Message) {
        read_frame(&mut self.connection)
            .unwrap()
            .expect("fixture reply")
    }

    fn start_work(&mut self, id: u64) {
        self.send(id, Client::Start("短い質問".into()));
        assert_eq!(self.next(), (id, Message::Stage(Stage::Generating)));
    }

    fn disconnect_and_wait(&mut self, success: bool) {
        self.connection.shutdown(std::net::Shutdown::Both).unwrap();
        self.wait(success);
    }

    fn wait(&mut self, success: bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert_eq!(status.success(), success);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "fixture did not exit after disconnect"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn handles_two_questions_in_one_process() {
    let mut fixture = Fixture::start(false);
    for id in [1, 2] {
        fixture.start_work(id);
        assert_eq!(
            fixture.next(),
            (
                id,
                Message::Terminal(Terminal::Answer("synthetic answer".into()))
            )
        );
    }
    fixture.disconnect_and_wait(true);
}

#[test]
fn busy_cancel_and_later_request_do_not_publish_the_first_answer() {
    let mut fixture = Fixture::start(true);
    fixture.start_work(1);
    fixture.send(2, Client::Start("next".into()));
    assert_eq!(
        fixture.next(),
        (2, Message::Terminal(Terminal::Failed(Failure::Busy)))
    );
    fixture.send(1, Client::Cancel);
    assert_eq!(
        fixture.next(),
        (1, Message::Terminal(Terminal::Failed(Failure::Cancelled)))
    );
    fixture.start_work(3);
    assert_eq!(
        fixture.next(),
        (
            3,
            Message::Terminal(Terminal::Answer("synthetic answer".into()))
        )
    );
    fixture.disconnect_and_wait(true);
}

#[test]
fn a_cancel_for_another_request_keeps_the_active_request_running() {
    let mut fixture = Fixture::start(true);
    fixture.start_work(1);
    fixture.send(2, Client::Cancel);
    fixture.send(3, Client::Start("next".into()));
    assert_eq!(
        fixture.next(),
        (3, Message::Terminal(Terminal::Failed(Failure::Busy)))
    );
    fixture.send(1, Client::Cancel);
    assert_eq!(
        fixture.next(),
        (1, Message::Terminal(Terminal::Failed(Failure::Cancelled)))
    );
    fixture.disconnect_and_wait(true);
}

#[test]
fn repeating_a_cancel_does_not_repeat_the_terminal_reply() {
    let mut fixture = Fixture::start(true);
    fixture.start_work(1);
    fixture.send(1, Client::Cancel);
    assert_eq!(
        fixture.next(),
        (1, Message::Terminal(Terminal::Failed(Failure::Cancelled)))
    );
    fixture.send(1, Client::Cancel);
    fixture.start_work(2);
    assert_eq!(
        fixture.next(),
        (
            2,
            Message::Terminal(Terminal::Answer("synthetic answer".into()))
        )
    );
    fixture.disconnect_and_wait(true);
}

#[test]
fn starting_a_completed_request_id_ends_the_fixture_without_a_second_answer() {
    let mut fixture = Fixture::start(false);
    fixture.start_work(1);
    assert_eq!(
        fixture.next(),
        (
            1,
            Message::Terminal(Terminal::Answer("synthetic answer".into()))
        )
    );
    fixture.send(1, Client::Start("repeated request".into()));
    assert!(read_frame(&mut fixture.connection).unwrap().is_none());
    fixture.wait(false);
}

#[test]
fn held_work_expires_and_next_question_can_finish() {
    let mut fixture = Fixture::start(true);
    fixture.start_work(1);
    assert_eq!(
        fixture.next(),
        (1, Message::Terminal(Terminal::Failed(Failure::Deadline)))
    );
    fixture.start_work(2);
    assert_eq!(
        fixture.next(),
        (
            2,
            Message::Terminal(Terminal::Answer("synthetic answer".into()))
        )
    );
    fixture.disconnect_and_wait(true);
}

#[test]
fn disconnect_drops_active_work_and_an_invalid_frame_closes_the_process() {
    let mut fixture = Fixture::start(true);
    fixture.start_work(1);
    fixture.disconnect_and_wait(true);

    let mut malformed = Fixture::start(false);
    malformed
        .connection
        .write_all(&u32::MAX.to_be_bytes())
        .unwrap();
    assert!(read_frame(&mut malformed.connection).unwrap().is_none());
    malformed.wait(false);
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires the pinned Linux llama-completion and Granite model"]
fn real_engine_cancels_then_completes_and_exits() {
    let engine = std::env::var("NAGI_FIXTURE_LLAMA_COMPLETION").unwrap();
    let model = std::env::var("NAGI_FIXTURE_GRANITE").unwrap();
    let mut fixture = Fixture::start_with(&["--llama", &engine, &model], Duration::from_secs(180));
    exercise_real_engine(&mut fixture);
}

#[cfg(target_os = "linux")]
#[test]
fn a_non_executable_single_profile_is_refused_before_model_readback() {
    let output = Command::new(env!("CARGO_BIN_EXE_nagi-local-ai-process-fixture"))
        .args(["--llama", "/dev/null", "/dev/null/unused-model"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert!(diagnostic.contains("the fixture needs a regular executable"));
}

#[test]
fn invalid_profile_pair_is_rejected_before_model_and_transport_initialization() {
    for (optimized, expected) in [
        (
            "/usr/bin/./true",
            "two fixture CPU profiles must refer to distinct executables",
        ),
        ("/usr/bin", "the fixture needs a regular executable"),
        ("/dev/null", "the fixture needs a regular executable"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_nagi-local-ai-process-fixture"))
            .args([
                "--llama-profiles",
                "/usr/bin/true",
                optimized,
                "/dev/null/unused-model",
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!output.status.success(), "{optimized}");
        assert!(output.stdout.is_empty());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains(expected), "{diagnostic}");
        assert!(!diagnostic.contains("completion-profile="));
        assert!(!diagnostic.contains("unused-model"));
    }
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires both pinned Linux completion profiles, the pinned model and a fixed CPU profile"]
fn real_engine_uses_the_expected_cpu_profile() {
    use std::io::Read;

    let baseline = std::env::var("NAGI_FIXTURE_LLAMA_COMPLETION").unwrap();
    let avx2 = std::env::var("NAGI_FIXTURE_LLAMA_AVX2_COMPLETION").unwrap();
    let model = std::env::var("NAGI_FIXTURE_GRANITE").unwrap();
    let expected = std::env::var("NAGI_FIXTURE_EXPECTED_CPU_PROFILE").unwrap();
    assert!(matches!(expected.as_str(), "baseline" | "avx2"));
    assert_ne!(
        std::fs::canonicalize(&baseline).unwrap(),
        std::fs::canonicalize(&avx2).unwrap()
    );

    let mut command = Command::new(env!("CARGO_BIN_EXE_nagi-local-ai-process-fixture"));
    command
        .args(["--llama-profiles", &baseline, &avx2, &model])
        .stderr(Stdio::piped());
    let mut fixture = Fixture::start_command(command, Duration::from_secs(180));
    exercise_real_engine(&mut fixture);

    let mut diagnostics = String::new();
    fixture
        .child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut diagnostics)
        .unwrap();
    let profile = diagnostics
        .lines()
        .filter_map(|line| line.strip_prefix("nagi-ai-fixture: completion-profile="))
        .collect::<Vec<_>>();
    assert_eq!(profile, [expected]);
    println!("verified completion profile: {}", profile[0]);
}

#[cfg(target_os = "linux")]
fn exercise_real_engine(fixture: &mut Fixture) {
    fixture.send(
        1,
        Client::Start("Write a short explanation of rain.".into()),
    );
    assert_eq!(fixture.next(), (1, Message::Stage(Stage::LoadingModel)));
    fixture.send(1, Client::Cancel);
    assert_eq!(
        fixture.next(),
        (1, Message::Terminal(Terminal::Failed(Failure::Cancelled)))
    );

    let started = Instant::now();
    fixture.send(2, Client::Start("Ice floats in water because".into()));
    assert_eq!(fixture.next(), (2, Message::Stage(Stage::LoadingModel)));
    let (id, result) = fixture.next();
    assert_eq!(id, 2);
    let Message::Terminal(Terminal::Answer(answer)) = result else {
        panic!("expected generated answer, got {result:?}");
    };
    assert!(!answer.trim().is_empty());
    println!(
        "load_and_generate_seconds={:.3} answer_bytes={}",
        started.elapsed().as_secs_f64(),
        answer.len()
    );
    fixture.disconnect_and_wait(true);
}
