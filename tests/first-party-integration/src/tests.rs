use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use nagi_cli::diagnostics::{DiagnosticEvent, DiagnosticSink, JsonLinesSink, Severity};
use nagi_files::{
    Actor as FilesActor, CapabilitySet, FileName, FilesService, InMemoryProvider, Location,
    ResourceId,
};
use nagi_history::activity::{
    open_event_target, ActionKind, ActivityAccessPolicy, ActivityDraft, ActivityEvent,
    ActivityQuery, ActivityReadStore, ActivityTargetOpenPolicy, ActivityTargetOpener, Actor,
    ActorId, ActorKind, CheckpointId, EventId, EventResult, FailureCode, RevisionId,
    TargetOpenError, TargetOpenRequest, Timestamp,
};
use nagi_history::wayback::{
    CheckpointAccessPolicy, CheckpointDraft, CheckpointObject, CheckpointOrigin, CheckpointReason,
    CheckpointScope, SnapshotBackendRef,
};
use nagi_history::{ActivityContext, AppSessionId, NodeId, SurfaceId};
use nagi_home_search::actions::ActionAvailability;
use nagi_home_search::search::{
    SearchContext, SearchIdentity, SearchProvider, SearchQuery, SearchRequestId, SearchResponse,
    SearchResult,
};
use nagi_home_search::{Locale, TypedAction};
use nagi_model::ObjectId;
use nagi_notes::{
    ActionError, ActionPolicyError, ActionPrincipal, ActivityEvent as NotesActivityEvent,
    ActivityKind as NotesActivityKind, ActivityOrigin, ActivitySink as NotesActivitySink, AppError,
    Block, BlockKind, InMemoryNoteStore, NoteDocument, NoteStore, NoteSummary, NotesAction,
    NotesActionExecutor, NotesActionKind, NotesActionPolicy, NotesApp, NotesSearchProvider,
    StoreError, Timestamp as NotesTimestamp,
};

use crate::{
    host_preview_capabilities, insert_preview_file, FilesObjectResolver, FilesSearchAdapter,
    HostUserNotesPolicy, IntegratedHost, NotesActivityBridge, NotesSearchAdapter,
    PreviewActivityPolicy, PreviewCheckpointPolicy, PreviewObjectIdAllocator,
};

fn create_note(host: &IntegratedHost, title: &str, text: &str) -> nagi_notes::NoteDocument {
    let session = host.notes.create_note(title).expect("create note");
    session
        .append_block(Block::new(
            host.notes.new_block_id(),
            BlockKind::Paragraph(text.to_owned()),
        ))
        .expect("append searchable paragraph");
    session.flush().expect("persist note revision")
}

fn has_provider_identity(
    response: &SearchResponse,
    provider: &str,
    identity: &SearchIdentity,
) -> bool {
    response
        .results
        .iter()
        .any(|result| result.provider_id.as_str() == provider && &result.identity == identity)
}

struct PausingCommitStore {
    inner: Arc<InMemoryNoteStore>,
    pause: Mutex<CommitPause>,
    entered: Condvar,
    released: Condvar,
}

struct CommitPause {
    target: Option<ObjectId>,
    entered: bool,
    release: bool,
}

impl PausingCommitStore {
    fn new(inner: Arc<InMemoryNoteStore>) -> Self {
        Self {
            inner,
            pause: Mutex::new(CommitPause {
                target: None,
                entered: false,
                release: false,
            }),
            entered: Condvar::new(),
            released: Condvar::new(),
        }
    }

    fn pause_commit(&self, id: ObjectId) {
        self.pause.lock().unwrap().target = Some(id);
    }

    fn wait_until_entered(&self) {
        let mut pause = self.pause.lock().unwrap();
        while !pause.entered {
            pause = self.entered.wait(pause).unwrap();
        }
    }

    fn release(&self) {
        self.pause.lock().unwrap().release = true;
        self.released.notify_all();
    }
}

impl NoteStore for PausingCommitStore {
    fn list(&self, include_deleted: bool) -> Result<Vec<NoteSummary>, StoreError> {
        self.inner.list(include_deleted)
    }

    fn load(&self, id: ObjectId) -> Result<Option<NoteDocument>, StoreError> {
        self.inner.load(id)
    }

    fn load_revision(
        &self,
        id: ObjectId,
        revision: u64,
    ) -> Result<Option<NoteDocument>, StoreError> {
        self.inner.load_revision(id, revision)
    }

    fn commit(
        &self,
        note: &NoteDocument,
        expected_revision: u64,
    ) -> Result<NoteDocument, StoreError> {
        let mut pause = self.pause.lock().unwrap();
        if pause.target == Some(note.id) {
            pause.entered = true;
            self.entered.notify_all();
            while !pause.release {
                pause = self.released.wait(pause).unwrap();
            }
        }
        drop(pause);
        self.inner.commit(note, expected_revision)
    }
}

struct BusyOnAuthorizePolicy {
    app: Arc<NotesApp>,
    store: Arc<PausingCommitStore>,
    target: ObjectId,
    triggered: AtomicBool,
    deleting: Mutex<Option<thread::JoinHandle<Result<NoteDocument, AppError>>>>,
}

impl BusyOnAuthorizePolicy {
    fn finish(&self) {
        self.store.release();
        if let Some(deleting) = self.deleting.lock().unwrap().take() {
            deleting.join().unwrap().unwrap();
        }
    }
}

impl NotesActionPolicy for BusyOnAuthorizePolicy {
    fn authorize(
        &self,
        principal: ActionPrincipal,
        action: NotesActionKind,
        object_id: Option<ObjectId>,
    ) -> Result<(), ActionPolicyError> {
        if principal != ActionPrincipal::User {
            return Err(ActionPolicyError::Denied);
        }
        if action == NotesActionKind::Get
            && object_id == Some(self.target)
            && !self.triggered.swap(true, Ordering::SeqCst)
        {
            let app = Arc::clone(&self.app);
            let target = self.target;
            *self.deleting.lock().unwrap() = Some(thread::spawn(move || app.delete_note(target)));
            self.store.wait_until_entered();
        }
        Ok(())
    }
}

struct DeleteOnAuthorizePolicy {
    app: Arc<NotesApp>,
    target: ObjectId,
    triggered: AtomicBool,
}

impl NotesActionPolicy for DeleteOnAuthorizePolicy {
    fn authorize(
        &self,
        principal: ActionPrincipal,
        action: NotesActionKind,
        object_id: Option<ObjectId>,
    ) -> Result<(), ActionPolicyError> {
        if principal != ActionPrincipal::User {
            return Err(ActionPolicyError::Denied);
        }
        if action == NotesActionKind::Get
            && object_id == Some(self.target)
            && !self.triggered.swap(true, Ordering::SeqCst)
        {
            self.app
                .delete_note(self.target)
                .expect("delete note after search authorization");
        }
        Ok(())
    }
}

#[test]
fn notes_search_uses_the_query_canonical_form_before_provider_filtering() {
    let host = IntegratedHost::new().unwrap();
    let note = create_note(&host, "Quarterly plan", "canonical query fixture");

    let response = host
        .search("ＱＵＡＲＴＥＲＬＹ　ＰＬＡＮ", Locale::EnUs)
        .unwrap();

    assert!(has_provider_identity(
        &response,
        "notes",
        &SearchIdentity::Object(note.id)
    ));
}

#[test]
fn notes_search_retains_a_late_body_match_after_shared_ranking() {
    let host = IntegratedHost::new().unwrap();
    let text = format!("{}needle", "前".repeat(200));
    let note = create_note(&host, "long note", &text);

    let response = host.search("needle", Locale::EnUs).unwrap();

    assert!(has_provider_identity(
        &response,
        "notes",
        &SearchIdentity::Object(note.id)
    ));
}

#[test]
fn notes_search_retains_separated_terms_after_shared_ranking() {
    let host = IntegratedHost::new().unwrap();
    let text = format!("{}alpha{}beta", "前".repeat(200), "間".repeat(200));
    let note = create_note(&host, "long note", &text);

    let response = host.search("alpha beta", Locale::EnUs).unwrap();

    assert!(has_provider_identity(
        &response,
        "notes",
        &SearchIdentity::Object(note.id)
    ));
}

#[test]
fn notes_search_finds_terms_matching_different_fields_and_blocks() {
    let host = IntegratedHost::new().unwrap();
    let session = host.notes.create_note("会議メモ").unwrap();
    for text in ["予算 ガイド", "来週まで"] {
        session
            .append_block(Block::new(
                host.notes.new_block_id(),
                BlockKind::Paragraph(text.to_owned()),
            ))
            .unwrap();
    }
    let note = session.flush().unwrap();

    for query in ["会議 予算", "予算 来週"] {
        let response = host.search(query, Locale::EnUs).unwrap();
        assert!(
            has_provider_identity(&response, "notes", &SearchIdentity::Object(note.id)),
            "{query}"
        );
    }
}

