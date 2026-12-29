//! T-1 of the Home owner channel design, and the parts of T-4, T-12 and T-13
//! that the contract itself decides. Everything here runs on the Host.

use nagi_home_owner_channel::{
    HomeApp, HomeEnd, HomeOperation, HomeResult, OwnerEnd, MAX_APPS, MAX_APP_ID_BYTES,
    MAX_APP_NAME_BYTES, MAX_FRAME_BYTES, VERSION,
};
use std::io::{self, Cursor, ErrorKind, Read, Write};

const LIST: &str = r#"{"version":1,"request_id":1,"operation":"list_apps"}"#;
const OPEN: &str = r#"{"version":1,"request_id":1,"operation":"open_app","id":"org.nagi.notes"}"#;

fn frame(json: &str) -> Vec<u8> {
    let mut bytes = (json.len() as u32).to_be_bytes().to_vec();
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

fn json(frame: &[u8]) -> serde_json::Value {
    let length = u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize;
    assert_eq!(length, frame.len() - 4);
    serde_json::from_slice(&frame[4..]).unwrap()
}

fn receive(bytes: &[u8]) -> io::Result<HomeOperation> {
    OwnerEnd::new().receive(&mut Cursor::new(bytes))
}

fn app(id: &str, name: &str) -> HomeApp {
    HomeApp {
        id: id.to_owned(),
        name: name.to_owned(),
    }
}

fn open(id: &str) -> HomeOperation {
    HomeOperation::OpenApp { id: id.to_owned() }
}

/// A stream whose incoming bytes are fixed and whose outgoing bytes are kept.
struct Wire {
    incoming: Cursor<Vec<u8>>,
    outgoing: Vec<u8>,
}

impl Wire {
    fn new(incoming: Vec<u8>) -> Self {
        Self {
            incoming: Cursor::new(incoming),
            outgoing: Vec::new(),
        }
    }
}

impl Read for Wire {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.incoming.read(buffer)
    }
}

