use std::io::{Cursor, ErrorKind};
use std::num::NonZeroU64;

use nagi_home_owner_channel::{
    HomeEnd, HomeOperation, HomeResult, LocalAiOperation, LocalAiResult, OwnerEnd,
    MAX_LOCAL_AI_ANSWER_BYTES, MAX_LOCAL_AI_PROMPT_BYTES,
};

fn request(home: &mut HomeEnd, owner: &mut OwnerEnd, operation: LocalAiOperation) {
    let operation = HomeOperation::LocalAi(operation);
    let mut frame = Vec::new();
    home.send(&mut frame, &operation).unwrap();
    assert_eq!(owner.receive(&mut Cursor::new(frame)).unwrap(), operation);
}

fn reply(owner: &mut OwnerEnd, home: &mut HomeEnd, result: LocalAiResult) {
    let result = HomeResult::LocalAi(result);
    let mut frame = Vec::new();
    owner.reply(&mut frame, &result).unwrap();
    assert_eq!(home.receive(&mut Cursor::new(frame)).unwrap(), Some(result));
}

#[test]
fn local_ai_round_trip_binds_replies_to_the_operation_and_attempt() {
    let mut home = HomeEnd::new();
    let mut owner = OwnerEnd::new();
    let attempt = NonZeroU64::new(9).unwrap();
    request(
        &mut home,
        &mut owner,
        LocalAiOperation::Start {
            prompt: "空を一文で説明".into(),
        },
    );
    let mut frame = Vec::new();
    assert_eq!(
        home.send(
            &mut frame,
            &HomeOperation::LocalAi(LocalAiOperation::Cancel { attempt })
        )
        .unwrap_err()
        .kind(),
        ErrorKind::InvalidInput
    );
    reply(&mut owner, &mut home, LocalAiResult::Accepted { attempt });
    request(&mut home, &mut owner, LocalAiOperation::Poll { attempt });
    assert_eq!(
        owner
            .reply(
                &mut frame,
                &HomeResult::LocalAi(LocalAiResult::Pending {
                    attempt: NonZeroU64::new(10).unwrap(),
                })
            )
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    assert!(frame.is_empty());
    reply(&mut owner, &mut home, LocalAiResult::Pending { attempt });
    request(&mut home, &mut owner, LocalAiOperation::Cancel { attempt });
    reply(&mut owner, &mut home, LocalAiResult::Cancelled { attempt });
}

#[test]
fn bounded_text_fits_the_same_transport_and_rejects_invalid_input() {
    let mut home = HomeEnd::new();
    let mut owner = OwnerEnd::new();
    let attempt = NonZeroU64::new(1).unwrap();
    for prompt in [
        " \n".to_owned(),
        "a".repeat(MAX_LOCAL_AI_PROMPT_BYTES + 1),
        "no\0".into(),
    ] {
        let mut frame = Vec::new();
        assert_eq!(
            home.send(
                &mut frame,
                &HomeOperation::LocalAi(LocalAiOperation::Start { prompt })
            )
            .unwrap_err()
            .kind(),
            ErrorKind::InvalidInput
        );
        assert!(frame.is_empty());
    }
    request(&mut home, &mut owner, LocalAiOperation::Poll { attempt });
    reply(
        &mut owner,
        &mut home,
        LocalAiResult::Answer {
            attempt,
            text: "\\".repeat(MAX_LOCAL_AI_ANSWER_BYTES),
        },
    );
}

#[test]
fn refuses_v1_local_ai_and_zero_attempts_even_from_peer() {
    for (version, attempt) in [(1, 1), (4, 0)] {
        let body = format!(
            r#"{{"operation":"local_ai","version":{version},"request_id":1,"action":{{"kind":"poll","attempt":{attempt}}}}}"#
        );
        let mut frame = (body.len() as u32).to_be_bytes().to_vec();
        frame.extend(body.bytes());
        assert_eq!(
            OwnerEnd::new()
                .receive(&mut Cursor::new(frame))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
    }
}
