//! T-10, T-11 and T-13 of the Home owner channel design, as far as the
//! contract decides them: the wire form of a search, its limits, and the order
//! of the answers when a request overtakes it. No search runs here, and
//! everything runs on the Host.

use nagi_home_owner_channel::{
    cut_text, FoundItem, FoundKind, HomeApp, HomeEnd, HomeOperation, HomeResult, OwnerEnd,
    SearchTarget, MAX_FOUND_TEXT_BYTES, MAX_FRAME_BYTES, MAX_ITEMS_PER_TARGET, MAX_OBJECT_ID_BYTES,
    MAX_SEARCH_TEXT_BYTES,
};
use serde_json::{json, Value};
use std::io::{self, Cursor, ErrorKind};
use FoundKind::{File, Folder, Note};
use SearchTarget::{Files, Notes};

fn frame(message: &Value) -> Vec<u8> {
    raw_frame(&message.to_string())
}

fn raw_frame(json: &str) -> Vec<u8> {
    let mut bytes = (json.len() as u32).to_be_bytes().to_vec();
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

/// Every message in `bytes`, which must end with a whole frame.
fn messages(mut bytes: &[u8]) -> Vec<Value> {
    let mut all = Vec::new();
    while !bytes.is_empty() {
        let length = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
        assert!(length + 4 <= MAX_FRAME_BYTES);
        all.push(serde_json::from_slice(&bytes[4..4 + length]).unwrap());
        bytes = &bytes[4 + length..];
    }
    all
}

fn search(text: &str, targets: &[SearchTarget]) -> HomeOperation {
    HomeOperation::Search {
        text: text.to_owned(),
        targets: targets.to_vec(),
    }
}

fn open_notes() -> HomeOperation {
    HomeOperation::OpenApp {
        id: "org.nagi.notes".to_owned(),
    }
}

fn item(kind: FoundKind, object_id: &str) -> FoundItem {
    let app_id = match kind {
        File | Folder => "org.nagi.files",
        Note => "org.nagi.notes",
    };
    FoundItem {
        object_id: object_id.to_owned(),
        kind,
        title: "plan.txt".to_owned(),
        title_cut: false,
        location: "Documents".to_owned(),
        location_cut: false,
        modified_unix_seconds: Some(0),
        app_id: app_id.to_owned(),
    }
}

fn items(kind: FoundKind, count: usize) -> Vec<FoundItem> {
    (0..count).map(|n| item(kind, &format!("o{n}"))).collect()
}

fn found(items: Vec<FoundItem>, unavailable: &[SearchTarget]) -> HomeResult {
    HomeResult::Found {
        items,
        unavailable: unavailable.to_vec(),
    }
}

fn search_message(request_id: u64) -> Value {
    json!({"version": 1, "request_id": request_id, "operation": "search",
        "text": "plan", "targets": ["files"]})
}

fn list_message(request_id: u64) -> Value {
    json!({"version": 1, "request_id": request_id, "operation": "list_apps"})
}

fn item_message() -> Value {
    json!({"object_id": "o1", "kind": "file", "title": "plan.txt", "title_cut": false,
        "location": "Documents", "location_cut": false, "modified_unix_seconds": 0,
        "app_id": "org.nagi.files"})
}

fn found_message(items: Value, unavailable: Value) -> Value {
    json!({"version": 1, "request_id": 1, "result": "found",
        "items": items, "unavailable": unavailable})
}

fn receive(message: &Value) -> io::Result<HomeOperation> {
    OwnerEnd::new().receive(&mut Cursor::new(frame(message)))
}

/// Home's view of `reply` to a search of `targets`.
fn answer_to(targets: &[SearchTarget], reply: Vec<u8>) -> io::Result<Option<HomeResult>> {
    let mut home = HomeEnd::new();
    home.send(&mut Vec::new(), &search("plan", targets))?;
    home.receive(&mut Cursor::new(reply))
}

/// What the owner puts on the wire for `result` to a search of `targets`.
fn send_found(targets: &[SearchTarget], result: &HomeResult) -> io::Result<Vec<u8>> {
    let mut request = Vec::new();
    HomeEnd::new().send(&mut request, &search("plan", targets))?;
    let mut owner = OwnerEnd::new();
    owner.receive(&mut Cursor::new(request))?;
    let mut sent = Vec::new();
    owner.reply(&mut sent, result).map(|()| sent)
}

fn kind_of<T: std::fmt::Debug>(result: io::Result<T>, case: &str) -> ErrorKind {
    match result {
        Err(error) => error.kind(),
        Ok(value) => panic!("{case} was accepted as {value:?}"),
    }
}

#[test]
fn resource_open_names_the_target_and_opaque_object_in_its_own_version() {
    let operation = HomeOperation::OpenSearchObject {
        target: Notes,
        object_id: "note-07".into(),
    };
    let mut home = HomeEnd::new();
    let mut owner = OwnerEnd::new();
    let mut request = Vec::new();
    home.send(&mut request, &operation).unwrap();
    let expected = json!({
        "version": 3, "request_id": 1, "operation": "open_search_object",
        "target": "notes", "object_id": "note-07"
    });
    assert_eq!(
        messages(&request).as_slice(),
        std::slice::from_ref(&expected)
    );
    assert_eq!(owner.receive(&mut Cursor::new(request)).unwrap(), operation);
    let mut reply = Vec::new();
    owner.reply(&mut reply, &HomeResult::OpenRefused).unwrap();
    assert_eq!(
        messages(&reply),
        [json!({"version": 3, "request_id": 1, "result": "open_refused"})]
    );
    assert_eq!(
        home.receive(&mut Cursor::new(reply)).unwrap(),
        Some(HomeResult::OpenRefused)
    );

    for (field, value) in [
        ("version", json!(1)),
        ("target", json!("calendar")),
        ("object_id", json!("notes/1")),
        ("object_id", json!("")),
        ("app_id", json!("org.nagi.files")),
    ] {
        let mut invalid = expected.clone();
        invalid[field] = value;
        assert_eq!(kind_of(receive(&invalid), field), ErrorKind::InvalidData);
    }
}

#[test]
fn search_results_cannot_select_another_apps_owner() {
    for (kind, target, wrong_owner) in [
        (File, Files, "org.nagi.notes"),
        (Folder, Files, "org.nagi.settings"),
        (Note, Notes, "org.nagi.files"),
    ] {
        let mut misrouted = item(kind, "opaque-id");
        misrouted.app_id = wrong_owner.to_owned();
        let reply = found_message(json!([&misrouted]), json!([]));
        assert_eq!(
            kind_of(
                send_found(&[target], &found(vec![misrouted], &[])),
                wrong_owner
            ),
            ErrorKind::InvalidInput,
        );
        assert_eq!(
            kind_of(answer_to(&[target], frame(&reply)), wrong_owner),
            ErrorKind::InvalidData,
        );
    }
}

#[test]
fn the_search_messages_are_the_ones_in_the_design() {
    assert_eq!(
        receive(&search_message(1)).unwrap(),
        search("plan", &[Files])
    );
    let mut sent = Vec::new();
    HomeEnd::new()
        .send(&mut sent, &search("plan", &[Files]))
        .unwrap();
    assert_eq!(messages(&sent), [search_message(1)]);

    let mut unknown_time = item(Note, "n-1");
    unknown_time.modified_unix_seconds = None;
    for (result, expected) in [
        (
            found(vec![item(File, "o1")], &[]),
            found_message(json!([item_message()]), json!([])),
        ),
        (found(vec![item(Folder, "o1")], &[Notes]), {
            let mut folder = item_message();
            folder["kind"] = json!("folder");
            found_message(json!([folder]), json!(["notes"]))
        }),
        (found(vec![unknown_time], &[Files]), {
            let mut note = item_message();
            note["kind"] = json!("note");
            note["app_id"] = json!("org.nagi.notes");
            note["object_id"] = json!("n-1");
            // An unknown time is written out, not left out.
            note["modified_unix_seconds"] = Value::Null;
            found_message(json!([note]), json!(["files"]))
        }),
    ] {
        let sent = send_found(&[Files, Notes], &result).unwrap();
        assert_eq!(messages(&sent), [expected]);
        assert_eq!(answer_to(&[Files, Notes], sent).unwrap(), Some(result));
    }
}

#[test]
fn t11_a_target_without_candidates_is_named_and_the_others_are_answered() {
    // The owner reads `notes` although it cannot search it yet.
    let mut request = search_message(1);
    request["targets"] = json!(["files", "notes"]);
    let mut owner = OwnerEnd::new();
    assert_eq!(
        owner.receive(&mut Cursor::new(frame(&request))).unwrap(),
        search("plan", &[Files, Notes])
    );
    let result = found(vec![item(File, "o1")], &[Notes]);
    let mut sent = Vec::new();
    owner.reply(&mut sent, &result).unwrap();
    assert_eq!(answer_to(&[Files, Notes], sent).unwrap(), Some(result));
}

#[test]
fn t11_malformed_searches_are_refused() {
    let with = |field: &str, value: Value| {
        let mut request = search_message(1);
        request[field] = value;
        request
    };
    let without = |field: &str| {
        let mut request = search_message(1);
        request.as_object_mut().unwrap().remove(field);
        request
    };
    for request in [
        with("version", json!(2)),
        with("targets", json!([])),
        with("targets", json!(["files", "files"])),
        with("targets", json!(["files", "mail"])),
        with("targets", json!(["Files"])),
        with("targets", json!("files")),
        // Serde would read this as `files`.
        with("targets", json!([{"files": null}])),
        with("text", json!("")),
        with("text", json!("a".repeat(MAX_SEARCH_TEXT_BYTES + 1))),
        with("text", json!("あ".repeat(MAX_SEARCH_TEXT_BYTES / 3 + 1))),
        with("text", Value::Null),
        with("profile", json!("a")),
        without("text"),
        without("targets"),
        without("version"),
    ] {
        // `receive` has no writer: a refused request cannot get an answer.
        assert_eq!(
            kind_of(receive(&request), &request.to_string()),
            ErrorKind::InvalidData
        );
    }
    let twice = r#"{"version":1,"request_id":1,"operation":"search","text":"a","text":"b","targets":["files"]}"#;
    assert_eq!(
        kind_of(
            OwnerEnd::new().receive(&mut Cursor::new(raw_frame(twice))),
            twice
        ),
        ErrorKind::InvalidData
    );
    let longest = "a".repeat(MAX_SEARCH_TEXT_BYTES);
    assert_eq!(
        receive(&with("text", json!(longest))).unwrap(),
        search(&longest, &[Files])
    );

    // Home does not send what the owner would close on.
    for bad in [
        search("", &[Files]),
        search(&"a".repeat(MAX_SEARCH_TEXT_BYTES + 1), &[Files]),
        search("a", &[]),
        search("a", &[Notes, Notes]),
    ] {
        let mut home = HomeEnd::new();
        let mut sent = Vec::new();
        assert_eq!(
            kind_of(home.send(&mut sent, &bad), "a bad search"),
            ErrorKind::InvalidInput
        );
        assert!(sent.is_empty());
        home.send(&mut sent, &search("plan", &[Files])).unwrap();
        assert_eq!(messages(&sent), [search_message(1)]);
    }
}

#[test]
fn malformed_search_answers_are_refused() {
    let with = |field: &str, value: Value| {
        let mut changed = item_message();
        changed[field] = value;
        found_message(json!([changed]), json!([]))
    };
    let without = |field: &str| {
        let mut changed = item_message();
        changed.as_object_mut().unwrap().remove(field);
        found_message(json!([changed]), json!([]))
    };
    let good = found_message(json!([item_message()]), json!([]));
    assert!(answer_to(&[Files], frame(&good)).is_ok());

    let mut cases: Vec<Value> = item_message()
        .as_object()
        .unwrap()
        .keys()
        .map(|field| without(field))
        .collect();
    cases.extend([
        with("reason", json!("io")),
        with("object_id", json!("")),
        with("object_id", json!("A")),
        with("object_id", json!("a/b")),
        with("object_id", json!("a".repeat(MAX_OBJECT_ID_BYTES + 1))),
        with("object_id", json!(1)),
        with("kind", json!("directory")),
        with("kind", json!({"file": null})),
        with("title", json!("a".repeat(MAX_FOUND_TEXT_BYTES + 1))),
        with("location", json!("a".repeat(MAX_FOUND_TEXT_BYTES + 1))),
        with("title_cut", json!(0)),
        with("modified_unix_seconds", json!(-1)),
        with("modified_unix_seconds", json!("0")),
        with("app_id", json!("Files")),
        found_message(
            json!([["o1", "file", "a", false, "b", false, 0, "a"]]),
            json!([]),
        ),
        found_message(Value::Null, json!([])),
        found_message(json!([]), json!(["mail"])),
        found_message(json!([]), json!([{"files": null}])),
        found_message(json!([]), json!(["files", "files"])),
        json!({"version": 1, "request_id": 1, "result": "found", "items": []}),
        json!({"version": 1, "request_id": 1, "result": "found", "unavailable": []}),
        json!({"version": 1, "request_id": 1, "result": "apps", "apps": []}),
        json!({"version": 1, "request_id": 2, "result": "found", "items": [], "unavailable": []}),
    ]);
    for reply in cases {
        assert_eq!(
            kind_of(answer_to(&[Files], frame(&reply)), &reply.to_string()),
            ErrorKind::InvalidData
        );
    }
}

#[test]
fn both_ends_hold_the_limits_of_an_answer() {
    let longest = "a".repeat(MAX_OBJECT_ID_BYTES);
    let mut full = items(File, MAX_ITEMS_PER_TARGET);
    full.extend(items(Note, MAX_ITEMS_PER_TARGET));
    let mixed: Vec<_> = items(File, MAX_ITEMS_PER_TARGET / 2)
        .into_iter()
        .chain(items(Folder, MAX_ITEMS_PER_TARGET / 2 + 1))
        .collect();
    for (targets, result, valid) in [
        (&[Files][..], found(vec![], &[]), true),
        (&[Files], found(vec![], &[Files]), true),
        (&[Files], found(vec![item(File, &longest)], &[]), true),
        (&[Files, Notes], found(full, &[]), true),
        // Files and folders are one target.
        (&[Files, Notes], found(mixed, &[]), false),
        (
            &[Files, Notes],
            found(items(Note, MAX_ITEMS_PER_TARGET + 1), &[]),
            false,
        ),
        // Only what was asked for, and no candidates of an unavailable target.
        (&[Files], found(items(Note, 1), &[]), false),
        (&[Files], found(vec![], &[Notes]), false),
        (&[Files, Notes], found(items(Folder, 1), &[Files]), false),
        (&[Files, Notes], found(vec![], &[Notes, Notes]), false),
    ] {
        let case = format!("{targets:?} {result:?}");
        let sent = send_found(targets, &result);
        // The same answer as raw JSON, so that Home's own check is reached.
        let HomeResult::Found { items, unavailable } = &result else {
            unreachable!()
        };
        let raw = found_message(
            serde_json::to_value(items).unwrap(),
            serde_json::to_value(unavailable).unwrap(),
        );
        let read = answer_to(targets, frame(&raw));
        if valid {
            assert_eq!(messages(&sent.unwrap()), [raw], "{case}");
            assert_eq!(read.unwrap(), Some(result), "{case}");
        } else {
            assert_eq!(kind_of(sent, &case), ErrorKind::InvalidInput);
            assert_eq!(kind_of(read, &case), ErrorKind::InvalidData);
        }
    }
}

#[test]
fn an_answer_that_does_not_fit_loses_its_last_items() {
    // A control character takes six bytes in JSON.
    let wide = |count: usize| -> Vec<FoundItem> {
        let mut all = items(File, count);
        for item in &mut all {
            item.title = "\u{1}".repeat(MAX_FOUND_TEXT_BYTES);
            item.location = item.title.clone();
        }
        all
    };
    let all = wide(MAX_ITEMS_PER_TARGET);
    let sent = send_found(&[Files, Notes], &found(all.clone(), &[Notes])).unwrap();
    let Some(HomeResult::Found { items, unavailable }) =
        answer_to(&[Files, Notes], sent.clone()).unwrap()
    else {
        panic!("not an answer to a search");
    };
    assert_eq!(unavailable, [Notes]);
    assert!(!items.is_empty() && items.len() < all.len());
    assert_eq!(items, all[..items.len()]);

    // One more would not have fitted.
    let next = serde_json::to_vec(&all[items.len()]).unwrap().len() + 1;
    assert!(sent.len() <= MAX_FRAME_BYTES && sent.len() + next > MAX_FRAME_BYTES);

    // A later, smaller item does not take the place of a better one.
    let mut mixed = all;
    let last = mixed.len() - 1;
    mixed[last] = item(File, "small");
    let sent = send_found(&[Files, Notes], &found(mixed, &[Notes])).unwrap();
    let kept = messages(&sent)[0]["items"].as_array().unwrap().len();
    assert_eq!(kept, items.len());
}

#[test]
fn an_open_requires_a_matching_row_in_the_last_completed_search_reply() {
    let mut candidates = items(File, MAX_ITEMS_PER_TARGET);
    for row in &mut candidates {
        row.title = "\u{1}".repeat(MAX_FOUND_TEXT_BYTES);
        row.location = row.title.clone();
    }

    let mut owner = OwnerEnd::new();
    let mut request_id = 0;
    let mut receive = |owner: &mut OwnerEnd, body: Value| {
        request_id += 1;
        let mut body = body;
        body["request_id"] = json!(request_id);
        owner.receive(&mut Cursor::new(frame(&body))).unwrap();
    };
    let search_both =
        json!({"version":1, "operation":"search", "text":"plan", "targets":["files","notes"]});
    let open = |target, id: &str| json!({"version":3, "operation":"open_search_object", "target":target, "object_id":id});
    let mut sent = Vec::new();
    receive(&mut owner, open("files", &candidates[0].object_id));
    assert_eq!(
        owner
            .reply(&mut sent, &HomeResult::OpenAccepted)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    assert!(sent.is_empty());
    owner.reply(&mut sent, &HomeResult::OpenRefused).unwrap();

    receive(&mut owner, search_both.clone());
    sent.clear();
    owner
        .reply(&mut sent, &found(candidates.clone(), &[]))
        .unwrap();
    let kept = messages(&sent)[0]["items"].as_array().unwrap().len();
    assert!(kept > 0 && kept < candidates.len());
    assert_eq!(owner.returned_resource_selection(), None);
    for (target, id) in [
        ("files", candidates[kept].object_id.as_str()),
        ("notes", candidates[0].object_id.as_str()),
    ] {
        receive(&mut owner, open(target, id));
        assert_eq!(owner.returned_resource_selection(), None);
        assert_eq!(
            owner
                .reply(&mut Vec::new(), &HomeResult::OpenAccepted)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        owner
            .reply(&mut Vec::new(), &HomeResult::OpenRefused)
            .unwrap();
    }
    let visible = candidates[0].object_id.as_str();
    receive(&mut owner, open("files", visible));
    assert_eq!(owner.returned_resource_selection(), Some((Files, visible)));
    owner
        .reply(&mut Vec::new(), &HomeResult::OpenRefused)
        .unwrap();

    receive(&mut owner, search_both.clone());
    receive(&mut owner, open("files", visible));
    owner.supersede(&mut Vec::new()).unwrap();
    assert_eq!(owner.returned_resource_selection(), None);
    owner
        .reply(&mut Vec::new(), &HomeResult::OpenRefused)
        .unwrap();
    receive(&mut owner, search_both);
    owner
        .reply(&mut Vec::new(), &found(vec![candidates[0].clone()], &[]))
        .unwrap();
    receive(&mut owner, open("files", visible));
    assert_eq!(owner.returned_resource_selection(), Some((Files, visible)));
    owner
        .reply(&mut Vec::new(), &HomeResult::OpenAccepted)
        .unwrap();
    assert_eq!(owner.returned_resource_selection(), None);
}

#[test]
fn a_search_reply_whose_flush_fails_cannot_be_followed_by_an_open() {
    #[derive(Default)]
    struct FlushFailure(Vec<u8>);

    impl io::Write for FlushFailure {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(ErrorKind::BrokenPipe.into())
        }
    }

    let mut owner = OwnerEnd::new();
    owner
        .receive(&mut Cursor::new(frame(&search_message(1))))
        .unwrap();
    let mut stream = FlushFailure::default();
    assert_eq!(
        owner
            .reply(&mut stream, &found(vec![item(File, "o1")], &[]))
            .unwrap_err()
            .kind(),
        ErrorKind::BrokenPipe
    );
    assert_eq!(
        messages(&stream.0),
        [found_message(json!([item_message()]), json!([]))]
    );

    let mut open = Cursor::new(frame(&json!({
        "version":3, "request_id":2, "operation":"open_search_object",
        "target":"files", "object_id":"o1"
    })));
    assert_eq!(
        owner.receive(&mut open).unwrap_err().kind(),
        ErrorKind::NotConnected
    );
    assert_eq!(open.position(), 0);
    assert_eq!(owner.returned_resource_selection(), None);
}

#[test]
fn an_answer_may_fill_the_frame_exactly() {
    let mut all = items(File, MAX_ITEMS_PER_TARGET);
    for item in &mut all {
        item.title.clear();
        item.location.clear();
    }
    let size = |all: &[FoundItem]| {
        frame(&found_message(
            serde_json::to_value(all).unwrap(),
            json!([]),
        ))
        .len()
    };
    let mut missing = MAX_FRAME_BYTES - size(&all);
    for item in &mut all {
        for text in [&mut item.title, &mut item.location] {
            let count = (missing / 6).min(MAX_FOUND_TEXT_BYTES);
            *text = "\u{1}".repeat(count);
            missing -= 6 * count;
        }
    }
    all[0].object_id.push_str(&"x".repeat(missing));
    assert_eq!(size(&all), MAX_FRAME_BYTES);
    let sent = send_found(&[Files], &found(all.clone(), &[])).unwrap();
    assert_eq!(sent.len(), MAX_FRAME_BYTES);
    assert_eq!(
        answer_to(&[Files], sent).unwrap(),
        Some(found(all.clone(), &[]))
    );

    // One byte more costs the last item.
    all[MAX_ITEMS_PER_TARGET - 1].object_id.push('x');
    assert_eq!(size(&all), MAX_FRAME_BYTES + 1);
    let sent = send_found(&[Files], &found(all, &[])).unwrap();
    assert_eq!(
        messages(&sent)[0]["items"].as_array().unwrap().len(),
        MAX_ITEMS_PER_TARGET - 1
    );
}

#[test]
fn long_text_is_cut_between_characters() {
    let exact = "a".repeat(MAX_FOUND_TEXT_BYTES);
    assert_eq!(cut_text(""), (String::new(), false));
    assert_eq!(cut_text(&exact), (exact.clone(), false));
    assert_eq!(cut_text(&format!("{exact}b")), (exact, true));
    // 256 is not a multiple of three, so the last character goes as a whole.
    let (cut, was_cut) = cut_text(&"あ".repeat(100));
    assert_eq!((cut.as_str(), was_cut), ("あ".repeat(85).as_str(), true));
}

/// Home and its owner, with everything each one has sent.
#[derive(Default)]
struct Pair {
    home: HomeEnd,
    owner: OwnerEnd,
    requests: Cursor<Vec<u8>>,
    replies: Cursor<Vec<u8>>,
}

impl Pair {
    fn ask(&mut self, operation: &HomeOperation) {
        self.home.send(self.requests.get_mut(), operation).unwrap();
    }

    fn take(&mut self, operation: &HomeOperation) {
        assert_eq!(&self.owner.receive(&mut self.requests).unwrap(), operation);
    }

    fn supersede(&mut self) {
        self.owner.supersede(self.replies.get_mut()).unwrap();
    }

    fn reply(&mut self, result: &HomeResult) {
        self.owner.reply(self.replies.get_mut(), result).unwrap();
    }

    fn hear(&mut self) -> Option<HomeResult> {
        self.home.receive(&mut self.replies).unwrap()
    }

    /// `(request_id, result)` of every reply so far.
    fn sent(&self) -> Vec<(u64, String)> {
        messages(self.replies.get_ref())
            .iter()
            .map(|reply| {
                (
                    reply["request_id"].as_u64().unwrap(),
                    reply["result"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }
}

fn replies(expected: &[(u64, &str)]) -> Vec<(u64, String)> {
    expected
        .iter()
        .map(|(id, result)| (*id, (*result).to_owned()))
        .collect()
}

#[test]
fn t10_two_overtaken_searches_are_superseded_once_and_the_last_is_answered() {
    let mut pair = Pair::default();
    let queries = ["p", "pl", "pla"].map(|text| search(text, &[Files]));
    for query in &queries {
        pair.ask(query);
    }
    pair.take(&queries[0]);
    pair.take(&queries[1]);
    pair.supersede();
    pair.take(&queries[2]);
    pair.supersede();
    let result = found(vec![item(File, "o1")], &[]);
    pair.reply(&result);

    assert_eq!(
        pair.sent(),
        replies(&[(1, "superseded"), (2, "superseded"), (3, "found")])
    );
    assert_eq!(pair.hear(), None);
    assert_eq!(pair.hear(), None);
    assert_eq!(pair.hear(), Some(result));
}

#[test]
fn t10_an_answered_search_is_not_superseded() {
    // The answer to the first search and the second search cross.
    let mut pair = Pair::default();
    let (first, second) = (search("p", &[Files]), search("pl", &[Files]));
    pair.ask(&first);
    pair.take(&first);
    pair.reply(&found(vec![item(File, "old")], &[]));
    pair.ask(&second);
    pair.take(&second);
    assert_eq!(
        kind_of(pair.owner.supersede(&mut Vec::new()), "supersede"),
        ErrorKind::InvalidInput
    );
    let new = found(vec![item(File, "new")], &[]);
    pair.reply(&new);

    assert_eq!(pair.sent(), replies(&[(1, "found"), (2, "found")]));
    // Home drops the old answer and shows only the one it still wants.
    assert_eq!(pair.hear(), None);
    assert_eq!(pair.hear(), Some(new));
}

#[test]
fn t10_other_requests_overtake_a_search_in_the_same_order() {
    let query = search("p", &[Files]);
    let apps = HomeResult::Apps {
        apps: vec![HomeApp::from_manifest("org.nagi.notes", b"Notes")],
    };
    for (operation, result, name) in [
        (open_notes(), HomeResult::OpenAccepted, "open_accepted"),
        (open_notes(), HomeResult::OpenRefused, "open_refused"),
        (HomeOperation::ListApps, apps, "apps"),
    ] {
        let mut pair = Pair::default();
        pair.ask(&query);
        pair.ask(&operation);
        pair.take(&query);
        pair.take(&operation);
        pair.supersede();
        pair.reply(&result);
        assert_eq!(pair.sent(), replies(&[(1, "superseded"), (2, name)]));

        assert_eq!(pair.hear(), None);
        assert_eq!(pair.hear(), Some(result.clone()));
        // Only an accepted app ends the channel.
        let next = pair.home.send(&mut Vec::new(), &query);
        if result == HomeResult::OpenAccepted {
            assert_eq!(kind_of(next, name), ErrorKind::NotConnected);
        } else {
            next.unwrap();
        }
    }
}

#[test]
fn a_call_skips_the_answers_of_the_searches_it_overtakes() {
    struct Stream<'a>(&'a mut Vec<u8>, Cursor<Vec<u8>>);
    impl io::Write for Stream<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl io::Read for Stream<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.1.read(buffer)
        }
    }
    let mut incoming = frame(&json!({"version": 1, "request_id": 1, "result": "superseded"}));
    incoming.extend(frame(
        &json!({"version": 1, "request_id": 2, "result": "open_refused"}),
    ));
    let mut home = HomeEnd::new();
    let mut sent = Vec::new();
    home.send(&mut sent, &search("plan", &[Files])).unwrap();
    assert_eq!(
        home.call(&mut Stream(&mut sent, Cursor::new(incoming)), &open_notes())
            .unwrap(),
        HomeResult::OpenRefused
    );
    assert_eq!(messages(&sent).len(), 2);
}

#[test]
fn the_owner_answers_an_overtaken_search_before_anything_else() {
    let mut owner = OwnerEnd::new();
    let mut requests = Cursor::new(
        [1, 2, 3]
            .iter()
            .flat_map(|id| frame(&search_message(*id)))
            .collect::<Vec<_>>(),
    );
    let mut sent = Vec::new();
    owner.receive(&mut requests).unwrap();
    // Nothing has overtaken the only search.
    assert_eq!(
        kind_of(owner.supersede(&mut sent), "supersede"),
        ErrorKind::InvalidInput
    );
    owner.receive(&mut requests).unwrap();
    let read = requests.position();
    for refused in [
        owner.reply(&mut sent, &found(vec![], &[])),
        owner.receive(&mut requests).map(drop),
    ] {
        assert_eq!(kind_of(refused, "out of order"), ErrorKind::InvalidInput);
    }
    assert!(sent.is_empty());
    assert_eq!(requests.position(), read);

    owner.supersede(&mut sent).unwrap();
    assert_eq!(
        kind_of(owner.supersede(&mut sent), "a second supersede"),
        ErrorKind::InvalidInput
    );
    owner.reply(&mut sent, &found(vec![], &[])).unwrap();
    assert_eq!(messages(&sent).len(), 2);
}

#[test]
fn t13_only_a_search_may_be_overtaken() {
    let open = |id: u64| json!({"version": 1, "request_id": id, "operation": "open_app", "id": "org.nagi.notes"});
    // The unanswered request is running, or waits behind an overtaken search.
    for first in [list_message(2), open(2)] {
        for behind_search in [false, true] {
            for second in [list_message(3), open(3), search_message(3)] {
                let case = format!("{second} after {first}, behind a search: {behind_search}");
                let mut owner = OwnerEnd::new();
                let mut sent = Vec::new();
                if behind_search {
                    owner
                        .receive(&mut Cursor::new(frame(&search_message(1))))
                        .unwrap();
                }
                owner.receive(&mut Cursor::new(frame(&first))).unwrap();
                if behind_search {
                    owner.supersede(&mut sent).unwrap();
                }
                let before = sent.len();
                assert_eq!(
                    kind_of(owner.receive(&mut Cursor::new(frame(&second))), &case),
                    ErrorKind::InvalidData
                );
                // The channel is over, so the first request gets no answer.
                assert_eq!(
                    kind_of(owner.reply(&mut sent, &HomeResult::OpenRefused), &case),
                    ErrorKind::NotConnected
                );
                assert_eq!(sent.len(), before);
            }
        }
    }

    // Home does not send such a request.
    for first in [HomeOperation::ListApps, open_notes()] {
        let mut home = HomeEnd::new();
        let mut sent = Vec::new();
        home.send(&mut sent, &search("p", &[Files])).unwrap();
        home.send(&mut sent, &first).unwrap();
        let before = sent.len();
        for second in [HomeOperation::ListApps, open_notes(), search("p", &[Files])] {
            assert_eq!(
                kind_of(home.send(&mut sent, &second), "an overlapping request"),
                ErrorKind::InvalidInput
            );
        }
        assert_eq!(sent.len(), before);
    }
}

#[test]
fn an_overtaking_request_still_needs_a_larger_number() {
    for id in [4, 5] {
        let mut owner = OwnerEnd::new();
        owner
            .receive(&mut Cursor::new(frame(&search_message(5))))
            .unwrap();
        assert_eq!(
            kind_of(
                owner.receive(&mut Cursor::new(frame(&search_message(id)))),
                "an old number"
            ),
            ErrorKind::InvalidData
        );
        assert_eq!(
            kind_of(owner.supersede(&mut Vec::new()), "supersede"),
            ErrorKind::NotConnected
        );
    }
}

#[test]
fn home_refuses_answers_that_are_out_of_order() {
    let superseded = |id: u64| json!({"version": 1, "request_id": id, "result": "superseded"});
    let empty = |id: u64| json!({"version": 1, "request_id": id, "result": "found", "items": [], "unavailable": []});
    for (searches, answers, case) in [
        (1, vec![superseded(1)], "nothing overtook the last search"),
        (2, vec![empty(2)], "the second answer first"),
        (
            2,
            vec![superseded(1), empty(1)],
            "two answers to one search",
        ),
        (2, vec![superseded(1), superseded(2)], "both superseded"),
        (1, vec![empty(3)], "a number that was never sent"),
        (2, vec![superseded(2)], "the wrong search superseded"),
        (
            2,
            vec![json!({"version": 2, "request_id": 1, "result": "superseded"})],
            "another version",
        ),
    ] {
        let mut home = HomeEnd::new();
        for _ in 0..searches {
            home.send(&mut Vec::new(), &search("p", &[Files])).unwrap();
        }
        let (last, good) = answers.split_last().unwrap();
        for answer in good {
            assert_eq!(
                home.receive(&mut Cursor::new(frame(answer))).unwrap(),
                None,
                "{case}"
            );
        }
        assert_eq!(
            kind_of(home.receive(&mut Cursor::new(frame(last))), case),
            ErrorKind::InvalidData
        );
        assert_eq!(
            kind_of(home.send(&mut Vec::new(), &search("p", &[Files])), case),
            ErrorKind::NotConnected
        );
    }

    // With no request there is no answer to wait for.
    let mut home = HomeEnd::new();
    let mut unread = Cursor::new(frame(&empty(1)));
    assert_eq!(
        kind_of(home.receive(&mut unread), "no request"),
        ErrorKind::InvalidInput
    );
    assert_eq!(unread.position(), 0);
}

#[test]
fn a_supersede_that_cannot_be_written_ends_the_channel() {
    struct Broken;
    impl io::Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut owner = OwnerEnd::new();
    for id in [1, 2] {
        owner
            .receive(&mut Cursor::new(frame(&search_message(id))))
            .unwrap();
    }
    assert_eq!(
        kind_of(owner.supersede(&mut Broken), "a broken stream"),
        ErrorKind::BrokenPipe
    );
    // Part of the frame may be out, so nothing may follow it.
    assert_eq!(
        kind_of(owner.supersede(&mut Vec::new()), "a second try"),
        ErrorKind::NotConnected
    );
}
