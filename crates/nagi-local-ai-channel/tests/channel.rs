use nagi_local_ai_channel::{
    read_frame, write_frame, Admission, Client, Failure, FrameError, Lifecycle, Message, Stage,
    Stop, Terminal, MAX_FRAME_BYTES, MAX_PROMPT_BYTES, VERSION,
};
use std::io::{Cursor, Read};
use std::time::{Duration, Instant};

const WORK: Duration = Duration::from_secs(5);
const SEND: Duration = Duration::from_secs(2);

#[test]
fn measured_answer_binds_the_count_and_text_to_one_bounded_terminal() {
    let answer = |generated_tokens| {
        Message::Terminal(Terminal::MeasuredAnswer {
            text: "答え".into(),
            generated_tokens,
        })
    };
    let mut wire = Vec::new();
    write_frame(&mut wire, 7, &answer(64)).unwrap();
    assert_eq!(read_frame(&mut &wire[..]).unwrap(), Some((7, answer(64))));
    for invalid in [0, 65] {
        let mut rejected = Vec::new();
        assert!(matches!(
            write_frame(&mut rejected, 7, &answer(invalid)),
            Err(FrameError::Invalid)
        ));
        assert!(rejected.is_empty());
        let raw = serde_json::json!({"version": VERSION, "id": 7, "message": answer(invalid)});
        let payload = serde_json::to_vec(&raw).unwrap();
        let invalid_wire = [&(payload.len() as u32).to_be_bytes()[..], &payload].concat();
        assert!(matches!(
            read_frame(&mut &invalid_wire[..]),
            Err(FrameError::Invalid)
        ));
    }
}

#[test]
fn bounded_frame_round_trips_and_eof_is_distinct_from_truncation() {
    let mut wire = Vec::new();
    write_frame(
        &mut wire,
        1,
        &Message::Client(Client::Start("日本語".into())),
    )
    .unwrap();
    write_frame(&mut wire, 1, &Message::Stage(Stage::Generating)).unwrap();
    write_frame(
        &mut wire,
        1,
        &Message::Terminal(Terminal::Answer("答え".into())),
    )
    .unwrap();
    let mut stream = Cursor::new(&wire);
    assert_eq!(
        read_frame(&mut stream).unwrap(),
        Some((1, Message::Client(Client::Start("日本語".into()))))
    );
    assert_eq!(
        read_frame(&mut stream).unwrap(),
        Some((1, Message::Stage(Stage::Generating)))
    );
    assert_eq!(
        read_frame(&mut stream).unwrap(),
        Some((1, Message::Terminal(Terminal::Answer("答え".into()))))
    );
    assert!(read_frame(&mut stream).unwrap().is_none());
    assert!(matches!(
        read_frame(&mut &wire[..2]),
        Err(FrameError::Io(_))
    ));
    let mut truncated = &wire[..wire.len() - 1];
    read_frame(&mut truncated).unwrap().unwrap();
    read_frame(&mut truncated).unwrap().unwrap();
    assert!(matches!(read_frame(&mut truncated), Err(FrameError::Io(_))));
}

#[test]
fn over_limit_is_rejected_before_reading_the_body() {
    struct PrefixOnly(Cursor<[u8; 4]>);
    impl Read for PrefixOnly {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            assert!(self.0.position() < 4, "attempted to read oversized body");
            self.0.read(bytes)
        }
    }
    let len = (MAX_FRAME_BYTES as u32 + 1).to_be_bytes();
    assert!(matches!(
        read_frame(&mut PrefixOnly(Cursor::new(len))),
        Err(FrameError::TooLarge)
    ));
    let mut wire = Vec::new();
    assert!(matches!(
        write_frame(
            &mut wire,
            1,
            &Message::Client(Client::Start("x".repeat(MAX_PROMPT_BYTES + 1)))
        ),
        Err(FrameError::TooLarge)
    ));
    assert!(wire.is_empty());
}

