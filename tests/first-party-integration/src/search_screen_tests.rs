//! Search screen acceptance: typed text, the shared coordinator, the real Notes
//! and Files providers, and the typed Open action, without any AI provider.

use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use nagi_files::{Actor as FilesActor, FileName, Location};
use nagi_home_search::search::{SearchCandidate, SearchCoordinator, SearchIdentity};
use nagi_home_search::surface::draw;
use nagi_home_search::{
    CapabilityContext, HomeController, Locale, ProviderDescriptor, ProviderError, SearchCategory,
    SearchContext, SearchError, SearchKey, SearchKeyAction, SearchPhase, SearchProvider,
    SearchQuery, SearchScreen, TypedAction,
};
use nagi_model::{AppId, ObjectId};
use nagi_notes::{
    ActionPolicyError, ActionPrincipal, Block, BlockKind, NotesActionKind, NotesActionPolicy,
};
use nagi_ui::interaction::KeyCode;

use crate::{
    first_party_registry, host_preview_capabilities, insert_preview_file, EmptyHomeSource,
    IntegratedHost, NotesSearchAdapter, OpenObjectError, OpenedObject,
};

fn search(host: &IntegratedHost, screen: &mut SearchScreen, text: &str) {
    screen.set_query(text);
    let query = screen
        .begin(
            host.home.allocate_search_request_id(),
            SearchContext::default(),
            host_preview_capabilities(),
        )
        .unwrap();
    let request_id = query.request_id;
    assert!(screen.receive(request_id, host.home.search(query)));
}

/// Moves with the keyboard entry point until the wanted title is selected.
fn select(screen: &mut SearchScreen, title: &str) {
    for _ in 0..screen.frame().rows.len() {
        screen.select_next();
        if screen.selected_result().unwrap().title == title {
            return;
        }
    }
    panic!("{title} is not on the screen: {:?}", screen.frame());
}

fn seed_file(host: &IntegratedHost, path: &str, bytes: &[u8]) {
    insert_preview_file(host.files.lock().unwrap().provider_mut(), path, bytes).unwrap();
}

fn seed_note(host: &IntegratedHost, title: &str) -> ObjectId {
    let note = host.notes.create_note(title).unwrap();
    note.flush().unwrap().id
}

struct DenyAllNotes;

impl NotesActionPolicy for DenyAllNotes {
    fn authorize(
        &self,
        _principal: ActionPrincipal,
        _action: NotesActionKind,
        _object_id: Option<ObjectId>,
    ) -> Result<(), ActionPolicyError> {
        Err(ActionPolicyError::Denied)
    }
}

#[test]
fn denied_notes_never_return_title_tag_or_body_search_text() {
    let host = IntegratedHost::new().unwrap();
    let session = host.notes.create_note("Restricted title").unwrap();
    let note_id = session.note().id;
    session
        .append_block(Block::new(
            host.notes.new_block_id(),
            BlockKind::Paragraph("private body text".to_owned()),
        ))
        .unwrap();
    session.set_tags(vec!["classified-tag".to_owned()]).unwrap();
    session.flush().unwrap();
    host.notes.close_note(note_id).unwrap();

    let allowed = NotesSearchAdapter::new(
        Arc::clone(&host.notes),
        Arc::new(crate::HostUserNotesPolicy),
    );
    let denied = NotesSearchAdapter::new(Arc::clone(&host.notes), Arc::new(DenyAllNotes));
    for query in ["Restricted", "classified-tag", "private body"] {
        let request = SearchQuery::new(
            query,
            host.home.allocate_search_request_id(),
            SearchContext::default(),
            host_preview_capabilities(),
            Locale::EnUs,
        );
        assert!(
            allowed
                .search(&request)
                .unwrap()
                .iter()
                .any(|hit| hit.identity == SearchIdentity::Object(note_id)),
            "allowed note did not match query {query:?}"
        );
        assert!(
            denied.search(&request).unwrap().is_empty(),
            "denied note leaked through query {query:?}"
        );
    }
}