#[test]
fn notes_search_retains_a_punctuation_term_matching_another_field() {
    let host = IntegratedHost::new().unwrap();
    let note = create_note(&host, "#", "alpha");

    let response = host.search("# alpha", Locale::EnUs).unwrap();

    assert!(has_provider_identity(
        &response,
        "notes",
        &SearchIdentity::Object(note.id)
    ));
}

#[test]
fn notes_search_skips_a_note_deleted_after_authorization() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = Arc::new(NotesApp::new(store));
    let session = app.create_note("deleted note").unwrap();
    session
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Paragraph("needle".to_owned()),
        ))
        .unwrap();
    let note = session.flush().unwrap();
    let policy = Arc::new(DeleteOnAuthorizePolicy {
        app: Arc::clone(&app),
        target: note.id,
        triggered: AtomicBool::new(false),
    });
    let adapter = NotesSearchAdapter::new(app, policy);
    let query = SearchQuery::new(
        "needle",
        SearchRequestId(8),
        SearchContext::default(),
        host_preview_capabilities(),
        Locale::EnUs,
    );

    let results = adapter.search(&query).unwrap();

    assert!(
        results.is_empty(),
        "a note deleted before re-read must not be returned"
    );
}

#[test]
fn notes_search_uses_the_matching_block_text_for_ranking() {
    let host = IntegratedHost::new().unwrap();
    let session = host.notes.create_note("ranking").unwrap();
    for text in ["alpha x beta", "alpha beta"] {
        session
            .append_block(Block::new(
                host.notes.new_block_id(),
                BlockKind::Paragraph(text.to_owned()),
            ))
            .unwrap();
    }
    let note = session.flush().unwrap();
    let adapter = NotesSearchAdapter::new(Arc::clone(&host.notes), Arc::new(HostUserNotesPolicy));
    let query = SearchQuery::new(
        "alpha beta",
        SearchRequestId(9),
        SearchContext::default(),
        host_preview_capabilities(),
        Locale::EnUs,
    );

    let candidates = adapter.search(&query).unwrap();
    let exact = candidates
        .iter()
        .find(|candidate| candidate.preview.as_deref() == Some("alpha beta"))
        .expect("the exact phrase block must be one of the provider candidates");
    assert_eq!(exact.text.content.as_deref(), Some("alpha beta"));

    let response = host.search("alpha beta", Locale::EnUs).unwrap();
    let result = response
        .results
        .iter()
        .find(|result| {
            result.provider_id.as_str() == "notes"
                && result.identity == SearchIdentity::Object(note.id)
        })
        .expect("the matching note must remain visible after shared ranking");
    assert_eq!(result.preview.as_deref(), Some("alpha beta"));
}

#[test]
fn notes_search_ranks_against_the_body_when_its_snippet_cannot_fit_every_term() {
    let host = IntegratedHost::new().unwrap();
    let first = "a".repeat(90);
    let second = "b".repeat(90);
    let text = format!("{}{first}{}{second}", "前".repeat(200), "間".repeat(200));
    let note = create_note(&host, "long note", &text);

    let response = host
        .search(format!("{first} {second}"), Locale::EnUs)
        .unwrap();

    let result = response
        .results
        .iter()
        .find(|result| {
            result.provider_id.as_str() == "notes"
                && result.identity == SearchIdentity::Object(note.id)
        })
        .expect("a body match whose display snippet cannot fit every term must remain visible");
    let preview = result.preview.as_deref().expect("Notes result preview");
    assert!(preview.chars().count() <= 160);
}

#[test]
fn notes_search_keeps_other_notes_when_one_note_is_busy_during_content_read() {
    let inner = Arc::new(InMemoryNoteStore::new());
    let store = Arc::new(PausingCommitStore::new(Arc::clone(&inner)));
    let app = Arc::new(NotesApp::new(store.clone()));
    let create = |title: &str| {
        let session = app.create_note(title).unwrap();
        session
            .append_block(Block::new(
                app.new_block_id(),
                BlockKind::Paragraph("needle".to_owned()),
            ))
            .unwrap();
        session.flush().unwrap()
    };
    let busy = create("busy note");
    let available = create("available note");

    store.pause_commit(busy.id);
    let policy = Arc::new(BusyOnAuthorizePolicy {
        app: Arc::clone(&app),
        store: Arc::clone(&store),
        target: busy.id,
        triggered: AtomicBool::new(false),
        deleting: Mutex::new(None),
    });
    let adapter = NotesSearchAdapter::new(Arc::clone(&app), policy.clone());
    let query = SearchQuery::new(
        "needle",
        SearchRequestId(7),
        SearchContext::default(),
        host_preview_capabilities(),
        Locale::EnUs,
    );
    let results = adapter.search(&query);
    policy.finish();

    let results = results.expect("one busy note must not fail the whole Notes provider");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].identity, SearchIdentity::Object(available.id));
}

#[test]
fn files_search_uses_the_query_canonical_form_before_provider_filtering() {
    let host = IntegratedHost::new().unwrap();
    let resource_id = {
        let mut files = host.files.lock().unwrap();
        insert_preview_file(
            files.provider_mut(),
            "Quarterly report.txt",
            b"canonical query fixture",
        )
        .unwrap()
    };
    let object_id = host.files_objects.resolve(resource_id).unwrap();

    let response = host
        .search("ＱＵＡＲＴＥＲＬＹ　ＲＥＰＯＲＴ", Locale::EnUs)
        .unwrap();

    assert!(has_provider_identity(
        &response,
        "files",
        &SearchIdentity::Object(object_id)
    ));
}

#[test]
fn files_exact_title_precedes_prefixes_and_opens_the_matched_object() {
    let host = IntegratedHost::new().unwrap();
    let resource = {
        let mut files = host.files.lock().unwrap();
        let provider = files.provider_mut();
        insert_preview_file(provider, "受領票.txt の写し", b"prefix candidate").unwrap();
        insert_preview_file(provider, "過去の受領票.txt", b"suffix candidate").unwrap();
        insert_preview_file(provider, "受領票.txt", b"exact candidate").unwrap()
    };
    let object = host.files_objects.resolve(resource).unwrap();
    let response = host.search("受領票.txt", Locale::JaJp).unwrap();
    let files: Vec<_> = response
        .results
        .iter()
        .filter(|result| result.provider_id.as_str() == "files")
        .collect();
    assert_eq!(files.len(), 3);
    assert_eq!(files[0].identity, SearchIdentity::Object(object));
    assert_eq!(files[0].title, "受領票.txt");
    assert!(!files[0].is_fixture);
    let action = files[0].action.as_ref().expect("typed Files action");
    let crate::OpenedObject::File { entry, contents } =
        host.open(action, &host_preview_capabilities()).unwrap()
    else {
        panic!("exact search result must open a file");
    };
    assert_eq!(entry.id, resource);
    assert_eq!(contents, b"exact candidate");
}

#[test]
fn files_search_returns_every_candidate_before_the_shared_result_limit() {
    let host = IntegratedHost::new().unwrap();
    let mut expected = Vec::new();
    {
        let mut files = host.files.lock().unwrap();
        for index in 0..65 {
            let resource_id = insert_preview_file(
                files.provider_mut(),
                &format!("batch-{index:02}.txt"),
                b"bounded shared result fixture",
            )
            .unwrap();
            expected.push(host.files_objects.resolve(resource_id).unwrap().0);
        }
    }
    expected.sort_unstable();

    let response = host.search("batch-", Locale::EnUs).unwrap();
    let mut found = response
        .results
        .iter()
        .filter(|result| result.provider_id.as_str() == "files")
        .filter_map(|result| match &result.identity {
            SearchIdentity::Object(object_id) => Some(object_id.0),
            _ => None,
        })
        .collect::<Vec<_>>();
    found.sort_unstable();

    assert_eq!(found, expected);
}

#[test]
fn files_search_ranks_all_candidates_before_the_shared_result_limit() {
    let host = IntegratedHost::new().unwrap();
    let prefix_id = {
        let mut files = host.files.lock().unwrap();
        for index in 0..100 {
            insert_preview_file(
                files.provider_mut(),
                &format!("b-{index:03}-report.txt"),
                b"bounded shared ranking fixture",
            )
            .unwrap();
        }
        let resource_id = insert_preview_file(
            files.provider_mut(),
            "report-prefix.txt",
            b"bounded shared ranking fixture",
        )
        .unwrap();
        host.files_objects.resolve(resource_id).unwrap()
    };

    let response = host.search("report", Locale::EnUs).unwrap();

    assert_eq!(response.results.len(), 100);
    assert!(has_provider_identity(
        &response,
        "files",
        &SearchIdentity::Object(prefix_id)
    ));
}