impl Write for Wire {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.outgoing.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Send one list request and read `reply` as the answer.
fn list_answer(reply: &str) -> io::Result<HomeResult> {
    HomeEnd::new().call(&mut Wire::new(frame(reply)), &HomeOperation::ListApps)
}

fn assert_invalid<T: std::fmt::Debug>(result: io::Result<T>, case: &str) {
    match result {
        Err(error) => assert_eq!(error.kind(), ErrorKind::InvalidData, "{case}"),
        Ok(value) => panic!("{case} was accepted as {value:?}"),
    }
}

#[test]
fn t1_the_wire_form_is_the_one_in_the_design() {
    assert_eq!(VERSION, 1);
    assert_eq!(receive(&frame(LIST)).unwrap(), HomeOperation::ListApps);
    assert_eq!(receive(&frame(OPEN)).unwrap(), open("org.nagi.notes"));

    let mut home = HomeEnd::new();
    let mut wire = Wire::new(frame(
        r#"{"version":1,"request_id":1,"result":"apps","apps":[{"id":"org.nagi.notes","name":"Notes"}]}"#,
    ));
    assert_eq!(
        home.call(&mut wire, &HomeOperation::ListApps).unwrap(),
        HomeResult::Apps {
            apps: vec![app("org.nagi.notes", "Notes")]
        }
    );
    assert_eq!(
        json(&wire.outgoing),
        serde_json::from_str::<serde_json::Value>(LIST).unwrap()
    );

    for (operation, result, expected) in [
        (
            HomeOperation::ListApps,
            HomeResult::Apps {
                apps: vec![app("org.nagi.notes", "Notes")],
            },
            r#"{"version":1,"request_id":1,"result":"apps","apps":[{"id":"org.nagi.notes","name":"Notes"}]}"#,
        ),
        (
            HomeOperation::ListApps,
            HomeResult::AppsUnavailable,
            r#"{"version":1,"request_id":1,"result":"apps_unavailable"}"#,
        ),
        (
            open("org.nagi.notes"),
            HomeResult::OpenAccepted,
            r#"{"version":1,"request_id":1,"result":"open_accepted"}"#,
        ),
        (
            open("org.nagi.notes"),
            HomeResult::OpenRefused,
            r#"{"version":1,"request_id":1,"result":"open_refused"}"#,
        ),
    ] {
        let request = if operation == HomeOperation::ListApps {
            LIST
        } else {
            OPEN
        };
        let mut owner = OwnerEnd::new();
        owner.receive(&mut Cursor::new(frame(request))).unwrap();
        let mut sent = Vec::new();
        owner.reply(&mut sent, &result).unwrap();
        assert_eq!(
            json(&sent),
            serde_json::from_str::<serde_json::Value>(expected).unwrap()
        );
        assert_eq!(
            HomeEnd::new()
                .call(&mut Wire::new(sent), &operation)
                .unwrap(),
            result
        );
    }
}

#[test]
fn t1_the_length_prefix_is_checked_before_the_body_is_read() {
    assert_invalid(receive(&[0; 4]), "zero length");
    // No body follows: a reader that trusted the length would report the end
    // of the stream instead.
    for length in [MAX_FRAME_BYTES - 3, u32::MAX as usize] {
        assert_invalid(
            receive(&(length as u32).to_be_bytes()),
            &format!("length {length}"),
        );
    }

    let padded = |total: usize| frame(&format!("{LIST}{}", " ".repeat(total - 4 - LIST.len())));
    assert_eq!(padded(MAX_FRAME_BYTES).len(), MAX_FRAME_BYTES);
    assert_eq!(
        receive(&padded(MAX_FRAME_BYTES)).unwrap(),
        HomeOperation::ListApps
    );
    assert_invalid(receive(&padded(MAX_FRAME_BYTES + 1)), "one byte too long");
}

#[test]
fn t1_a_cut_frame_is_refused_at_every_length() {
    let request = frame(OPEN);
    for end in 0..request.len() {
        assert_eq!(
            receive(&request[..end]).unwrap_err().kind(),
            ErrorKind::UnexpectedEof,
            "request cut at {end}"
        );
    }
    let reply = frame(r#"{"version":1,"request_id":1,"result":"apps_unavailable"}"#);
    for end in 0..reply.len() {
        assert_eq!(
            HomeEnd::new()
                .call(
                    &mut Wire::new(reply[..end].to_vec()),
                    &HomeOperation::ListApps
                )
                .unwrap_err()
                .kind(),
            ErrorKind::UnexpectedEof,
            "reply cut at {end}"
        );
    }
}

#[test]
fn t1_malformed_requests_are_refused() {
    for request in [
        // Not one JSON object.
        "{",
        "null",
        "[]",
        r#"["list_apps",1,1]"#,
        r#"{"version":1,"request_id":1,"operation":"list_apps"}{}"#,
        // Unknown fields and operations.
        r#"{"version":1,"request_id":1,"operation":"list_apps","profile":"a"}"#,
        r#"{"version":1,"request_id":1,"operation":"list_apps","id":"org.nagi.notes"}"#,
        r#"{"version":1,"request_id":1,"operation":"open_app","id":"org.nagi.notes","path":"/"}"#,
        r#"{"version":1,"request_id":1,"operation":"close"}"#,
        r#"{"version":1,"request_id":1,"operation":"ListApps"}"#,
        // Missing fields.
        r#"{"request_id":1,"operation":"list_apps"}"#,
        r#"{"version":1,"operation":"list_apps"}"#,
        r#"{"version":1,"request_id":1}"#,
        r#"{"version":1,"request_id":1,"operation":"open_app"}"#,
        // A repeated field must not let the last value win.
        r#"{"version":2,"version":1,"request_id":1,"operation":"list_apps"}"#,
        r#"{"version":1,"request_id":1,"operation":"open_app","operation":"list_apps"}"#,
        r#"{"version":1,"request_id":1,"operation":"open_app","id":"a","id":"b"}"#,
        // Other versions and value types.
        r#"{"version":0,"request_id":1,"operation":"list_apps"}"#,
        r#"{"version":2,"request_id":1,"operation":"list_apps"}"#,
        r#"{"version":"1","request_id":1,"operation":"list_apps"}"#,
        r#"{"version":1,"request_id":0,"operation":"list_apps"}"#,
        r#"{"version":1,"request_id":-1,"operation":"list_apps"}"#,
        r#"{"version":1,"request_id":1.5,"operation":"list_apps"}"#,
        r#"{"version":1,"request_id":null,"operation":"list_apps"}"#,
        r#"{"version":1,"request_id":1,"operation":"open_app","id":null}"#,
    ] {
        assert_invalid(receive(&frame(request)), request);
    }
}

#[test]
fn t1_malformed_replies_are_refused() {
    for reply in [
        r#"["apps_unavailable",1,1]"#,
        r#"{"version":1,"request_id":1,"result":"apps_unavailable","reason":"io"}"#,
        r#"{"version":1,"request_id":1,"result":"apps"}"#,
        r#"{"version":1,"request_id":1,"result":"apps","apps":null}"#,
        r#"{"version":1,"request_id":1,"result":"apps","apps":[["org.nagi.notes","Notes"]]}"#,
        r#"{"version":1,"request_id":1,"result":"apps","apps":[{"id":"org.nagi.notes"}]}"#,
        r#"{"version":1,"request_id":1,"result":"apps","apps":[{"id":"a","name":"A","uid":0}]}"#,
        r#"{"version":1,"request_id":1,"result":"apps","apps":[],"apps":[]}"#,
        r#"{"version":2,"request_id":1,"result":"apps_unavailable"}"#,
        r#"{"request_id":1,"result":"apps_unavailable"}"#,
        r#"{"version":1,"result":"apps_unavailable"}"#,
        r#"{"version":1,"request_id":1,"result":"superseded"}"#,
        // A reply to another request, or to another kind of request.
        r#"{"version":1,"request_id":2,"result":"apps_unavailable"}"#,
        r#"{"version":1,"request_id":0,"result":"apps_unavailable"}"#,
        r#"{"version":1,"request_id":1,"result":"open_accepted"}"#,
        r#"{"version":1,"request_id":1,"result":"open_refused"}"#,
    ] {
        assert_invalid(list_answer(reply), reply);
    }
    assert_invalid(
        HomeEnd::new().call(
            &mut Wire::new(frame(
                r#"{"version":1,"request_id":1,"result":"apps","apps":[]}"#,
            )),
            &open("org.nagi.notes"),
        ),
        "a list as the answer to open_app",
    );
}

#[test]
fn t1_request_ids_must_grow() {
    let request =
        |id: u64| frame(&LIST.replace(r#""request_id":1"#, &format!(r#""request_id":{id}"#)));
    let mut owner = OwnerEnd::new();
    // A gap is fine; the design only asks for growth.
    for id in [1, 2, 9, u64::MAX] {
        owner.receive(&mut Cursor::new(request(id))).unwrap();
        owner
            .reply(&mut Vec::new(), &HomeResult::AppsUnavailable)
            .unwrap();
    }
    for (first, second) in [(5, 5), (5, 4), (u64::MAX, 1)] {
        let mut owner = OwnerEnd::new();
        owner.receive(&mut Cursor::new(request(first))).unwrap();
        owner
            .reply(&mut Vec::new(), &HomeResult::AppsUnavailable)
            .unwrap();
        assert_invalid(
            owner.receive(&mut Cursor::new(request(second))),
            &format!("{second} after {first}"),
        );
        // The channel is over: a good request does not revive it.
        assert_eq!(
            owner
                .receive(&mut Cursor::new(request(u64::MAX)))
                .unwrap_err()
                .kind(),
            ErrorKind::NotConnected
        );
    }
}

#[test]
fn home_numbers_its_requests_and_stops_after_a_failure() {
    let mut home = HomeEnd::new();
    for id in 1..=3 {
        let reply = format!(r#"{{"version":1,"request_id":{id},"result":"open_refused"}}"#);
        let mut wire = Wire::new(frame(&reply));
        // A refused app leaves the channel open for another choice.
        assert_eq!(
            home.call(&mut wire, &open("org.nagi.notes")).unwrap(),
            HomeResult::OpenRefused
        );
        assert_eq!(json(&wire.outgoing)["request_id"], id);
    }

    home.call(&mut Wire::new(Vec::new()), &HomeOperation::ListApps)
        .unwrap_err();
    let mut wire = Wire::new(frame(
        r#"{"version":1,"request_id":5,"result":"apps_unavailable"}"#,
    ));
    assert_eq!(
        home.call(&mut wire, &HomeOperation::ListApps)
            .unwrap_err()
            .kind(),
        ErrorKind::NotConnected
    );
    assert!(wire.outgoing.is_empty());
}

#[test]
fn an_accepted_app_ends_the_channel_on_both_sides() {
    let mut owner = OwnerEnd::new();
    owner.receive(&mut Cursor::new(frame(OPEN))).unwrap();
    let mut sent = Vec::new();
    owner.reply(&mut sent, &HomeResult::OpenAccepted).unwrap();
    let second = frame(&OPEN.replace(r#""request_id":1"#, r#""request_id":2"#));
    let mut unread = Cursor::new(second);
    assert_eq!(
        owner.receive(&mut unread).unwrap_err().kind(),
        ErrorKind::NotConnected
    );
    assert_eq!(unread.position(), 0);

    let mut home = HomeEnd::new();
    assert_eq!(
        home.call(&mut Wire::new(sent), &open("org.nagi.notes"))
            .unwrap(),
        HomeResult::OpenAccepted
    );
    let mut wire = Wire::new(Vec::new());
    assert_eq!(
        home.call(&mut wire, &open("org.nagi.files"))
            .unwrap_err()
            .kind(),
        ErrorKind::NotConnected
    );
    assert!(wire.outgoing.is_empty());
}

#[test]
fn the_owner_answers_each_request_once_and_in_kind() {
    let mut owner = OwnerEnd::new();
    let mut sent = Vec::new();
    let refused = |result: io::Result<()>| {
        assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidInput);
    };
    refused(owner.reply(&mut sent, &HomeResult::AppsUnavailable));

    owner.receive(&mut Cursor::new(frame(LIST))).unwrap();
    refused(owner.reply(&mut sent, &HomeResult::OpenAccepted));
    // A list that cannot be sent leaves the request open, so that the owner
    // can still say that the list is unavailable.
    refused(owner.reply(
        &mut sent,
        &HomeResult::Apps {
            apps: vec![app("org.nagi.notes", " ")],
        },
    ));
    assert!(sent.is_empty());

    owner
        .reply(&mut sent, &HomeResult::AppsUnavailable)
        .unwrap();
    let length = sent.len();
    refused(owner.reply(&mut sent, &HomeResult::AppsUnavailable));
    assert_eq!(sent.len(), length);
}

#[test]
fn a_failed_write_ends_the_channel() {
    struct Broken;
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut owner = OwnerEnd::new();
    owner.receive(&mut Cursor::new(frame(LIST))).unwrap();
    assert_eq!(
        owner
            .reply(&mut Broken, &HomeResult::AppsUnavailable)
            .unwrap_err()
            .kind(),
        ErrorKind::BrokenPipe
    );
    // Part of a frame may be out, so a second answer must not follow it.
    assert_eq!(
        owner
            .reply(&mut Vec::new(), &HomeResult::AppsUnavailable)
            .unwrap_err()
            .kind(),
        ErrorKind::NotConnected
    );
}

#[test]
fn app_ids_follow_the_package_rules_on_both_sides() {
    assert_eq!(MAX_APPS, nagi_package::MAX_SLOTS);
    assert_eq!(MAX_APP_ID_BYTES, nagi_package::MAX_ID_BYTES);
    assert_eq!(MAX_APP_NAME_BYTES, nagi_package::MAX_NAME_BYTES);

    let longest = "a".repeat(MAX_APP_ID_BYTES);
    let too_long = "a".repeat(MAX_APP_ID_BYTES + 1);
    for (id, valid) in [
        ("org.nagi.notes", true),
        ("a-b_c.0", true),
        (longest.as_str(), true),
        (too_long.as_str(), false),
        ("", false),
        ("Org.nagi.notes", false),
        ("org/nagi", false),
        ("org nagi", false),
        ("org.nagi.\u{e9}", false),
    ] {
        // The manifest parser is the reference for the characters.
        let manifest = format!("id={id}\nname=N\nversion=1\nentry=e\n");
        assert_eq!(
            nagi_package::PackageManifest::parse(manifest.as_bytes()).is_ok(),
            valid,
            "manifest {id:?}"
        );

        let request = OPEN.replace("org.nagi.notes", id);
        assert_eq!(receive(&frame(&request)).is_ok(), valid, "request {id:?}");
        let reply = format!(
            r#"{{"version":1,"request_id":1,"result":"apps","apps":[{{"id":"{id}","name":"N"}}]}}"#
        );
        assert_eq!(list_answer(&reply).is_ok(), valid, "reply {id:?}");

        // Home does not send an ID that the owner would close on.
        let mut home = HomeEnd::new();
        let mut wire = Wire::new(frame(
            r#"{"version":1,"request_id":1,"result":"open_refused"}"#,
        ));
        let called = home.call(&mut wire, &open(id));
        assert_eq!(called.is_ok(), valid, "call {id:?}");
        if !valid {
            assert_eq!(called.unwrap_err().kind(), ErrorKind::InvalidInput);
            assert!(wire.outgoing.is_empty());
            // Nothing was sent, so the channel and its numbering go on.
            home.call(&mut wire, &open("org.nagi.notes")).unwrap();
            assert_eq!(json(&wire.outgoing)["request_id"], 1);
        }
    }
}

#[test]
fn a_list_holds_at_most_eight_different_readable_apps() {
    let apps = |count: usize| -> Vec<HomeApp> {
        (0..count)
            .map(|index| app(&format!("app{index}"), &"\"".repeat(MAX_APP_NAME_BYTES)))
            .collect()
    };
    let send = |apps: Vec<HomeApp>| {
        let mut owner = OwnerEnd::new();
        owner.receive(&mut Cursor::new(frame(LIST))).unwrap();
        let mut sent = Vec::new();
        owner
            .reply(&mut sent, &HomeResult::Apps { apps })
            .map(|()| sent)
    };
    let raw = |apps: &[HomeApp]| {
        let items: Vec<_> = apps
            .iter()
            .map(|app| serde_json::json!({"id": app.id, "name": app.name}))
            .collect();
        list_answer(
            &serde_json::json!({"version": 1, "request_id": 1, "result": "apps", "apps": items})
                .to_string(),
        )
    };

    for good in [apps(0), apps(MAX_APPS)] {
        assert_eq!(raw(&good).unwrap(), HomeResult::Apps { apps: good.clone() });
        send(good).unwrap();
    }
    let long = "n".repeat(MAX_APP_NAME_BYTES + 1);
    for bad in [
        apps(MAX_APPS + 1),
        vec![app("a", "A"), app("a", "B")],
        vec![app("a", "")],
        vec![app("a", " \u{3000}")],
        vec![app("a", "A\u{7}")],
        vec![app("a", "A\u{85}")],
        vec![app("a", &long)],
    ] {
        let case = format!("{bad:?}");
        assert_invalid(raw(&bad), &case);
        assert_eq!(
            send(bad).unwrap_err().kind(),
            ErrorKind::InvalidInput,
            "{case}"
        );
    }
}

#[test]
fn t12_an_unreadable_manifest_name_becomes_the_id() {
    let named = |name: &[u8]| HomeApp::from_manifest("org.nagi.notes", name).name;
    assert_eq!(named(b"Notes"), "Notes");
    assert_eq!(named("メモ ".as_bytes()), "メモ ");
    for name in [
        &b"\xff\xfe"[..],
        b"",
        b"  ",
        "\u{3000}".as_bytes(),
        b"No\ttes",
        b"\x1b[31mNotes",
        &[b'n'; MAX_APP_NAME_BYTES + 1],
    ] {
        assert_eq!(named(name), "org.nagi.notes", "{name:?}");
    }

    // One unreadable name does not cost the other apps their place.
    let apps = vec![
        HomeApp::from_manifest("org.nagi.files", b"\xff"),
        HomeApp::from_manifest("org.nagi.notes", b"Notes"),
    ];
    let mut owner = OwnerEnd::new();
    owner.receive(&mut Cursor::new(frame(LIST))).unwrap();
    owner
        .reply(&mut Vec::new(), &HomeResult::Apps { apps })
        .unwrap();
}

/// Keeps what is written until it is flushed, and reports `flush_error` then.
#[derive(Default)]
struct Buffered {
    incoming: Cursor<Vec<u8>>,
    held: Vec<u8>,
    delivered: Vec<u8>,
    flush_error: Option<ErrorKind>,
}

impl Read for Buffered {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        assert!(
            self.held.is_empty(),
            "waiting for an answer to unsent bytes"
        );
        self.incoming.read(buffer)
    }
}

impl Write for Buffered {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.held.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(kind) = self.flush_error {
            return Err(kind.into());
        }
        self.delivered.append(&mut self.held);
        Ok(())
    }
}

#[test]
fn a_message_has_left_a_buffered_stream_before_the_call_goes_on() {
    let mut stream = Buffered {
        incoming: Cursor::new(frame(
            r#"{"version":1,"request_id":1,"result":"apps_unavailable"}"#,
        )),
        ..Buffered::default()
    };
    HomeEnd::new()
        .call(&mut stream, &HomeOperation::ListApps)
        .unwrap();
    assert!(!stream.delivered.is_empty());

    let mut owner = OwnerEnd::new();
    owner.receive(&mut Cursor::new(frame(LIST))).unwrap();
    let mut stream = Buffered::default();
    owner
        .reply(&mut stream, &HomeResult::AppsUnavailable)
        .unwrap();
    assert!(stream.held.is_empty() && !stream.delivered.is_empty());
}

#[test]
fn a_stream_error_never_looks_like_a_call_that_sent_nothing() {
    // Linux reports EINVAL as `InvalidInput`, which this crate keeps for calls
    // that leave the channel usable.
    struct Invalid;
    impl Read for Invalid {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(ErrorKind::InvalidInput.into())
        }
    }
    impl Write for Invalid {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(ErrorKind::InvalidInput.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let failing_flush = || Buffered {
        flush_error: Some(ErrorKind::InvalidInput),
        ..Buffered::default()
    };
    let ended = |first: io::Error, second: io::Error| {
        assert_eq!(first.kind(), ErrorKind::Other);
        assert_eq!(second.kind(), ErrorKind::NotConnected);
    };

    let list = HomeOperation::ListApps;
    let mut home = HomeEnd::new();
    ended(
        home.call(&mut Invalid, &list).unwrap_err(),
        home.call(&mut Invalid, &list).unwrap_err(),
    );
    let mut home = HomeEnd::new();
    ended(
        home.call(&mut failing_flush(), &list).unwrap_err(),
        home.call(&mut failing_flush(), &list).unwrap_err(),
    );
    let mut owner = OwnerEnd::new();
    ended(
        owner.receive(&mut Invalid).unwrap_err(),
        owner.receive(&mut Invalid).unwrap_err(),
    );

    let unavailable = HomeResult::AppsUnavailable;
    let mut owner = OwnerEnd::new();
    owner.receive(&mut Cursor::new(frame(LIST))).unwrap();
    ended(
        owner.reply(&mut Invalid, &unavailable).unwrap_err(),
        owner.reply(&mut Invalid, &unavailable).unwrap_err(),
    );
    let mut owner = OwnerEnd::new();
    owner.receive(&mut Cursor::new(frame(LIST))).unwrap();
    ended(
        owner.reply(&mut failing_flush(), &unavailable).unwrap_err(),
        owner.reply(&mut failing_flush(), &unavailable).unwrap_err(),
    );
}

#[test]
fn activity_open_uses_only_an_event_selector_and_its_own_version() {
    let request = r#"{"version":2,"request_id":1,"operation":"open_activity","event_id":42}"#;
    let operation = HomeOperation::OpenActivity { event_id: 42 };
    let mut home = HomeEnd::new();
    let mut request_bytes = Vec::new();
    home.send(&mut request_bytes, &operation).unwrap();
    assert_eq!(
        json(&request_bytes),
        serde_json::from_str::<serde_json::Value>(request).unwrap()
    );

    let mut owner = OwnerEnd::new();
    assert_eq!(
        owner.receive(&mut Cursor::new(request_bytes)).unwrap(),
        operation
    );
    let mut reply = Vec::new();
    owner.reply(&mut reply, &HomeResult::OpenRefused).unwrap();
    assert_eq!(json(&reply)["version"], 2);
    assert_eq!(
        home.receive(&mut Cursor::new(reply)).unwrap(),
        Some(HomeResult::OpenRefused)
    );

    for invalid in [
        request.replace(r#""version":2"#, r#""version":1"#),
        request.replace(r#""event_id":42"#, r#""event_id":0"#),
        request.replace(r#""event_id":42"#, r#""event_id":42,"object_id":42"#),
        OPEN.replace(r#""version":1"#, r#""version":2"#),
    ] {
        assert_invalid(receive(&frame(&invalid)), &invalid);
    }

    let mut wire = Wire::new(frame(
        r#"{"version":1,"request_id":1,"result":"open_accepted"}"#,
    ));
    assert_invalid(
        HomeEnd::new().call(&mut wire, &operation),
        "v1 Activity reply",
    );
}

#[test]
fn latest_activity_projects_only_the_event_selector() {
    let request = r#"{"version":2,"request_id":1,"operation":"latest_activity"}"#;
    let reply = r#"{"version":2,"request_id":1,"result":"latest_notes_edit","event_id":42}"#;
    let mut request_bytes = Vec::new();
    let mut home = HomeEnd::new();
    home.send(&mut request_bytes, &HomeOperation::LatestActivity)
        .unwrap();
    assert_eq!(json(&request_bytes), json(&frame(request)));

    let mut owner = OwnerEnd::new();
    assert_eq!(
        owner.receive(&mut Cursor::new(request_bytes)).unwrap(),
        HomeOperation::LatestActivity
    );
    let mut reply_bytes = Vec::new();
    assert_eq!(
        owner
            .reply(
                &mut reply_bytes,
                &HomeResult::LatestNotesEdit { event_id: 0 }
            )
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    let result = HomeResult::LatestNotesEdit { event_id: 42 };
    owner.reply(&mut reply_bytes, &result).unwrap();
    assert_eq!(json(&reply_bytes), json(&frame(reply)));
    assert_eq!(
        home.receive(&mut Cursor::new(reply_bytes)).unwrap(),
        Some(result)
    );

    assert_invalid(
        receive(&frame(&request.replace(r#""version":2"#, r#""version":1"#))),
        "v1 latest activity request",
    );
    for invalid in [
        reply.replace(r#""version":2"#, r#""version":1"#),
        reply.replace(r#""event_id":42"#, r#""event_id":42,"object_id":"note""#),
        reply.replace(r#""request_id":1"#, r#""request_id":2"#),
    ] {
        assert_invalid(
            HomeEnd::new().call(
                &mut Wire::new(frame(&invalid)),
                &HomeOperation::LatestActivity,
            ),
            &invalid,
        );
    }
}