#[test]
fn one_query_finds_a_file_and_a_note_and_opens_the_selected_one() {
    let host = IntegratedHost::new().unwrap();
    seed_note(&host, "旅行 other");
    let note_id = seed_note(&host, "旅行 plan");
    seed_file(&host, "旅行 budget.txt", b"budget");
    seed_file(&host, "旅行 tickets.txt", b"tickets");

    let mut screen = SearchScreen::new(Locale::JaJp);
    search(&host, &mut screen, "旅行");
    let frame = screen.frame();
    assert!(frame.issues.is_empty(), "{:?}", frame.issues);
    for (title, category) in [("旅行 plan", "メモ"), ("旅行 tickets.txt", "ファイル")] {
        let row = frame.rows.iter().find(|row| row.title == title).unwrap();
        assert_eq!(row.category_label, category);
        assert!(row.can_open);
    }

    select(&mut screen, "旅行 plan");
    let action = screen.open_selected().unwrap();
    match host.open(&action, &host_preview_capabilities()) {
        Ok(OpenedObject::Note(note)) => assert_eq!(note.note().id, note_id),
        _ => panic!("the selected note must open"),
    }

    screen.set_category(Some(SearchCategory::Files));
    select(&mut screen, "旅行 tickets.txt");
    let action = screen.open_selected().unwrap();
    match host.open(&action, &host_preview_capabilities()) {
        Ok(OpenedObject::File { entry, contents }) => {
            assert_eq!(entry.name.as_str(), "旅行 tickets.txt");
            assert_eq!(contents, b"tickets");
        }
        _ => panic!("the selected file must open"),
    }
}

#[test]
fn provider_results_cross_the_owner_channel_and_open_uses_current_permission() {
    use nagi_home_owner_channel::{
        FoundItem, FoundKind, HomeEnd, HomeOperation, HomeResult, OwnerEnd, SearchTarget,
    };

    let host = IntegratedHost::new().unwrap();
    seed_note(&host, "旅行 notes");
    seed_file(&host, "旅行 tickets.txt", b"tickets");

    let mut home = HomeEnd::new();
    let mut owner = OwnerEnd::new();
    let search = HomeOperation::Search {
        text: "旅行".into(),
        targets: vec![SearchTarget::Files, SearchTarget::Notes],
    };
    let mut request = Vec::new();
    home.send(&mut request, &search).unwrap();
    let HomeOperation::Search { text, targets } = owner.receive(&mut request.as_slice()).unwrap()
    else {
        panic!("expected one search request")
    };
    let mut items = Vec::new();
    let mut visible_actions = Vec::new();
    for result in host.search(text, Locale::JaJp).unwrap().results {
        let kind = match result.category {
            SearchCategory::Files => FoundKind::File,
            SearchCategory::Notes => FoundKind::Note,
            _ => continue,
        };
        let target = kind.target();
        assert!(targets.contains(&target));
        let action = result.action.unwrap();
        let TypedAction::OpenObject { object_id, .. } = action else {
            panic!("expected the provider's object action");
        };
        let object_id = format!("{:016x}", object_id.0);
        items.push(FoundItem {
            object_id: object_id.clone(),
            kind,
            title: result.title,
            title_cut: false,
            location: result.subtitle.unwrap_or_default(),
            location_cut: false,
            modified_unix_seconds: None,
            app_id: target.owner_app_id().into(),
        });
        visible_actions.push((target, object_id, action));
    }
    let mut reply = Vec::new();
    owner
        .reply(
            &mut reply,
            &HomeResult::Found {
                items,
                unavailable: Vec::new(),
            },
        )
        .unwrap();
    let Some(HomeResult::Found { items, unavailable }) =
        home.receive(&mut reply.as_slice()).unwrap()
    else {
        panic!("expected provider results")
    };
    assert!(unavailable.is_empty());
    assert_eq!(items.len(), 2);

    for (title, target) in [
        ("旅行 notes", SearchTarget::Notes),
        ("旅行 tickets.txt", SearchTarget::Files),
    ] {
        let row = items.iter().find(|row| row.title == title).unwrap();
        let open = HomeOperation::OpenSearchObject {
            target,
            object_id: row.object_id.clone(),
        };
        request.clear();
        home.send(&mut request, &open).unwrap();
        assert_eq!(owner.receive(&mut request.as_slice()).unwrap(), open);
        let (returned_target, returned_id) = owner.returned_resource_selection().unwrap();
        let (_, _, action) = visible_actions
            .iter()
            .find(|(target, id, _)| *target == returned_target && id == returned_id)
            .unwrap();
        reply.clear();
        let outcome = match target {
            SearchTarget::Notes => {
                // The permission changed after the search result was shown.
                assert_eq!(
                    host.open(action, &CapabilityContext::default()).err(),
                    Some(OpenObjectError::PermissionDenied)
                );
                HomeResult::OpenRefused
            }
            SearchTarget::Files => {
                let Ok(OpenedObject::File { contents, .. }) =
                    host.open(action, &host_preview_capabilities())
                else {
                    panic!("the selected file must open")
                };
                assert_eq!(contents, b"tickets");
                HomeResult::OpenAccepted
            }
        };
        owner.reply(&mut reply, &outcome).unwrap();
        assert_eq!(home.receive(&mut reply.as_slice()).unwrap(), Some(outcome));
    }
}