#[test]
fn version_unknown_operation_invalid_utf8_and_zero_id_are_rejected() {
    fn decode(body: &[u8]) -> Result<Option<(u64, Message)>, FrameError> {
        let mut wire = (body.len() as u32).to_be_bytes().to_vec();
        wire.extend(body);
        read_frame(&mut &wire[..])
    }
    assert!(matches!(
        decode(br#"{"version":255,"id":1,"message":{"kind":"client","body":{"kind":"cancel"}}}"#),
        Err(FrameError::Version)
    ));
    let unknown = format!(r#"{{"version":{VERSION},"id":1,"message":{{"kind":"unlisted"}}}}"#);
    assert!(matches!(
        decode(unknown.as_bytes()),
        Err(FrameError::Invalid)
    ));
    assert!(matches!(decode(b"\xff"), Err(FrameError::Invalid)));
    assert!(matches!(
        write_frame(&mut Vec::new(), 0, &Message::Client(Client::Cancel)),
        Err(FrameError::Invalid)
    ));
}

#[test]
fn mock_engine_runs_once_busy_does_no_work_and_next_request_succeeds() {
    let now = Instant::now();
    let mut channel = Lifecycle::default();
    assert_eq!(channel.start(1, now + WORK), Admission::Accepted);
    assert_eq!(channel.start(2, now + WORK), Admission::Busy);
    assert!(channel.stage_allowed(1, now));
    let mut calls = 0;
    let mut mock = |question: &str| {
        calls += 1;
        Terminal::Answer(question.to_uppercase())
    };
    assert!(channel.approve(1, mock("answer"), now));
    assert_eq!(
        channel.begin_write(1, now, SEND),
        Some(Terminal::Answer("ANSWER".into()))
    );
    assert!(channel.begin_write(1, now, SEND).is_none());
    assert!(channel.finish_write(1, now, true));
    assert!(!channel.finish_write(1, now, true));
    assert_eq!(channel.start(2, now + WORK), Admission::Stale);
    assert_eq!(channel.start(3, now + WORK), Admission::Accepted);
    assert!(channel.approve(3, mock("second"), now));
    assert_eq!(calls, 2);
}

#[test]
fn cancel_before_send_discards_the_result_and_late_events() {
    let now = Instant::now();
    let mut channel = Lifecycle::default();
    channel.start(1, now + WORK);
    assert!(channel.approve(1, Terminal::Failed(Failure::ModelUnavailable), now));
    assert_eq!(channel.cancel(1, now), Some(Stop::Cancelled(1)));
    assert!(channel.begin_write(1, now, SEND).is_none());
    assert!(!channel.stage_allowed(1, now));
    assert_eq!(channel.start(2, now + WORK), Admission::Accepted);
    assert!(!channel.approve(1, Terminal::Answer("late".into()), now));
}

#[test]
fn sending_ignores_work_deadline_but_stops_at_its_own_deadline() {
    let now = Instant::now();
    let mut channel = Lifecycle::default();
    channel.start(1, now + WORK);
    channel.approve(1, Terminal::Answer("done".into()), now);
    let send_start = now + WORK - Duration::from_millis(1);
    assert!(channel.begin_write(1, send_start, SEND).is_some());
    assert_eq!(channel.expire(now + WORK), None);
    assert!(channel.finish_write(1, now + WORK, true));

    channel.start(2, now + WORK);
    channel.approve(2, Terminal::Answer("done".into()), now);
    channel.begin_write(2, send_start, SEND);
    assert_eq!(
        channel.expire(send_start + SEND),
        Some(Stop::SendDeadline(2))
    );
    assert!(!channel.finish_write(2, send_start + SEND, true));
    assert_eq!(channel.start(3, now + WORK), Admission::Closed);
}

#[test]
fn write_failure_and_revocation_discard_in_flight_results() {
    let now = Instant::now();
    for revoke in [false, true] {
        let mut channel = Lifecycle::default();
        channel.start(1, now + WORK);
        channel.approve(1, Terminal::Answer("done".into()), now);
        channel.begin_write(1, now, SEND);
        if revoke {
            assert_eq!(channel.revoke(), Some(Stop::Revoked(1)));
            assert!(!channel.finish_write(1, now, true));
        } else {
            assert!(!channel.finish_write(1, now, false));
        }
        assert_eq!(channel.start(2, now + WORK), Admission::Closed);
    }
}

#[test]
fn a_delayed_engine_stop_blocks_the_next_request() {
    for cancelled in [false, true] {
        let now = Instant::now();
        let stop_time = now + WORK;
        let mut channel = Lifecycle::default();
        assert_eq!(channel.start(1, stop_time), Admission::Accepted);
        if cancelled {
            assert_eq!(channel.cancel(1, now), Some(Stop::Cancelled(1)));
        } else {
            assert_eq!(channel.expire(stop_time), Some(Stop::WorkDeadline(1)));
        }
        let now = if cancelled { now } else { stop_time };
        assert_eq!(channel.start(2, now + WORK), Admission::Busy);
        assert_eq!(channel.cancel(1, now), None);
        assert!(!channel.stage_allowed(1, now));
        assert!(!channel.approve(1, Terminal::Answer("late".into()), now));
        assert!(!channel.confirm_stopped(2, now));
        assert_eq!(channel.start(3, now + WORK), Admission::Busy);
        assert!(channel.confirm_stopped(1, now));
        assert_eq!(channel.start(4, now + WORK), Admission::Accepted);
        assert!(!channel.confirm_stopped(1, now));
    }
}

#[test]
fn a_missing_stop_confirmation_or_revocation_closes_the_connection() {
    for revoke in [false, true] {
        let now = Instant::now();
        let mut channel = Lifecycle::default();
        channel.start(1, now + WORK);
        assert_eq!(channel.cancel(1, now), Some(Stop::Cancelled(1)));
        if revoke {
            assert_eq!(channel.revoke(), Some(Stop::Revoked(1)));
        } else {
            let late = now + Duration::from_secs(1);
            assert!(!channel.confirm_stopped(1, late));
            assert_eq!(channel.expire(late), Some(Stop::StopDeadline(1)));
        }
        assert!(!channel.confirm_stopped(1, now));
        assert_eq!(channel.start(2, now + WORK), Admission::Closed);
    }
}

#[test]
fn expiry_before_the_write_and_cancellation_during_it_preserve_single_completion() {
    let now = Instant::now();
    let mut channel = Lifecycle::default();
    channel.start(1, now + WORK);
    channel.approve(1, Terminal::Answer("one".into()), now);
    assert!(channel.begin_write(1, now + WORK, SEND).is_none());
    assert_eq!(channel.expire(now + WORK), Some(Stop::WorkDeadline(1)));
    channel.start(2, now + WORK);
    channel.approve(2, Terminal::Answer("two".into()), now);
    assert!(channel.begin_write(2, now, SEND).is_some());
    assert_eq!(channel.cancel(2, now), Some(Stop::Cancelled(2)));
    assert!(channel.is_closed());
    assert!(!channel.finish_write(2, now, true));
}
