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
        let (connection, child_socket) = UnixStream::pair().unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_nagi-local-ai-process-fixture"));
        command.stdin(Stdio::from(OwnedFd::from(child_socket)));
        if hold_first {
            command.arg("--hold-first");
        }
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