#[test]
fn notes_update_and_delete_replace_search_candidates() {
    let host = IntegratedHost::new().unwrap();
    let note = create_note(&host, "Editable note", "oldneedle content");
    let identity = SearchIdentity::Object(note.id);
    assert!(has_provider_identity(
        &host.search("oldneedle", Locale::EnUs).unwrap(),
        "notes",
        &identity
    ));

    let block_id = note.blocks[0].id;
    let session = host.notes.open_note(note.id).unwrap();
    session
        .update_block(
            block_id,
            BlockKind::Paragraph("new-needle content".to_owned()),
        )
        .unwrap();
    session.flush().unwrap();

    assert!(!has_provider_identity(
        &host.search("oldneedle", Locale::EnUs).unwrap(),
        "notes",
        &identity
    ));
    assert!(has_provider_identity(
        &host.search("new-needle", Locale::EnUs).unwrap(),
        "notes",
        &identity
    ));

    host.notes.delete_note(note.id).unwrap();
    assert!(!has_provider_identity(
        &host.search("new-needle", Locale::EnUs).unwrap(),
        "notes",
        &identity
    ));
}

#[test]
fn files_rename_trash_and_restore_replace_search_candidates() {
    let host = IntegratedHost::new().unwrap();
    let original = Location::parse("Editable report.txt").unwrap();
    let resource_id = {
        let mut files = host.files.lock().unwrap();
        insert_preview_file(files.provider_mut(), original.as_str(), b"file content").unwrap()
    };
    let object_id = host.files_objects.resolve(resource_id).unwrap();
    let identity = SearchIdentity::Object(object_id);

    let renamed = {
        let mut files = host.files.lock().unwrap();
        let entry = files.metadata(&original).unwrap();
        files
            .rename(
                &entry,
                &FileName::parse("Renamed report.txt").unwrap(),
                FilesActor::User,
            )
            .unwrap()
            .0
    };
    assert!(!has_provider_identity(
        &host.search("Editable", Locale::EnUs).unwrap(),
        "files",
        &identity
    ));
    assert!(has_provider_identity(
        &host.search("Renamed", Locale::EnUs).unwrap(),
        "files",
        &identity
    ));

    let trashed = {
        let mut files = host.files.lock().unwrap();
        files.trash(&renamed, FilesActor::User).unwrap().0
    };
    assert!(!has_provider_identity(
        &host.search("Renamed", Locale::EnUs).unwrap(),
        "files",
        &identity
    ));

    {
        let mut files = host.files.lock().unwrap();
        files.restore(trashed.id, FilesActor::User).unwrap();
    }
    assert!(has_provider_identity(
        &host.search("Renamed", Locale::EnUs).unwrap(),
        "files",
        &identity
    ));
}

#[test]
fn notes_feed_search_activity_and_wayback_with_canonical_ids() {
    let host = IntegratedHost::new().unwrap();
    let note = create_note(&host, "統合ノート Integration", "横断検索 searchable body");
    host.notes.close_note(note.id).unwrap();

    let japanese = host.search("横断検索", Locale::JaJp).unwrap();
    let note_result = japanese
        .results
        .iter()
        .find(|result| result.provider_id.as_str() == "notes")
        .expect("real Notes provider result");
    assert!(!note_result.is_fixture);
    assert_eq!(
        note_result.identity,
        nagi_home_search::SearchIdentity::Object(note.id)
    );
    assert!(matches!(
        note_result.action,
        Some(TypedAction::OpenObject { object_id, app_id })
            if object_id == note.id && app_id == nagi_notes::surface::PRODUCT_NOTES_APP_ID
    ));
    assert_eq!(
        note_result.action_availability,
        Some(ActionAvailability::HostPreviewOnly)
    );
    let body_search = host.search("searchable body", Locale::EnUs).unwrap();
    assert!(body_search
        .results
        .iter()
        .any(|result| result.provider_id.as_str() == "notes"));
    assert!(body_search
        .results
        .iter()
        .all(|result| { result.provider_id.as_str() == "notes" }));

    let reference = host
        .history
        .note_snapshot_ref(note.id, note.revision)
        .unwrap()
        .expect("saved Notes revision has a Wayback backend reference");
    let snapshot = host
        .history
        .load_note_snapshot(reference)
        .unwrap()
        .expect("backend reference resolves to persisted note revision");
    assert_eq!(snapshot.id, note.id);
    assert_eq!(snapshot.revision, note.revision);

    let event_search = host.search("項目を作成", Locale::JaJp).unwrap();
    assert!(event_search.results.iter().any(|result| {
        result.provider_id.as_str() == "activity"
            && matches!(result.action, Some(TypedAction::OpenActivityEvent { .. }))
    }));
    let checkpoint_search = host.search("checkpoint", Locale::EnUs).unwrap();
    assert!(checkpoint_search.results.iter().any(|result| {
        result.provider_id.as_str() == "wayback"
            && matches!(result.action, Some(TypedAction::OpenCheckpoint { .. }))
    }));

    let (_, checkpoints, revisions) = host.history.counts().unwrap();
    assert_eq!(checkpoints, 1);
    assert_eq!(revisions, 1);
    assert_eq!(host.notes.activity_failures(), 0);
}

#[test]
fn activity_target_opens_the_real_notes_resource_after_policy_checks() {
    struct SnapshotLedger(ActivityEvent);

    impl ActivityReadStore for SnapshotLedger {
        type QueryIter<'a>
            = std::option::IntoIter<&'a ActivityEvent>
        where
            Self: 'a;

        fn get_visible(
            &self,
            id: EventId,
            viewer: Actor,
            policy: &dyn ActivityAccessPolicy,
        ) -> Option<&ActivityEvent> {
            (self.0.id() == id && policy.can_read(viewer, &self.0)).then_some(&self.0)
        }

        fn query_visible<'a>(
            &'a self,
            _filter: ActivityQuery,
            viewer: Actor,
            policy: &'a dyn ActivityAccessPolicy,
        ) -> Self::QueryIter<'a> {
            policy
                .can_read(viewer, &self.0)
                .then_some(&self.0)
                .into_iter()
        }
    }

    struct AllowOnlyNote(ObjectId);

    impl ActivityTargetOpenPolicy for AllowOnlyNote {
        fn authorize_open(
            &self,
            viewer: Actor,
            event: &ActivityEvent,
            target: ObjectId,
        ) -> Result<(), FailureCode> {
            if viewer == crate::PREVIEW_USER
                && target == self.0
                && event.targets().any(|event_target| event_target == target)
            {
                Ok(())
            } else {
                Err(FailureCode::PermissionDenied)
            }
        }
    }

    struct DenyAllTargets;

    impl ActivityTargetOpenPolicy for DenyAllTargets {
        fn authorize_open(
            &self,
            _viewer: Actor,
            _event: &ActivityEvent,
            _target: ObjectId,
        ) -> Result<(), FailureCode> {
            Err(FailureCode::PermissionDenied)
        }
    }

    struct RealNotesOpener<'a> {
        notes: &'a NotesApp,
        opened: Option<(TargetOpenRequest, nagi_notes::NoteDocument)>,
    }

    impl ActivityTargetOpener for RealNotesOpener<'_> {
        fn open(&mut self, request: TargetOpenRequest) -> Result<(), FailureCode> {
            let session = self
                .notes
                .open_note_by(ActivityOrigin::User, request.target())
                .map_err(|error| match error {
                    AppError::NotFound(_) | AppError::Deleted(_) => FailureCode::MissingObject,
                    _ => FailureCode::BackendFailure,
                })?;
            self.opened = Some((request, session.note()));
            Ok(())
        }
    }

    let host = IntegratedHost::new().unwrap();
    let note = create_note(&host, "Activity target note", "opened from Activity");
    host.notes.close_note(note.id).unwrap();
    let event = host
        .history
        .state
        .lock()
        .unwrap()
        .activity
        .query_visible(
            ActivityQuery::default().target(note.id),
            crate::PREVIEW_USER,
            &PreviewActivityPolicy,
        )
        .find(|event| event.action() == ActionKind::ObjectCreated)
        .cloned()
        .expect("created note Activity event was not recorded");

    let ledger = SnapshotLedger(event.clone());
    let mut opener = RealNotesOpener {
        notes: &host.notes,
        opened: None,
    };
    open_event_target(
        &ledger,
        event.id(),
        0,
        crate::PREVIEW_USER,
        &PreviewActivityPolicy,
        &AllowOnlyNote(note.id),
        &mut opener,
    )
    .unwrap();
    let (request, opened_note) = opener.opened.expect("real Notes opener was invoked");
    assert_eq!(request.event_id(), event.id());
    assert_eq!(request.actor(), crate::PREVIEW_USER);
    assert_eq!(request.context(), event.context());
    assert_eq!(request.target(), note.id);
    assert_eq!(request.correlation_id(), event.correlation_id());
    assert_eq!(opened_note.id, note.id);
    assert_eq!(opened_note.revision, note.revision);

    let mut denied = RealNotesOpener {
        notes: &host.notes,
        opened: None,
    };
    assert_eq!(
        open_event_target(
            &ledger,
            event.id(),
            0,
            crate::PREVIEW_USER,
            &PreviewActivityPolicy,
            &DenyAllTargets,
            &mut denied,
        ),
        Err(TargetOpenError::Denied(FailureCode::PermissionDenied))
    );
    assert!(denied.opened.is_none());

    let other_user = Actor::new(ActorId(2), ActorKind::User);
    assert_ne!(other_user, crate::PREVIEW_USER);
    let absent = EventId::new(event.id().get() + 1).unwrap();
    for event_id in [event.id(), absent] {
        assert_eq!(
            open_event_target(
                &ledger,
                event_id,
                0,
                other_user,
                &PreviewActivityPolicy,
                &AllowOnlyNote(note.id),
                &mut denied,
            ),
            Err(TargetOpenError::EventUnavailable)
        );
        assert!(denied.opened.is_none());
    }

    host.notes.delete_note(note.id).unwrap();
    let mut deleted = RealNotesOpener {
        notes: &host.notes,
        opened: None,
    };
    assert_eq!(
        open_event_target(
            &ledger,
            event.id(),
            0,
            crate::PREVIEW_USER,
            &PreviewActivityPolicy,
            &AllowOnlyNote(note.id),
            &mut deleted,
        ),
        Err(TargetOpenError::Denied(FailureCode::MissingObject))
    );
    assert!(deleted.opened.is_none());
}