#[test]
fn a_revoked_notes_lookup_does_not_hide_the_files_result_on_the_owner_channel() {
    use nagi_home_owner_channel::{
        FoundItem, FoundKind, HomeEnd, HomeOperation, HomeResult, OwnerEnd, SearchTarget,
    };

    let host = IntegratedHost::new().unwrap();
    seed_file(&host, "旅行 tickets.txt", b"tickets");
    let note_id = seed_note(&host, "旅行 notes");
    let mut home = HomeEnd::new();
    let mut owner = OwnerEnd::new();
    let operation = HomeOperation::Search {
        text: "旅行".into(),
        targets: vec![SearchTarget::Files, SearchTarget::Notes],
    };
    let mut request = Vec::new();
    home.send(&mut request, &operation).unwrap();
    let HomeOperation::Search { text, .. } = owner.receive(&mut request.as_slice()).unwrap() else {
        panic!("expected a search request");
    };

    let notes = nagi_notes::NotesSearchProvider::new(Arc::clone(&host.note_store));
    let allowed_notes = notes
        .search_titles_for_home(&text, nagi_home_owner_channel::MAX_ITEMS_PER_TARGET, || {
            Ok(())
        })
        .unwrap();
    assert_eq!(allowed_notes.len(), 1);
    assert_eq!(allowed_notes[0].object_id, note_id);

    let mut allowed = true;
    let notes =
        notes.search_titles_for_home(&text, nagi_home_owner_channel::MAX_ITEMS_PER_TARGET, || {
            if std::mem::take(&mut allowed) {
                Ok(())
            } else {
                Err(nagi_notes::StoreError::SessionGateRejected)
            }
        });
    assert!(matches!(
        notes,
        Err(nagi_notes::StoreError::SessionGateRejected)
    ));

    let file = nagi_files::FilesSearchProvider::default()
        .search(
            &mut *host.files.lock().unwrap(),
            &Location::root(),
            &text,
            1,
        )
        .unwrap()
        .pop()
        .expect("the Files owner can still find its own match");
    let object_id = host.files_objects.resolve(file.resource_id).unwrap();
    let action = TypedAction::OpenObject {
        object_id,
        app_id: AppId::from_identifier(SearchTarget::Files.owner_app_id().as_bytes()),
    };
    let item = FoundItem {
        object_id: format!("{:016x}", object_id.0),
        kind: FoundKind::File,
        title: file.title,
        title_cut: false,
        location: file.location.to_string(),
        location_cut: false,
        modified_unix_seconds: None,
        app_id: SearchTarget::Files.owner_app_id().into(),
    };
    let expected = HomeResult::Found {
        items: vec![item.clone()],
        unavailable: vec![SearchTarget::Notes],
    };
    let mut reply = Vec::new();
    owner.reply(&mut reply, &expected).unwrap();
    let Some(found @ HomeResult::Found { .. }) = home.receive(&mut reply.as_slice()).unwrap()
    else {
        panic!("expected the file and an unavailable Notes target");
    };
    assert_eq!(found, expected);

    let operation = HomeOperation::OpenSearchObject {
        target: SearchTarget::Files,
        object_id: item.object_id.clone(),
    };
    request.clear();
    home.send(&mut request, &operation).unwrap();
    assert_eq!(owner.receive(&mut request.as_slice()).unwrap(), operation);
    assert_eq!(
        owner.returned_resource_selection(),
        Some((SearchTarget::Files, item.object_id.as_str())),
    );
    let OpenedObject::File { contents, .. } =
        host.open(&action, &host_preview_capabilities()).unwrap()
    else {
        panic!("expected the selected file");
    };
    assert_eq!(contents, b"tickets");
    reply.clear();
    owner.reply(&mut reply, &HomeResult::OpenAccepted).unwrap();
    assert_eq!(
        home.receive(&mut reply.as_slice()).unwrap(),
        Some(HomeResult::OpenAccepted),
    );
}

#[test]
fn open_follows_the_file_identity_after_a_rename() {
    let host = IntegratedHost::new().unwrap();
    seed_file(&host, "report.txt", b"original");
    let mut screen = SearchScreen::new(Locale::EnUs);
    search(&host, &mut screen, "report");
    select(&mut screen, "report.txt");
    let action = screen.open_selected().unwrap();

    {
        let mut files = host.files.lock().unwrap();
        let entry = files
            .metadata(&Location::parse("report.txt").unwrap())
            .unwrap();
        files
            .rename(
                &entry,
                &FileName::parse("renamed.txt").unwrap(),
                FilesActor::User,
            )
            .unwrap();
    }
    seed_file(&host, "report.txt", b"a different file");

    match host.open(&action, &host_preview_capabilities()) {
        Ok(OpenedObject::File { entry, contents }) => {
            assert_eq!(entry.name.as_str(), "renamed.txt");
            assert_eq!(contents, b"original");
        }
        _ => panic!("the renamed file must open"),
    }
}

#[test]
fn open_rechecks_permission_and_rejects_unknown_targets() {
    let host = IntegratedHost::new().unwrap();
    seed_note(&host, "Private plan");
    seed_file(&host, "Private file.txt", b"secret");
    let mut screen = SearchScreen::new(Locale::EnUs);
    search(&host, &mut screen, "Private");
    for (category, title) in [
        (SearchCategory::Notes, "Private plan"),
        (SearchCategory::Files, "Private file.txt"),
    ] {
        screen.set_category(Some(category));
        select(&mut screen, title);
        let action = screen.open_selected().unwrap();
        assert_eq!(
            host.open(&action, &CapabilityContext::default()).err(),
            Some(OpenObjectError::PermissionDenied)
        );
    }

    let all = host_preview_capabilities();
    let missing = |app_id| TypedAction::OpenObject {
        object_id: ObjectId(1),
        app_id,
    };
    assert_eq!(
        host.open(&missing(nagi_notes::surface::PRODUCT_NOTES_APP_ID), &all)
            .err(),
        Some(OpenObjectError::NotFound)
    );
    assert_eq!(
        host.open(&missing(crate::FILES_APP_ID), &all).err(),
        Some(OpenObjectError::NotFound)
    );
    assert_eq!(
        host.open(&missing(AppId(1)), &all).err(),
        Some(OpenObjectError::UnsupportedAction)
    );
    assert_eq!(
        host.open(&TypedAction::OpenSearch, &all).err(),
        Some(OpenObjectError::UnsupportedAction)
    );
}