#[test]
fn home_activity_action_resolves_only_the_current_visible_note() {
    let host = IntegratedHost::new().unwrap();
    let original = create_note(&host, "Activity note", "original body");
    host.notes.close_note(original.id).unwrap();
    let event_id = {
        let history = host.history.state.lock().unwrap();
        history.activity
            .query_visible(
                ActivityQuery::default().target(original.id),
                crate::PREVIEW_USER,
                &PreviewActivityPolicy,
            )
            .find(|event| event.action() == ActionKind::ObjectCreated)
            .unwrap()
            .id()
    };
    let action = TypedAction::OpenActivityEvent { event_id };
    let mut latest = original.clone();
    latest.title = "New title".to_owned();
    let latest = host.note_store.commit(&latest, original.revision).unwrap();
    let capabilities = host_preview_capabilities();
    let Ok(crate::OpenedObject::ActivityNote(opened)) = host.open(&action, &capabilities) else {
        panic!("the Home Activity action did not open Notes");
    };
    assert_eq!(opened, latest);
    assert!(matches!(
        host.open(&action, &nagi_home_search::CapabilityContext::from_visible_grants([])),
        Err(crate::OpenObjectError::PermissionDenied)
    ));
    assert_eq!(
        host.open_activity_note(&action, Actor::new(ActorId(2), ActorKind::User), &capabilities),
        Err(crate::OpenObjectError::NotFound)
    );
    host.notes.delete_note(original.id).unwrap();
    assert!(matches!(
        host.open(&action, &capabilities),
        Err(crate::OpenObjectError::NotFound)
    ));
}

#[test]
fn notes_restore_keeps_its_activity_and_exact_saved_revision() {
    struct RestoreDirectory(std::path::PathBuf);
    impl Drop for RestoreDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let path = std::env::temp_dir().join(format!("nagi-c3-notes-restore-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    let directory = RestoreDirectory(path);
    let open_store = || -> Arc<dyn NoteStore> {
        Arc::new(nagi_notes::HostPreviewStore::open(&directory.0).unwrap())
    };
    let store = open_store();
    let history = crate::HostHistory::new(store.clone());
    let app = NotesApp::with_providers(
        store.clone(),
        Arc::new(PreviewObjectIdAllocator::new()),
        Arc::new(nagi_notes::SystemClock),
        Arc::new(NotesActivityBridge(history.clone())),
        Duration::from_secs(30),
    );
    let session = app.create_note("Restore test").unwrap();
    session
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Paragraph("synthetic revision one".to_owned()),
        ))
        .unwrap();
    let before = session.flush().unwrap();
    session
        .update_block(
            before.blocks[0].id,
            BlockKind::Paragraph("synthetic revision two".to_owned()),
        )
        .unwrap();
    let second = session.flush().unwrap();
    app.close_note(before.id).unwrap();
    drop(session);

    let next_revision = second.revision + 1;
    assert_eq!(
        app.restore_revision(before.id, next_revision),
        Err(AppError::Store(StoreError::InvalidDocument(
            "requested revision is unavailable",
        )))
    );
    assert_eq!(store.load(before.id).unwrap(), Some(second.clone()));
    assert_eq!(store.load_revision(before.id, next_revision).unwrap(), None);
    assert_eq!(
        history.note_snapshot_ref(before.id, next_revision).unwrap(),
        None
    );
    {
        let state = history.state.lock().unwrap();
        let restore_event = state
            .activity
            .query_visible(
                ActivityQuery::default().target(before.id),
                crate::PREVIEW_USER,
                &PreviewActivityPolicy,
            )
            .any(|event| event.action() == ActionKind::ObjectRestored);
        assert!(!restore_event);
    }

    let restored = app.restore_revision(before.id, before.revision).unwrap();
    assert_eq!(restored.revision, next_revision);
    assert_eq!(restored.blocks, before.blocks);
    assert_eq!(
        store.load_revision(before.id, 2).unwrap(),
        Some(second.clone())
    );
    let reference = history
        .note_snapshot_ref(restored.id, restored.revision)
        .unwrap()
        .expect("restore is backed by the newly saved revision");
    assert_eq!(
        history.load_note_snapshot(reference).unwrap(),
        Some(restored.clone())
    );

    assert_eq!(app.activity_failures(), 0);
    drop(app);
    drop(store);
    let reopened = open_store();
    assert_eq!(reopened.load(before.id).unwrap(), Some(restored.clone()));
    assert_eq!(
        reopened.load_revision(before.id, 1).unwrap(),
        Some(before.clone())
    );
    assert_eq!(reopened.load_revision(before.id, 2).unwrap(), Some(second));

    let reopened_app = Arc::new(NotesApp::new(reopened));
    let allowed = NotesSearchAdapter::new(reopened_app.clone(), Arc::new(HostUserNotesPolicy));
    let denied = NotesSearchAdapter::new(reopened_app, Arc::new(DenyNotes));
    let find = |search: &NotesSearchAdapter, text| {
        search
            .search(&SearchQuery::new(
                text,
                SearchRequestId(1),
                SearchContext::default(),
                host_preview_capabilities(),
                Locale::EnUs,
            ))
            .unwrap()
    };
    assert!(find(&allowed, "synthetic revision two").is_empty());
    let matches = find(&allowed, "synthetic revision one");
    assert_eq!(matches.len(), 1);
    assert_eq!(
        matches[0].identity,
        nagi_home_search::SearchIdentity::Object(restored.id)
    );

    assert!(find(&denied, "synthetic revision one").is_empty());

    let state = history.state.lock().unwrap();
    let events: Vec<_> = state
        .activity
        .query_visible(
            ActivityQuery::default().target(before.id),
            crate::PREVIEW_USER,
            &PreviewActivityPolicy,
        )
        .filter(|event| event.action() == ActionKind::ObjectRestored)
        .collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].result(), EventResult::Succeeded);
    assert_eq!(events[0].targets().collect::<Vec<_>>(), [before.id]);
    assert_eq!(events[0].metadata().count(), 0);
    // Restore has a durable revision but this provider supplies no inverse.
    assert_eq!(
        nagi_history::transaction::plan_undo(events[0], nagi_history::transaction::UndoPlanId(1)),
        Err(nagi_history::transaction::UndoError::NotReversible)
    );

    let other_user = Actor::new(ActorId(2), ActorKind::User);
    assert_ne!(other_user, crate::PREVIEW_USER);
    assert_eq!(
        state
            .activity
            .query_visible(
                ActivityQuery::default().target(before.id),
                other_user,
                &PreviewActivityPolicy,
            )
            .count(),
        0
    );
}

#[test]
fn notes_restore_activity_is_searchable_only_in_its_time_window() {
    struct TestClock(std::sync::atomic::AtomicU64);

    impl nagi_notes::Clock for TestClock {
        fn now(&self) -> NotesTimestamp {
            NotesTimestamp(self.0.load(Ordering::SeqCst))
        }
    }

    let clock = Arc::new(TestClock(std::sync::atomic::AtomicU64::new(1_000)));
    let store = Arc::new(InMemoryNoteStore::new());
    let history = crate::HostHistory::new(store.clone());
    let app = NotesApp::with_providers(
        store,
        Arc::new(PreviewObjectIdAllocator::new()),
        clock.clone(),
        Arc::new(NotesActivityBridge(history.clone())),
        Duration::from_secs(30),
    );
    let session = app.create_note("Earlier title").unwrap();
    let first = session.flush().unwrap();
    clock.0.store(2_000, Ordering::SeqCst);
    session.set_title("Later title").unwrap();
    let second = app.close_note(first.id).unwrap();
    assert_eq!(second.revision, 2);

    clock.0.store(3_000, Ordering::SeqCst);
    let restored = app.restore_revision(first.id, first.revision).unwrap();
    assert_eq!(restored.revision, 3);
    assert_eq!(restored.title, first.title);

    use nagi_history::activity::{ActivityTimeRange, TemporalActivitySearch};
    let window = |start, end| {
        ActivityTimeRange::new(
            Timestamp::new(start, 0).unwrap(),
            Timestamp::new(end, 0).unwrap(),
        )
        .unwrap()
    };
    let state = history.state.lock().unwrap();
    let restore_query = ActivityQuery::default()
        .target(restored.id)
        .action(ActionKind::ObjectRestored);
    assert_eq!(
        state
            .activity
            .search(
                restore_query.time_range(window(2, 3)),
                crate::PREVIEW_USER,
                &PreviewActivityPolicy,
            )
            .count(),
        0
    );
    let records = state
        .activity
        .search(
            restore_query.time_range(window(3, 4)),
            crate::PREVIEW_USER,
            &PreviewActivityPolicy,
        )
        .collect::<Vec<_>>();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].occurred_at(), Timestamp::new(3, 0).unwrap());
    assert_eq!(records[0].result(), EventResult::Succeeded);

    let other_user = Actor::new(ActorId(2), ActorKind::User);
    assert_ne!(other_user, crate::PREVIEW_USER);
    assert_eq!(
        state
            .activity
            .search(
                restore_query.time_range(window(3, 4)),
                other_user,
                &PreviewActivityPolicy,
            )
            .count(),
        0
    );

    use nagi_history::wayback::CheckpointQuery;
    let checkpoint_query = CheckpointQuery::default()
        .object(restored.id)
        .time_range(window(3, 4));
    let checkpoints = state
        .checkpoints
        .query_visible(
            checkpoint_query,
            crate::PREVIEW_USER,
            &PreviewCheckpointPolicy,
        )
        .collect::<Vec<_>>();
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(checkpoints[0].created_at(), records[0].occurred_at());
    assert_eq!(
        state
            .checkpoints
            .query_visible(checkpoint_query, other_user, &PreviewCheckpointPolicy)
            .count(),
        0
    );
    let reference = checkpoints[0].backend_ref();
    drop(state);
    assert_eq!(
        history.load_note_snapshot(reference).unwrap(),
        Some(restored)
    );
}

#[test]
fn notes_activity_open_resolves_the_saved_object_with_notes_authority() {
    use nagi_history::activity::{
        open_event_target, ActivityTargetOpenPolicy, ActivityTargetOpener, FailureCode,
        TargetOpenError, TargetOpenRequest,
    };

    struct NotesTargetPolicy<'a>(&'a dyn NotesActionPolicy);

    impl ActivityTargetOpenPolicy for NotesTargetPolicy<'_> {
        fn authorize_open(
            &self,
            _viewer: Actor,
            _event: &ActivityEvent,
            target: ObjectId,
        ) -> Result<(), FailureCode> {
            self.0
                .authorize(ActionPrincipal::User, NotesActionKind::Get, Some(target))
                .map_err(|_| FailureCode::PermissionDenied)
        }
    }

    struct NotesTarget<'a> {
        app: &'a NotesApp,
        loaded: Option<NoteDocument>,
    }

    impl ActivityTargetOpener for NotesTarget<'_> {
        fn open(&mut self, request: TargetOpenRequest) -> Result<(), FailureCode> {
            self.loaded = Some(
                self.app
                    .get_note(request.target())
                    .map_err(|_| FailureCode::MissingObject)?,
            );
            Ok(())
        }
    }

    let host = IntegratedHost::new().unwrap();
    let note = create_note(&host, "Saved note", "synthetic resource");
    host.notes.close_note(note.id).unwrap();
    let state = host.history.state.lock().unwrap();
    let event = state
        .activity
        .query_visible(
            ActivityQuery::default().target(note.id),
            crate::PREVIEW_USER,
            &PreviewActivityPolicy,
        )
        .find(|event| event.action() == ActionKind::ObjectCreated)
        .unwrap();
    let mut opener = NotesTarget {
        app: &host.notes,
        loaded: None,
    };
    let open = |viewer, policy, opener: &mut NotesTarget<'_>| {
        open_event_target(
            &state.activity,
            event.id(),
            0,
            viewer,
            &PreviewActivityPolicy,
            &NotesTargetPolicy(policy),
            opener,
        )
    };
    let other_user = Actor::new(ActorId(2), ActorKind::User);
    assert_eq!(
        open(other_user, &HostUserNotesPolicy, &mut opener),
        Err(TargetOpenError::EventUnavailable)
    );
    assert!(opener.loaded.is_none());
    assert_eq!(
        open(crate::PREVIEW_USER, &DenyNotes, &mut opener),
        Err(TargetOpenError::Denied(FailureCode::PermissionDenied))
    );
    assert!(opener.loaded.is_none());
    open(crate::PREVIEW_USER, &HostUserNotesPolicy, &mut opener).unwrap();
    assert_eq!(opener.loaded, Some(note));
}

#[test]
fn notes_restore_as_copy_keeps_reference_targets_and_distinct_history() {
    let host = IntegratedHost::new().unwrap();
    let session = host.notes.create_note("Referenced note").unwrap();
    let target = ObjectId(0x42);
    host.notes
        .add_file_reference(&session, target, "synthetic link".to_owned())
        .unwrap();
    let original = session.flush().unwrap();
    assert_eq!(host.notes.close_note(original.id).unwrap(), original);

    let copy = host
        .notes
        .restore_as_copy(original.id, original.revision)
        .unwrap();
    // Restore returns after closing the copy's temporary session and joining its Activity worker.
    assert!(matches!(
        host.notes.close_note(copy.id),
        Err(AppError::NotFound(id)) if id == copy.id
    ));
    assert_eq!(host.notes.get_note(copy.id).unwrap(), copy);
    assert_ne!(copy.id, original.id);
    assert_ne!(copy.blocks[0].id, original.blocks[0].id);
    assert_eq!(copy.blocks[0].kind, original.blocks[0].kind);
    assert_eq!(host.notes.get_note(original.id).unwrap(), original);

    let mut references = Vec::new();
    for note in [original, copy] {
        let reference = host
            .history
            .note_snapshot_ref(note.id, note.revision)
            .unwrap()
            .unwrap_or_else(|| {
                panic!(
                    "missing history reference for note {:?} revision {}",
                    note.id, note.revision
                )
            });
        references.push(reference);
        assert_eq!(
            host.history.load_note_snapshot(reference).unwrap(),
            Some(note)
        );
    }
    assert_ne!(references[0], references[1]);
}

#[test]
fn one_notes_edit_batch_is_grouped_in_one_shared_activity_transaction() {
    let host = IntegratedHost::new().unwrap();
    let session = host.notes.create_note("Grouped edit").unwrap();
    let first = session.flush().unwrap();
    let note_id = first.id;
    let note_events = || {
        let state = host.history.state.lock().unwrap();
        state
            .activity
            .query_visible(
                ActivityQuery::default().target(note_id),
                crate::PREVIEW_USER,
                &PreviewActivityPolicy,
            )
            .filter(|event| event.action() != ActionKind::CheckpointCreated)
            .cloned()
            .collect::<Vec<ActivityEvent>>()
    };
    let wait_for_note_events = |minimum| {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let events = note_events();
            if events.len() >= minimum {
                return events;
            }
            assert!(
                Instant::now() < deadline,
                "Notes Activity count stalled at {}; expected at least {minimum}",
                events.len()
            );
            thread::sleep(Duration::from_millis(1));
        }
    };

    let first_batch = wait_for_note_events(2);
    assert_eq!(first_batch.len(), 2);
    let first_transaction = first_batch[0].transaction_id().unwrap();
    assert!(first_batch
        .iter()
        .all(|event| event.transaction_id() == Some(first_transaction)));
    let previous_ids = first_batch
        .iter()
        .map(ActivityEvent::id)
        .collect::<Vec<_>>();

    session.set_title("Grouped edit renamed").unwrap();
    session
        .append_block(Block::new(
            host.notes.new_block_id(),
            BlockKind::Paragraph("one committed body edit".into()),
        ))
        .unwrap();
    let saved = session.flush().unwrap();
    assert!(saved.revision > first.revision);

    let later_batch = wait_for_note_events(5)
        .into_iter()
        .filter(|event| !previous_ids.contains(&event.id()))
        .collect::<Vec<_>>();
    assert_eq!(later_batch.len(), 3);
    let edit_transaction = later_batch[0].transaction_id().unwrap();
    assert_ne!(edit_transaction, first_transaction);
    assert!(later_batch
        .iter()
        .all(|event| event.transaction_id() == Some(edit_transaction)));
    let grouped_count = host
        .history
        .state
        .lock()
        .unwrap()
        .activity
        .query_visible(
            ActivityQuery::default()
                .target(note_id)
                .transaction(edit_transaction),
            crate::PREVIEW_USER,
            &PreviewActivityPolicy,
        )
        .count();
    assert_eq!(grouped_count, 3);
}