/// The real Notes provider, held back for the text "slow" until released.
struct HeldNotes {
    inner: NotesSearchAdapter,
    started: Mutex<mpsc::Sender<()>>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl SearchProvider for HeldNotes {
    fn descriptor(&self) -> ProviderDescriptor {
        self.inner.descriptor()
    }

    fn search(&self, query: &SearchQuery) -> Result<Vec<SearchCandidate>, ProviderError> {
        if query.raw_query == "slow" {
            self.started.lock().unwrap().send(()).unwrap();
            let _ = self.release.lock().unwrap().recv();
        }
        self.inner.search(query)
    }
}

#[test]
fn a_slow_older_search_does_not_replace_the_newer_rows() {
    let host = IntegratedHost::new().unwrap();
    seed_note(&host, "slow note");
    seed_note(&host, "quick note");
    let (started_tx, started) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let held = HeldNotes {
        inner: NotesSearchAdapter::new(
            Arc::clone(&host.notes),
            Arc::new(crate::HostUserNotesPolicy),
        ),
        started: Mutex::new(started_tx),
        release: Mutex::new(release_rx),
    };
    let home = Arc::new(HomeController::new(
        Arc::new(first_party_registry().unwrap()),
        Arc::new(EmptyHomeSource),
        Arc::new(SearchCoordinator::new(Duration::from_secs(30), 100)),
        vec![Arc::new(held)],
        false,
    ));
    let mut screen = SearchScreen::new(Locale::EnUs);
    let mut begin = |text: &str| {
        screen.set_query(text);
        screen
            .begin(
                home.allocate_search_request_id(),
                SearchContext::default(),
                host_preview_capabilities(),
            )
            .unwrap()
    };

    let slow = begin("slow");
    let slow_id = slow.request_id;
    let worker = std::thread::spawn({
        let home = Arc::clone(&home);
        move || home.search(slow)
    });
    started.recv_timeout(Duration::from_secs(10)).unwrap();

    let quick = begin("quick");
    let quick_id = quick.request_id;
    assert!(screen.receive(quick_id, home.search(quick)));
    release.send(()).unwrap();
    let late = worker.join().unwrap();
    assert!(matches!(
        late,
        Err(SearchError::StaleRequest | SearchError::Cancelled)
    ));

    assert!(!screen.receive(slow_id, late));
    assert_eq!(screen.phase(), SearchPhase::Ready);
    let rows = screen.frame().rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "quick note");
}

/// The host side of the screen: run what a key press asks for.
fn press(host: &IntegratedHost, screen: &mut SearchScreen, key: SearchKey) -> SearchKeyAction {
    let action = screen.handle_key(key);
    if action == SearchKeyAction::Search {
        let text = screen.query().to_owned();
        search(host, screen, &text);
    }
    action
}

#[test]
fn keys_alone_find_and_open_a_note_and_a_file() {
    let host = IntegratedHost::new().unwrap();
    let note_id = seed_note(&host, "Trip plan");
    seed_file(&host, "Trip tickets.txt", b"tickets");

    let mut opened = Vec::new();
    for steps in 1..=2 {
        let mut screen = SearchScreen::new(Locale::EnUs);
        for character in "Tripx".chars() {
            press(&host, &mut screen, SearchKey::Text(character));
        }
        assert_eq!(screen.frame().status, "No matching results.");
        press(&host, &mut screen, SearchKey::Backspace);
        assert_eq!(screen.frame().rows.len(), 2, "{:?}", screen.frame());

        let before = draw(&screen.frame(), 320, 200);
        for _ in 0..steps {
            press(
                &host,
                &mut screen,
                SearchKey::Navigation(KeyCode::ArrowDown),
            );
        }
        assert_ne!(draw(&screen.frame(), 320, 200), before);
        let enter = SearchKey::Navigation(KeyCode::Enter);
        let SearchKeyAction::Open(action) = press(&host, &mut screen, enter) else {
            panic!("Enter must open the selected row");
        };
        match host.open(&action, &host_preview_capabilities()) {
            Ok(OpenedObject::Note(note)) => {
                assert_eq!(note.note().id, note_id);
                opened.push("note");
            }
            Ok(OpenedObject::File { contents, .. }) => {
                assert_eq!(contents, b"tickets");
                opened.push("file");
            }
            _ => panic!("the selected row must open"),
        }
    }
    opened.sort_unstable();
    assert_eq!(opened, ["file", "note"]);
}