#[test]
fn files_search_and_operations_use_real_service_and_share_activity() {
    let host = IntegratedHost::new().unwrap();
    let resource_id = {
        let mut files = host.files.lock().unwrap();
        insert_preview_file(
            files.provider_mut(),
            "Quarterly invoice.txt",
            b"memory sandbox content",
        )
        .unwrap()
    };
    let file_search = host.search("invoice", Locale::EnUs).unwrap();
    let result = file_search
        .results
        .iter()
        .find(|result| result.provider_id.as_str() == "files")
        .expect("real Files provider result");
    assert!(!result.is_fixture);
    let object_id = match &result.action {
        Some(TypedAction::OpenObject { object_id, app_id }) => {
            assert_eq!(*app_id, crate::FILES_APP_ID);
            *object_id
        }
        other => panic!("expected typed Files open action, got {other:?}"),
    };
    assert_eq!(
        host.files_objects.resource_id(object_id).unwrap(),
        Some(resource_id)
    );

    let before = host.history.counts().unwrap();
    let operation = {
        let mut files = host.files.lock().unwrap();
        files
            .create_folder(
                &Location::root(),
                &FileName::parse("Ledger entry").unwrap(),
                FilesActor::User,
            )
            .unwrap()
            .1
    };
    assert!(crate::operation_completed(&operation));
    assert!(matches!(
        operation.checkpoint,
        nagi_files::HookStatus::Failed(_)
    ));
    let after = host.history.counts().unwrap();
    assert_eq!(after.0, before.0 + 1);
    assert_eq!(after.1, before.1);
    let activity_search = host.search("Created", Locale::EnUs).unwrap();
    assert!(activity_search.results.iter().any(|result| {
        result.provider_id.as_str() == "activity"
            && matches!(result.action, Some(TypedAction::OpenActivityEvent { .. }))
    }));
}

#[test]
fn files_history_keeps_the_service_identity_while_search_uses_the_manifest_identity() {
    let host = IntegratedHost::new().unwrap();
    let original = Location::parse("Identity check.txt").unwrap();
    {
        let mut files = host.files.lock().unwrap();
        insert_preview_file(files.provider_mut(), original.as_str(), b"identity check").unwrap();
    }
    let (_, operation) = {
        let mut files = host.files.lock().unwrap();
        let entry = files.metadata(&original).unwrap();
        files
            .rename(
                &entry,
                &FileName::parse("Identity check renamed.txt").unwrap(),
                FilesActor::User,
            )
            .unwrap()
    };
    assert!(crate::operation_completed(&operation));

    let state = host.history.state.lock().unwrap();
    let identities = state
        .activity
        .query_visible(
            nagi_history::activity::ActivityQuery::default(),
            crate::PREVIEW_USER,
            &crate::PreviewActivityPolicy,
        )
        .map(|event| event.context().app_id)
        .collect::<Vec<_>>();
    assert!(!identities.is_empty());
    assert!(
        identities
            .iter()
            .all(|identity| *identity == nagi_model::AppId::from_identifier(b"com.nagi.files")),
        "Files history must retain the service identity, got {identities:?}"
    );
}

#[test]
fn files_read_authorized_rename_captures_a_real_wayback_snapshot() {
    let host = IntegratedHost::new().unwrap();
    let original_location = Location::parse("Before rename.txt").unwrap();
    {
        let mut files = host.files.lock().unwrap();
        insert_preview_file(
            files.provider_mut(),
            original_location.as_str(),
            b"before bytes",
        )
        .unwrap();
    }
    let (result, operation) = {
        let mut files = host.files.lock().unwrap();
        let original = files.metadata(&original_location).unwrap();
        files
            .rename(
                &original,
                &FileName::parse("After rename.txt").unwrap(),
                FilesActor::User,
            )
            .unwrap()
    };

    assert_eq!(result.name.as_str(), "After rename.txt");
    let checkpoint_id = match operation.checkpoint {
        nagi_files::HookStatus::Created(reference) => {
            assert!(reference.starts_with("checkpoint:"));
            host.history
                .file_checkpoint_for_transaction(operation.transaction_id.0)
                .unwrap()
                .expect("Files Activity event links its pre-operation checkpoint")
        }
        other => panic!("expected an actual file checkpoint, got {other:?}"),
    };
    let snapshots = host
        .history
        .file_snapshot_for_transaction(operation.transaction_id.0)
        .unwrap()
        .expect("Wayback backend reference resolves to a real file snapshot");
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].location, "Before rename.txt");
    assert_eq!(snapshots[0].contents, b"before bytes");
    assert!(host
        .search("before bytes", Locale::EnUs)
        .unwrap()
        .results
        .is_empty());
    assert!(matches!(
        host.search("checkpoint", Locale::EnUs)
            .unwrap()
            .results
            .iter()
            .find(|result| matches!(result.action, Some(TypedAction::OpenCheckpoint { .. })))
            .map(|result| &result.action),
        Some(Some(TypedAction::OpenCheckpoint { checkpoint_id: found })) if *found == checkpoint_id
    ));

    use nagi_history::activity::{ActivityTimeRange, TemporalActivitySearch, TransactionId};
    let state = host.history.state.lock().unwrap();
    let query = ActivityQuery::default()
        .transaction(TransactionId(operation.transaction_id.0))
        .target(snapshots[0].object_id)
        .action(ActionKind::ObjectMoved);
    let viewer = crate::PREVIEW_USER;
    let mut events = state.activity.search(query, viewer, &PreviewActivityPolicy);
    let event = events.next().expect("Files rename is in Activity");
    assert!(events.next().is_none());
    assert_eq!(event.result(), EventResult::Succeeded);
    assert_eq!(event.checkpoint_before(), Some(checkpoint_id));
    let checkpoint = state
        .checkpoints
        .get_visible(checkpoint_id, viewer, &PreviewCheckpointPolicy)
        .expect("the prior Files checkpoint is visible");
    assert_eq!(checkpoint.created_at().nanos(), event.occurred_at().nanos());
    assert!(checkpoint.created_at() <= event.occurred_at());

    let timestamp = event.occurred_at();
    let before = Timestamp::new(timestamp.seconds() - 1, 0).unwrap();
    let after = Timestamp::new(timestamp.seconds() + 1, 0).unwrap();
    let excludes_rename = query.time_range(ActivityTimeRange::new(before, timestamp).unwrap());
    let includes_rename = query.time_range(ActivityTimeRange::new(timestamp, after).unwrap());
    assert!(state
        .activity
        .search(excludes_rename, viewer, &PreviewActivityPolicy)
        .next()
        .is_none());
    let mut within = state
        .activity
        .search(includes_rename, viewer, &PreviewActivityPolicy);
    assert_eq!(within.next().map(ActivityEvent::id), Some(event.id()));
    assert!(within.next().is_none());
    let other_user = Actor::new(ActorId(2), ActorKind::User);
    assert!(state
        .activity
        .search(includes_rename, other_user, &PreviewActivityPolicy)
        .next()
        .is_none());
}

#[test]
fn wayback_keeps_one_file_identity_and_separate_snapshots_across_rename_and_writes() {
    let host = IntegratedHost::new().unwrap();
    let original_path = Location::parse("Versioned.txt").unwrap();
    let renamed_path = Location::parse("Renamed.txt").unwrap();
    let (file_id, operations) = {
        let mut files = host.files.lock().unwrap();
        let id = insert_preview_file(
            files.provider_mut(),
            original_path.as_str(),
            b"original payload",
        )
        .unwrap();
        let original = files.metadata(&original_path).unwrap();
        let (changed, first_write) = files
            .write_file(&original, b"middle payload", FilesActor::User)
            .unwrap();
        let (renamed, rename) = files
            .rename(
                &changed,
                &FileName::parse("Renamed.txt").unwrap(),
                FilesActor::User,
            )
            .unwrap();
        let (latest, second_write) = files
            .write_file(&renamed, b"current payload", FilesActor::User)
            .unwrap();
        assert_eq!(renamed.id, id);
        assert_eq!(latest.id, id);
        assert_eq!(
            files.metadata(&original_path).unwrap_err().kind,
            nagi_files::FilesErrorKind::NotFound
        );
        assert_eq!(files.read_file(&renamed_path).unwrap(), b"current payload");
        (id, [first_write, rename, second_write])
    };

    let object = host.files_objects.resolve(file_id).unwrap();
    let mut checkpoints = Vec::new();
    let expected = [
        (&original_path, b"original payload".as_slice()),
        (&original_path, b"middle payload".as_slice()),
        (&renamed_path, b"middle payload".as_slice()),
    ];
    for (operation, (location, contents)) in operations.iter().zip(expected) {
        assert!(matches!(
            &operation.checkpoint,
            nagi_files::HookStatus::Created(_)
        ));
        let transaction = operation.transaction_id.0;
        let checkpoint = host
            .history
            .file_checkpoint_for_transaction(transaction)
            .unwrap()
            .unwrap();
        assert!(!checkpoints.contains(&checkpoint));
        checkpoints.push(checkpoint);
        let snapshots = host
            .history
            .file_snapshot_for_transaction(transaction)
            .unwrap()
            .unwrap();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].object_id, object);
        assert_eq!(snapshots[0].location, location.as_str());
        assert_eq!(snapshots[0].contents, contents);
    }

    assert!(has_provider_identity(
        &host.search("Renamed.txt", Locale::EnUs).unwrap(),
        "files",
        &SearchIdentity::Object(object),
    ));
    assert!(!has_provider_identity(
        &host.search("Versioned.txt", Locale::EnUs).unwrap(),
        "files",
        &SearchIdentity::Object(object),
    ));
    assert!(host
        .search("middle payload", Locale::EnUs)
        .unwrap()
        .results
        .is_empty());
}

#[test]
fn failed_files_operation_is_recorded_as_failure_without_success_wording() {
    let host = IntegratedHost::new().unwrap();
    let source = Location::parse("source.txt").unwrap();
    let destination = Location::parse("occupied.txt").unwrap();
    {
        let mut files = host.files.lock().unwrap();
        insert_preview_file(files.provider_mut(), source.as_str(), b"source").unwrap();
        insert_preview_file(files.provider_mut(), "occupied.txt", b"destination").unwrap();
    }

    let (error, source_id, destination_id) = {
        let mut files = host.files.lock().unwrap();
        let entry = files.metadata(&source).unwrap();
        let destination_entry = files.metadata(&destination).unwrap();
        let source_id = entry.id;
        let error = files
            .rename(
                &entry,
                &FileName::parse("occupied.txt").unwrap(),
                FilesActor::User,
            )
            .unwrap_err();
        (error, source_id, destination_entry.id)
    };
    assert_eq!(error.kind, nagi_files::FilesErrorKind::Conflict);

    {
        let mut files = host.files.lock().unwrap();
        assert_eq!(files.metadata(&source).unwrap().id, source_id);
        assert_eq!(files.metadata(&destination).unwrap().id, destination_id);
        assert_eq!(files.read_file(&source).unwrap(), b"source");
        assert_eq!(files.read_file(&destination).unwrap(), b"destination");
    }

    let failed_en = host.search("An operation failed", Locale::EnUs).unwrap();
    let english = failed_en
        .results
        .iter()
        .filter(|result| {
            result.provider_id.as_str() == "activity" && result.title == "An operation failed"
        })
        .collect::<Vec<_>>();
    let [english] = english.as_slice() else {
        panic!("expected one failed Activity result");
    };
    assert_eq!(english.subtitle.as_deref(), Some("failed"));
    assert!(matches!(
        english.action,
        Some(TypedAction::OpenActivityEvent { .. })
    ));

    let failed_ja = host.search("操作に失敗しました", Locale::JaJp).unwrap();
    let japanese = failed_ja
        .results
        .iter()
        .filter(|result| {
            result.provider_id.as_str() == "activity" && result.title == "操作に失敗しました"
        })
        .collect::<Vec<_>>();
    let [japanese] = japanese.as_slice() else {
        panic!("expected one Japanese failed Activity result");
    };
    assert_eq!(japanese.identity, english.identity);
    assert_eq!(japanese.action, english.action);
    assert_eq!(japanese.subtitle.as_deref(), Some("失敗"));
    assert!(host
        .search("Moved an item", Locale::EnUs)
        .unwrap()
        .results
        .iter()
        .all(|result| result.provider_id.as_str() != "activity"));
}

#[test]
fn files_resource_resolver_keeps_the_full_u128_identity() {
    let resolver = FilesObjectResolver::new(Arc::new(PreviewObjectIdAllocator::new()));
    let original = ResourceId(u128::MAX - 0x1234);
    let object = resolver.resolve(original).unwrap();
    assert_ne!(object.0, original.0 as u64);
    assert_eq!(resolver.resource_id(object).unwrap(), Some(original));
}

#[test]
fn home_registry_and_primary_search_paths_are_bilingual() {
    let host = IntegratedHost::new().unwrap();
    assert_eq!(
        host.home_apps(Locale::EnUs).unwrap(),
        vec!["Notes".to_owned(), "Files".to_owned()]
    );
    assert_eq!(
        host.home_apps(Locale::JaJp).unwrap(),
        vec!["メモ".to_owned(), "ファイル".to_owned()]
    );
    let note = create_note(&host, "Integration design", "二言語の検索対象");
    assert!(host
        .search("Integration", Locale::EnUs)
        .unwrap()
        .results
        .iter()
        .any(|result| result.identity == nagi_home_search::SearchIdentity::Object(note.id)));
    assert!(host
        .search("二言語", Locale::JaJp)
        .unwrap()
        .results
        .iter()
        .any(|result| result.identity == nagi_home_search::SearchIdentity::Object(note.id)));
}

#[test]
fn cross_app_internal_ids_remain_locale_neutral() {
    let host = IntegratedHost::new().unwrap();
    let capabilities = host_preview_capabilities();
    let english_home = host
        .home
        .snapshot(Locale::EnUs, capabilities.clone())
        .unwrap();
    let japanese_home = host
        .home
        .snapshot(Locale::JaJp, capabilities.clone())
        .unwrap();

    assert_ne!(
        host.home_apps(Locale::EnUs).unwrap(),
        host.home_apps(Locale::JaJp).unwrap()
    );
    assert_eq!(english_home.apps, japanese_home.apps);
    assert_eq!(english_home.quick_actions, japanese_home.quick_actions);
    assert_eq!(english_home.search_action, japanese_home.search_action);
    assert_eq!(english_home.intent_action, japanese_home.intent_action);

    let note = create_note(
        &host,
        "locale-neutral-search note",
        "shared Notes and Files boundary",
    );
    let file_resource = {
        let mut files = host.files.lock().unwrap();
        insert_preview_file(
            files.provider_mut(),
            "locale-neutral-search.txt",
            b"shared boundary contents",
        )
        .unwrap()
    };
    let file_object = host.files_objects.resolve(file_resource).unwrap();

    let english_search = host.search("locale-neutral-search", Locale::EnUs).unwrap();
    let japanese_search = host.search("locale-neutral-search", Locale::JaJp).unwrap();
    let english_note = boundary_result(&english_search, "notes", &note.id);
    let japanese_note = boundary_result(&japanese_search, "notes", &note.id);
    let english_file = boundary_result(&english_search, "files", &file_object);
    let japanese_file = boundary_result(&japanese_search, "files", &file_object);
    assert_same_result_identity(english_note, japanese_note);
    assert_same_result_identity(english_file, japanese_file);

    match host.open(
        english_note.action.as_ref().expect("Notes open action"),
        &capabilities,
    ) {
        Ok(crate::OpenedObject::Note(opened)) => assert_eq!(opened.note().id, note.id),
        _ => panic!("English Home search must open the Notes object"),
    }
    match host.open(
        japanese_note.action.as_ref().expect("Notes open action"),
        &capabilities,
    ) {
        Ok(crate::OpenedObject::Note(opened)) => assert_eq!(opened.note().id, note.id),
        _ => panic!("Japanese Home search must open the same Notes object"),
    }
    for result in [english_file, japanese_file] {
        match host.open(
            result.action.as_ref().expect("Files open action"),
            &capabilities,
        ) {
            Ok(crate::OpenedObject::File { entry, contents }) => {
                assert_eq!(entry.id, file_resource);
                assert_eq!(contents, b"shared boundary contents");
            }
            _ => panic!("Home search must open the Files object"),
        }
    }

    {
        let mut files = host.files.lock().unwrap();
        files
            .create_folder(
                &Location::root(),
                &FileName::parse("Locale-neutral Files activity").unwrap(),
                FilesActor::User,
            )
            .unwrap();
    }

    let activity_event_ids = |query: &str, locale: Locale| {
        let response = host.search(query, locale).unwrap();
        let mut ids = response
            .results
            .iter()
            .filter_map(|result| {
                (result.provider_id.as_str() == "activity")
                    .then_some(result.action.as_ref())
                    .flatten()
            })
            .filter_map(|action| match action {
                TypedAction::OpenActivityEvent { event_id } => Some(event_id.get()),
                _ => None,
            })
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        ids
    };
    let english_created = activity_event_ids("Created an item", Locale::EnUs);
    let japanese_created = activity_event_ids("項目を作成", Locale::JaJp);
    assert_eq!(english_created.len(), 2);
    assert_eq!(english_created, japanese_created);

    let state = host.history.state.lock().unwrap();
    let app_ids = state
        .activity
        .query_visible(
            ActivityQuery::default(),
            crate::PREVIEW_USER,
            &crate::PreviewActivityPolicy,
        )
        .filter(|event| english_created.contains(&event.id().get()))
        .map(|event| event.context().app_id)
        .collect::<Vec<_>>();
    assert!(app_ids.contains(&nagi_notes::APP_ID));
    assert!(app_ids.contains(&crate::FILES_SERVICE_APP_ID));
}