#[test]
fn keys_alone_narrow_the_real_results_to_one_category() {
    let host = IntegratedHost::new().unwrap();
    let note_id = seed_note(&host, "Trip plan");
    seed_file(&host, "Trip tickets.txt", b"tickets");

    let key = |code| SearchKey::Navigation(code);
    let mut screen = SearchScreen::new(Locale::EnUs);
    screen.set_surface(320, 200);
    for character in "Trip".chars() {
        press(&host, &mut screen, SearchKey::Text(character));
    }
    assert_eq!(screen.frame().rows.len(), 2);
    press(&host, &mut screen, key(KeyCode::Tab));
    press(&host, &mut screen, key(KeyCode::ArrowRight));
    let titles = |screen: &SearchScreen| -> Vec<String> {
        let rows = screen.frame().rows;
        rows.into_iter().map(|row| row.title).collect()
    };
    assert_eq!(titles(&screen), ["Trip tickets.txt"]);
    press(&host, &mut screen, key(KeyCode::ArrowRight));
    assert_eq!(titles(&screen), ["Trip plan"]);
    assert_eq!(screen.frame().status, "Notes: 1 results");

    // The filter stays for the next text, and Enter opens a row it shows.
    press(&host, &mut screen, SearchKey::Text(' '));
    assert_eq!(titles(&screen), ["Trip plan"]);
    press(&host, &mut screen, key(KeyCode::ArrowDown));
    let SearchKeyAction::Open(action) = press(&host, &mut screen, key(KeyCode::Enter)) else {
        panic!("Enter must open the selected row");
    };
    match host.open(&action, &host_preview_capabilities()) {
        Ok(OpenedObject::Note(note)) => assert_eq!(note.note().id, note_id),
        _ => panic!("the selected note must open"),
    }
}

#[test]
fn one_query_finds_an_app_and_a_note_and_only_the_app_asks_for_a_launch() {
    let host = IntegratedHost::new().unwrap();
    let note_id = seed_note(&host, "Files to sort");
    // Typed in English, also where the app has a Japanese name.
    for (locale, app) in [(Locale::EnUs, "Files"), (Locale::JaJp, "ファイル")] {
        let mut screen = SearchScreen::new(locale);
        search(&host, &mut screen, "files");
        assert!(screen.frame().issues.is_empty());

        select(&mut screen, app);
        let launch = screen.open_selected().unwrap();
        let app_id = crate::FILES_APP_ID;
        assert_eq!(launch, TypedAction::LaunchApp { app_id });
        // This host opens objects; starting an app is not faked.
        assert_eq!(
            host.open(&launch, &host_preview_capabilities()).err(),
            Some(OpenObjectError::UnsupportedAction)
        );

        // The helper only moves down, and the note may be above the app.
        search(&host, &mut screen, "files");
        select(&mut screen, "Files to sort");
        let action = screen.open_selected().unwrap();
        match host.open(&action, &host_preview_capabilities()) {
            Ok(OpenedObject::Note(note)) => assert_eq!(note.note().id, note_id),
            _ => panic!("the selected note must open"),
        }
    }
}