fn boundary_result<'a>(
    response: &'a SearchResponse,
    provider: &str,
    object_id: &ObjectId,
) -> &'a SearchResult {
    response
        .results
        .iter()
        .find(|result| {
            result.provider_id.as_str() == provider
                && result.identity == SearchIdentity::Object(*object_id)
        })
        .unwrap_or_else(|| panic!("missing {provider} result for object {object_id:?}"))
}

fn assert_same_result_identity(left: &SearchResult, right: &SearchResult) {
    assert_eq!(left.provider_id, right.provider_id);
    assert_eq!(left.identity, right.identity);
    assert_eq!(left.category, right.category);
    assert_eq!(left.action, right.action);
    assert_eq!(left.action_availability, right.action_availability);
    assert_eq!(left.is_fixture, right.is_fixture);
}

struct DenyNotes;

impl NotesActionPolicy for DenyNotes {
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
fn notes_search_policy_filters_before_candidate_text_is_returned() {
    let host = IntegratedHost::new().unwrap();
    create_note(&host, "Restricted note", "private searchable text");
    let provider = NotesSearchAdapter::new(Arc::clone(&host.notes), Arc::new(DenyNotes));
    let query = SearchQuery::new(
        "private",
        SearchRequestId(1),
        SearchContext::default(),
        host_preview_capabilities(),
        Locale::EnUs,
    );
    assert!(provider.search(&query).unwrap().is_empty());
}

#[test]
fn host_notes_actions_and_activity_reject_agents_without_delegation_provenance() {
    let host = IntegratedHost::new().unwrap();
    let search: Arc<dyn nagi_notes::SearchProvider> =
        Arc::new(NotesSearchProvider::for_app(Arc::clone(&host.notes)));
    let executor = NotesActionExecutor::new(
        Arc::clone(&host.notes),
        search,
        Arc::new(HostUserNotesPolicy),
    );
    let result = executor.execute(
        ActionPrincipal::Agent(AppSessionId(9)),
        NotesAction::Create {
            title: "agent must be denied".to_owned(),
        },
    );
    assert!(matches!(
        result,
        Err(ActionError::Policy(ActionPolicyError::Denied))
    ));
    assert!(host.notes.list_notes().unwrap().is_empty());

    let store: Arc<dyn nagi_notes::NoteStore> = Arc::new(nagi_notes::InMemoryNoteStore::new());
    let history = crate::HostHistory::new(store);
    let bridge = NotesActivityBridge(history.clone());
    let event = NotesActivityEvent {
        object_id: ObjectId(77),
        kind: NotesActivityKind::Edited,
        origin: ActivityOrigin::Agent(AppSessionId(9)),
        revision: 0,
        workspace_id: None,
        occurred_at: NotesTimestamp(1),
    };
    let error = bridge.record(event).unwrap_err();
    assert!(error.0.contains("delegated provenance"));
    assert_eq!(history.counts().unwrap().0, 0);
}

#[test]
fn activity_and_checkpoint_visibility_policies_are_user_scoped() {
    let timestamp = Timestamp::new(10, 0).unwrap();
    let user = Actor::new(ActorId(1), ActorKind::User);
    let other_user = Actor::new(ActorId(2), ActorKind::User);
    let context = ActivityContext {
        app_id: nagi_notes::APP_ID,
        app_session_id: AppSessionId(1),
        node_id: NodeId(1),
        surface_id: Some(SurfaceId(1)),
        workspace_id: None,
    };
    let event = ActivityDraft::new(timestamp, user, context, ActionKind::ObjectCreated)
        .with_result(EventResult::Succeeded)
        .with_target(ObjectId(10))
        .unwrap()
        .into_event(EventId::new(1).unwrap())
        .unwrap();
    assert!(PreviewActivityPolicy.can_read(user, &event));
    assert!(!PreviewActivityPolicy.can_read(other_user, &event));

    let checkpoint = CheckpointDraft::new(
        timestamp,
        user,
        context,
        CheckpointScope::Document,
        CheckpointOrigin::User,
        CheckpointReason::UserRequested,
        SnapshotBackendRef(1),
    )
    .with_object(CheckpointObject::new(
        ObjectId(10),
        RevisionId::new(1).unwrap(),
    ))
    .unwrap()
    .into_record(CheckpointId::new(1).unwrap())
    .unwrap();
    assert!(PreviewCheckpointPolicy.can_read(user, &checkpoint));
    assert!(!PreviewCheckpointPolicy.can_read(other_user, &checkpoint));
}

#[test]
fn diagnostic_debug_events_do_not_enter_user_activity() {
    let host = IntegratedHost::new().unwrap();
    let diagnostic =
        DiagnosticEvent::new(Severity::Debug, "integration", "TEST.DEBUG", "debug detail")
            .expect("construct diagnostic event");
    let mut sink = JsonLinesSink::new(Vec::new());
    let before = host.history.counts().unwrap();

    sink.write_event(&diagnostic)
        .expect("write diagnostic event");

    assert_eq!(host.history.counts().unwrap(), before);

    let operation = {
        let mut files = host.files.lock().unwrap();
        files
            .create_folder(
                &Location::root(),
                &FileName::parse("Diagnostic boundary").unwrap(),
                FilesActor::User,
            )
            .unwrap()
            .1
    };
    assert!(crate::operation_completed(&operation));
    let after_user_activity = host.history.counts().unwrap();
    assert_eq!(after_user_activity.0, before.0 + 1);

    sink.write_event(&diagnostic)
        .expect("write diagnostic after user activity");

    assert_eq!(host.history.counts().unwrap(), after_user_activity);
    assert_eq!(
        String::from_utf8(sink.into_inner())
            .expect("diagnostic output is UTF-8")
            .lines()
            .count(),
        2
    );
}

#[test]
fn files_search_respects_the_service_capability_authorizer() {
    let mut provider = InMemoryProvider::new();
    insert_preview_file(&mut provider, "Restricted file.txt", b"private").unwrap();
    let service = Arc::new(Mutex::new(FilesService::new(
        provider,
        CapabilitySet::new(),
    )));
    let resolver = FilesObjectResolver::new(Arc::new(PreviewObjectIdAllocator::new()));
    let provider = FilesSearchAdapter::new(service, resolver, Location::root());
    let query = SearchQuery::new(
        "Restricted",
        SearchRequestId(2),
        SearchContext::default(),
        host_preview_capabilities(),
        Locale::EnUs,
    );
    assert!(provider.search(&query).unwrap().is_empty());
}

#[test]
fn agent_files_mutation_fails_closed_without_delegation_provenance() {
    let host = IntegratedHost::new().unwrap();
    let before = host.history.counts().unwrap();
    let result = host.files.lock().unwrap().create_folder(
        &Location::root(),
        &FileName::parse("Agent must not bypass Activity").unwrap(),
        FilesActor::Agent,
    );
    assert!(matches!(
        result,
        Err(error) if error.kind == nagi_files::FilesErrorKind::ActivityFailure
    ));
    assert!(host
        .files
        .lock()
        .unwrap()
        .list(&Location::root())
        .unwrap()
        .is_empty());
    assert_eq!(host.history.counts().unwrap().0, before.0);
}

#[test]
fn files_preview_adapter_uses_the_package_manifest_identity() {
    let manifest =
        include_str!("../../../user/nagi-isolated-app/manifests/org.nagi.files.manifest");
    let manifest_id = manifest
        .lines()
        .find_map(|line| line.strip_prefix("id="))
        .expect("Files manifest identity");

    assert_eq!(
        crate::FILES_APP_ID,
        nagi_model::AppId::from_identifier(manifest_id.as_bytes())
    );
}

#[test]
fn notes_preview_adapter_uses_the_package_manifest_identity() {
    let manifest = include_str!("../../../user/nagi-init/manifests/org.nagi.notes.manifest");
    let manifest_id = manifest
        .lines()
        .find_map(|line| line.strip_prefix("id="))
        .expect("Notes manifest identity");

    assert_eq!(
        nagi_notes::surface::PRODUCT_NOTES_APP_ID,
        nagi_model::AppId::from_identifier(manifest_id.as_bytes())
    );
}
