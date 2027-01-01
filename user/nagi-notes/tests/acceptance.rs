use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nagi_model::{AppSessionId, ObjectId, WorkspaceId};
use nagi_notes::{
    ActionPolicyError, ActionPrincipal, ActionResult, ActivityError, ActivityEvent, ActivityKind,
    ActivityOrigin, ActivitySink, AlbertReference, AppError, Block, BlockKind, Clock,
    HostPreviewStore, InMemoryNoteStore, Locale, Localizer, NoteDocument, NoteStore, NotesAction,
    NotesActionExecutor, NotesActionKind, NotesActionPolicy, NotesApp, NotesSearchProvider,
    ObjectIdSource, SearchProvider, StoreError, Timestamp,
};

struct SequenceIds(AtomicU64);

impl SequenceIds {
    fn new(start: u64) -> Self {
        Self(AtomicU64::new(start))
    }
}

impl ObjectIdSource for SequenceIds {
    fn next_object_id(&self) -> ObjectId {
        ObjectId(self.0.fetch_add(1, Ordering::Relaxed))
    }
}

struct TestClock(AtomicU64);

impl TestClock {
    fn new() -> Self {
        Self(AtomicU64::new(10_000))
    }
}

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        Timestamp(self.0.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Default)]
struct RecordingActivity(Mutex<Vec<ActivityEvent>>);

impl ActivitySink for RecordingActivity {
    fn record(&self, event: ActivityEvent) -> Result<(), ActivityError> {
        self.0.lock().unwrap().push(event);
        Ok(())
    }
}

struct FailingActivity {
    first_call: AtomicBool,
    entered: Sender<()>,
    release_first: Mutex<Receiver<()>>,
}

impl ActivitySink for FailingActivity {
    fn record(&self, _event: ActivityEvent) -> Result<(), ActivityError> {
        if self.first_call.swap(false, Ordering::AcqRel) {
            self.entered.send(()).unwrap();
            let _ = self.release_first.lock().unwrap().recv();
        }
        Err(ActivityError("activity service unavailable".to_owned()))
    }
}

struct ActivityReleaseGuard(Option<Sender<()>>);

impl ActivityReleaseGuard {
    fn release(&mut self) {
        if let Some(release) = self.0.take() {
            let _ = release.send(());
        }
    }
}

impl Drop for ActivityReleaseGuard {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Default)]
struct ReentrantActivity {
    app: Mutex<Option<Weak<NotesApp>>>,
    attempts: Mutex<Vec<Result<(), AppError>>>,
}

impl ActivitySink for ReentrantActivity {
    fn record(&self, event: ActivityEvent) -> Result<(), ActivityError> {
        if event.kind == ActivityKind::Edited {
            if let Some(app) = self.app.lock().unwrap().as_ref().and_then(Weak::upgrade) {
                self.attempts
                    .lock()
                    .unwrap()
                    .push(app.open_note(event.object_id).map(|_| ()));
            }
        }
        Ok(())
    }
}

struct SelectivePolicy {
    denied_note: Option<ObjectId>,
    deny_writes: bool,
}

impl NotesActionPolicy for SelectivePolicy {
    fn authorize(
        &self,
        _principal: ActionPrincipal,
        action: NotesActionKind,
        object_id: Option<ObjectId>,
    ) -> Result<(), ActionPolicyError> {
        if object_id.is_some() && object_id == self.denied_note {
            return Err(ActionPolicyError::Denied);
        }
        if self.deny_writes
            && matches!(
                action,
                NotesActionKind::AppendBlock
                    | NotesActionKind::InsertBlock
                    | NotesActionKind::UpdateBlock
                    | NotesActionKind::DeleteBlock
                    | NotesActionKind::MoveBlock
                    | NotesActionKind::AddReference
                    | NotesActionKind::RemoveReference
                    | NotesActionKind::SetTags
                    | NotesActionKind::AddToWorkspace
                    | NotesActionKind::RemoveFromWorkspace
            )
        {
            return Err(ActionPolicyError::Denied);
        }
        Ok(())
    }
}

struct FailingOnceStore {
    inner: InMemoryNoteStore,
    failures: AtomicUsize,
    commit_attempts: AtomicUsize,
    fail_after_apply: bool,
}

impl FailingOnceStore {
    fn new() -> Self {
        Self::with_failure_mode(false)
    }

    fn after_apply_once() -> Self {
        Self::with_failure_mode(true)
    }

    fn with_failure_mode(fail_after_apply: bool) -> Self {
        Self {
            inner: InMemoryNoteStore::new(),
            failures: AtomicUsize::new(1),
            commit_attempts: AtomicUsize::new(0),
            fail_after_apply,
        }
    }
}

impl NoteStore for FailingOnceStore {
    fn list(&self, include_deleted: bool) -> Result<Vec<nagi_notes::NoteSummary>, StoreError> {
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
        self.commit_attempts.fetch_add(1, Ordering::SeqCst);
        let should_fail = self
            .failures
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |remaining| {
                remaining.checked_sub(1)
            })
            .is_ok();
        if should_fail && !self.fail_after_apply {
            return Err(StoreError::Io("injected one-time write failure".to_owned()));
        }
        let saved = self.inner.commit(note, expected_revision)?;
        if should_fail {
            // The effect applied, but the caller cannot know whether it did.
            return Err(StoreError::Io("write outcome unknown".to_owned()));
        }
        Ok(saved)
    }
}

struct BlockingStore {
    inner: InMemoryNoteStore,
    should_block: AtomicBool,
    entered: Mutex<Option<Sender<()>>>,
    release: Mutex<Receiver<()>>,
}

impl BlockingStore {
    fn new(entered: Sender<()>, release: Receiver<()>) -> Self {
        Self {
            inner: InMemoryNoteStore::new(),
            should_block: AtomicBool::new(true),
            entered: Mutex::new(Some(entered)),
            release: Mutex::new(release),
        }
    }
}

impl NoteStore for BlockingStore {
    fn list(&self, include_deleted: bool) -> Result<Vec<nagi_notes::NoteSummary>, StoreError> {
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
        if self.should_block.swap(false, Ordering::SeqCst) {
            if let Some(entered) = self.entered.lock().unwrap().take() {
                let _ = entered.send(());
            }
            self.release.lock().unwrap().recv().unwrap();
        }
        self.inner.commit(note, expected_revision)
    }
}

#[derive(Clone, Copy)]
enum VanishMode {
    Missing,
    Deleted,
}

struct VanishingStore {
    inner: InMemoryNoteStore,
    vanish_on_load: Mutex<Option<(ObjectId, VanishMode)>>,
}

impl VanishingStore {
    fn new() -> Self {
        Self {
            inner: InMemoryNoteStore::new(),
            vanish_on_load: Mutex::new(None),
        }
    }

    fn vanish_during_read(&self, id: ObjectId, mode: VanishMode) {
        *self.vanish_on_load.lock().unwrap() = Some((id, mode));
    }
}

impl NoteStore for VanishingStore {
    fn list(&self, include_deleted: bool) -> Result<Vec<nagi_notes::NoteSummary>, StoreError> {
        self.inner.list(include_deleted)
    }

    fn load(&self, id: ObjectId) -> Result<Option<NoteDocument>, StoreError> {
        if let Some((target, mode)) = *self.vanish_on_load.lock().unwrap() {
            if id == target {
                return match mode {
                    VanishMode::Missing => Ok(None),
                    VanishMode::Deleted => self.inner.load(id).map(|note| {
                        note.map(|mut note| {
                            note.deleted = true;
                            note
                        })
                    }),
                };
            }
        }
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
        self.inner.commit(note, expected_revision)
    }
}

struct TempDirectory(PathBuf);

impl TempDirectory {
    fn new() -> Self {
        static SEQUENCE: AtomicU64 = AtomicU64::new(1);
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "nagi-notes-test-{}-{time}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_app(
    store: Arc<dyn NoteStore>,
    activity: Arc<dyn ActivitySink>,
    debounce: Duration,
) -> NotesApp {
    NotesApp::with_providers(
        store,
        Arc::new(SequenceIds::new(100)),
        Arc::new(TestClock::new()),
        activity,
        debounce,
    )
}

fn paragraph_text(note: &NoteDocument) -> Vec<String> {
    note.blocks
        .iter()
        .filter_map(|block| match &block.kind {
            BlockKind::Paragraph(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn creates_edits_saves_closes_and_reopens_with_stable_identities() {
    let store = Arc::new(InMemoryNoteStore::new());
    let activity = Arc::new(RecordingActivity::default());
    let app = make_app(store.clone(), activity.clone(), Duration::from_secs(30));
    let session = app.create_note("会議メモ").unwrap();
    let note_id = session.note().id;
    let block_id = app.new_block_id();
    session
        .append_block(Block::new(
            block_id,
            BlockKind::Paragraph("日本語の本文".to_owned()),
        ))
        .unwrap();
    session
        .set_tags(vec!["Project".to_owned(), "project".to_owned()])
        .unwrap();
    session.set_workspace(Some(WorkspaceId(77))).unwrap();
    assert!(session.is_dirty());
    let saved = session.flush().unwrap();
    assert_eq!(saved.revision, 1);
    assert_eq!(saved.tags, vec!["project"]);
    assert_eq!(saved.workspace_id, Some(WorkspaceId(77)));
    assert!(!session.is_dirty());
    app.close_note(note_id).unwrap();

    let reopened = app.open_note(note_id).unwrap();
    assert_eq!(reopened.note().id, note_id);
    assert_eq!(reopened.note().blocks[0].id, block_id);
    assert_eq!(reopened.note().search_text(), "日本語の本文");
    assert_eq!(reopened.note().revision, 1);
    assert_eq!(
        activity.0.lock().unwrap().last().unwrap().kind,
        ActivityKind::Opened
    );
    app.close_note(note_id).unwrap();
}

#[test]
fn failed_save_keeps_dirty_content_and_retry_persists_it() {
    let store = Arc::new(FailingOnceStore::new());
    let app = make_app(
        store,
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("retry me").unwrap();
    assert!(session.flush().is_err());
    assert!(session.is_dirty());
    assert!(matches!(
        session.status(),
        nagi_notes::SaveStatus::Failed(_)
    ));
    let saved = session.retry().unwrap();
    assert_eq!(saved.revision, 1);
    assert!(!session.is_dirty());
    assert_eq!(saved.title, "retry me");
}

#[test]
fn autosave_failure_keeps_the_edit_dirty_until_an_explicit_retry_commits() {
    let store = Arc::new(FailingOnceStore::new());
    // Let the initial document commit before arming the automatic-save failure.
    store.failures.store(0, Ordering::SeqCst);
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_millis(20),
    );
    let session = app.create_note("autosave retry").unwrap();
    assert_eq!(session.flush().unwrap().revision, 1);

    store.failures.store(1, Ordering::SeqCst);
    session.set_title("kept in the draft").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !matches!(session.status(), nagi_notes::SaveStatus::Failed(_))
        && std::time::Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(10));
    }

    assert!(session.is_dirty());
    assert_eq!(session.note().title, "kept in the draft");
    assert!(matches!(
        session.status(),
        nagi_notes::SaveStatus::Failed(_)
    ));
    assert_eq!(
        store.load(session.note().id).unwrap().unwrap().title,
        "autosave retry"
    );

    let saved = session.retry().unwrap();
    assert_eq!(saved.revision, 2);
    assert_eq!(saved.title, "kept in the draft");
    assert!(!session.is_dirty());
    assert_eq!(
        store.load(session.note().id).unwrap().unwrap().title,
        "kept in the draft"
    );
}

#[test]
fn unknown_commit_result_keeps_draft_dirty_without_automatic_retry() {
    let store = Arc::new(FailingOnceStore::after_apply_once());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("unknown commit result").unwrap();
    let id = session.note().id;

    assert!(session.flush().is_err());
    assert!(session.is_dirty());
    assert!(matches!(
        session.status(),
        nagi_notes::SaveStatus::Failed(error)
            if error.source == StoreError::Io("write outcome unknown".to_owned())
    ));
    assert_eq!(session.note().title, "unknown commit result");
    assert_eq!(session.note().revision, 0);

    let applied = store
        .load(id)
        .unwrap()
        .expect("commit applied before reply loss");
    assert_eq!(applied.revision, 1);
    assert_eq!(applied.title, "unknown commit result");
    assert_eq!(store.commit_attempts.load(Ordering::SeqCst), 1);

    thread::sleep(Duration::from_millis(50));
    assert_eq!(store.commit_attempts.load(Ordering::SeqCst), 1);
    assert!(session.is_dirty());
    assert!(matches!(
        session.status(),
        nagi_notes::SaveStatus::Failed(_)
    ));
}

#[test]
fn close_failure_keeps_document_open_and_dirty_until_retry_succeeds() {
    let store = Arc::new(FailingOnceStore::new());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("close failure").unwrap();
    let id = session.note().id;
    assert!(app.close_note(id).is_err());
    assert!(!session.is_closed());
    assert!(session.is_dirty());
    assert_eq!(app.list_notes().unwrap()[0].title, "close failure");
    let persisted = session.retry().unwrap();
    assert_eq!(persisted.revision, 1);
    assert_eq!(app.close_note(id).unwrap().revision, 1);
    assert!(session.is_closed());
    assert_eq!(store.load(id).unwrap().unwrap().title, "close failure");
}

#[test]
fn activity_callback_reentry_cannot_deadlock_note_close_or_delete() {
    let activity = Arc::new(ReentrantActivity::default());
    let store = Arc::new(InMemoryNoteStore::new());
    let app = Arc::new(NotesApp::with_providers(
        store,
        Arc::new(SequenceIds::new(200)),
        Arc::new(TestClock::new()),
        activity.clone(),
        Duration::from_secs(30),
    ));
    *activity.app.lock().unwrap() = Some(Arc::downgrade(&app));
    let session = app.create_note("callback safety").unwrap();
    let id = session.flush().unwrap().id;
    session.set_title("edited before delete").unwrap();

    let deleting_app = Arc::clone(&app);
    let (result_tx, result_rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = result_tx.send(deleting_app.delete_note(id));
    });
    assert!(
        result_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap()
            .deleted
    );
    assert!(activity
        .attempts
        .lock()
        .unwrap()
        .contains(&Err(AppError::DocumentBusy(id))));
}

#[test]
fn one_shot_import_reserves_its_identity_without_blocking_another_note() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let store = Arc::new(BlockingStore::new(entered_tx, release_rx));
    let app = Arc::new(make_app(
        store,
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    ));
    let importing = Arc::clone(&app);
    let import = thread::spawn(move || importing.import_markdown("# Import\n\nbody"));
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let imported_id = ObjectId(100);
    let observing = Arc::clone(&app);
    let (observed_tx, observed_rx) = mpsc::channel();
    let observer = thread::spawn(move || {
        let reserved = matches!(
            observing.open_note(imported_id),
            Err(AppError::DocumentBusy(id)) if id == imported_id
        );
        let listed = observing.list_notes().unwrap();
        let unrelated = observing.create_note("Unrelated").unwrap();
        let unrelated = observing.close_note(unrelated.note().id).unwrap();
        observed_tx.send((reserved, listed, unrelated)).unwrap();
    });
    let observed = observed_rx.recv_timeout(Duration::from_secs(2));
    release_tx.send(()).unwrap();
    let imported = import.join().unwrap().unwrap();
    observer.join().unwrap();

    let (reserved, listed, unrelated) = observed.unwrap();
    assert!(reserved);
    assert!(listed.is_empty());
    assert_eq!(imported.id, imported_id);
    assert_ne!(unrelated.id, imported.id);
    assert_eq!(app.get_note(imported_id).unwrap(), imported);
    assert_eq!(app.get_note(unrelated.id).unwrap(), unrelated);
}

#[test]
fn edits_arriving_during_a_save_are_committed_in_a_followup_revision() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let store = Arc::new(BlockingStore::new(entered_tx, release_rx));
    let app = make_app(
        store,
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("coalesced").unwrap();
    session
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Paragraph("first edit".to_owned()),
        ))
        .unwrap();

    let flush_session = Arc::clone(&session);
    let flush = thread::spawn(move || flush_session.flush());
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    session
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Paragraph("edit during save".to_owned()),
        ))
        .unwrap();
    release_tx.send(()).unwrap();
    let saved = flush.join().unwrap().unwrap();
    assert_eq!(saved.revision, 2);
    assert_eq!(
        paragraph_text(&saved),
        vec!["first edit".to_owned(), "edit during save".to_owned()]
    );
    assert!(!session.is_dirty());
}

#[test]
fn autosave_coalesces_several_edits_and_marks_the_session_clean_only_after_commit() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_millis(80),
    );
    let session = app.create_note("autosave").unwrap();
    assert_eq!(session.flush().unwrap().revision, 1);
    session.set_title("a").unwrap();
    session.set_title("ab").unwrap();
    session.set_title("final").unwrap();
    assert!(session.is_dirty());

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while session.is_dirty() && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!session.is_dirty());
    assert_eq!(session.note().revision, 2);
    assert_eq!(
        store.load(session.note().id).unwrap().unwrap().title,
        "final"
    );
}

#[test]
fn markdown_supports_note_blocks_and_preserves_references() {
    let ids = SequenceIds::new(1_000);
    let note = nagi_notes::import_markdown(
        ObjectId(90),
        concat!(
            "# 仕様メモ\n\n",
            "## Heading\n\n",
            "Plain paragraph.\ncontinued line\n\n",
            "- [x] done\n\n",
            "\x60\x60\x60rust\nlet x = 1;\n\x60\x60\x60\n\n",
            "> quoted\n> text\n\n",
            "![diagram](nagi-object://0000000000000033)\n\n",
            "[source](nagi-object://0000000000000044)\n\n",
            "[website](https://example.invalid/path)\n\n",
            "| A | B |\n| --- | --- |\n| 1 | 2 |\n\n",
            "> [!NOTE] A callout\n> detail\n"
        ),
        &ids,
        Timestamp(1),
    );
    assert_eq!(note.title, "仕様メモ");
    assert!(matches!(
        note.blocks[0].kind,
        BlockKind::Heading { level: 2, .. }
    ));
    assert!(matches!(note.blocks[1].kind, BlockKind::Paragraph(_)));
    assert!(matches!(
        note.blocks[2].kind,
        BlockKind::Checklist {
            completed: true,
            ..
        }
    ));
    assert!(matches!(note.blocks[3].kind, BlockKind::Code { .. }));
    assert!(matches!(note.blocks[4].kind, BlockKind::Quote(_)));
    assert!(matches!(
        note.blocks[5].kind,
        BlockKind::ImageReference { .. }
    ));
    assert!(matches!(
        note.blocks[6].kind,
        BlockKind::FileReference {
            object_id: ObjectId(68),
            ..
        }
    ));
    assert!(matches!(
        note.blocks[7].kind,
        BlockKind::WebReference { .. }
    ));
    assert!(matches!(note.blocks[8].kind, BlockKind::Table { .. }));
    assert!(matches!(note.blocks[9].kind, BlockKind::Callout { .. }));
    assert_eq!(note.blocks.len(), 10);
    let block_ids = note
        .blocks
        .iter()
        .map(|block| block.id.0)
        .collect::<Vec<_>>();
    assert_eq!(
        block_ids
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        block_ids.len()
    );
    let exported = nagi_notes::export_markdown(&note);
    assert!(exported.starts_with("# 仕様メモ\n"));
    assert!(!exported.contains("nagi:block-id"));
    assert!(exported.contains("[website](https://example.invalid/path)"));
}

#[test]
fn revision_restore_is_reversible_and_restore_as_copy_gets_new_object_ids() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = make_app(
        store,
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("history").unwrap();
    let note_id = session.note().id;
    let old_block_id = app.new_block_id();
    session
        .append_block(Block::new(
            old_block_id,
            BlockKind::Paragraph("before".to_owned()),
        ))
        .unwrap();
    session.flush().unwrap();
    session
        .update_block(old_block_id, BlockKind::Paragraph("after".to_owned()))
        .unwrap();
    session.flush().unwrap();
    app.close_note(note_id).unwrap();

    let restored_old = app.restore_revision(note_id, 1).unwrap();
    assert_eq!(paragraph_text(&restored_old), vec!["before"]);
    assert_eq!(restored_old.revision, 3);
    let restored_new = app.restore_revision(note_id, 2).unwrap();
    assert_eq!(paragraph_text(&restored_new), vec!["after"]);
    assert_eq!(restored_new.revision, 4);

    let copy = app.restore_as_copy(note_id, 1).unwrap();
    assert_ne!(copy.id, note_id);
    assert_eq!(paragraph_text(&copy), vec!["before"]);
    assert_ne!(copy.blocks[0].id, old_block_id);
}

#[test]
fn a_refused_restore_keeps_the_current_note_and_both_saved_revisions() {
    let store = Arc::new(FailingOnceStore::new());
    let earlier = store
        .inner
        .commit(&NoteDocument::new(ObjectId(24), "earlier", Timestamp(1)), 0)
        .unwrap();
    let mut candidate = earlier.clone();
    candidate.title = "current".to_owned();
    let current = store.inner.commit(&candidate, earlier.revision).unwrap();
    let activity = Arc::new(RecordingActivity::default());
    let app = make_app(store.clone(), activity.clone(), Duration::from_secs(30));

    assert!(matches!(
        app.restore_revision(earlier.id, earlier.revision),
        Err(nagi_notes::AppError::Store(StoreError::Io(_)))
    ));
    assert_eq!(store.commit_attempts.load(Ordering::SeqCst), 1);
    assert_eq!(store.load(earlier.id).unwrap(), Some(current.clone()));
    assert_eq!(
        store.load_revision(earlier.id, earlier.revision).unwrap(),
        Some(earlier.clone())
    );
    assert_eq!(
        store.load_revision(earlier.id, current.revision).unwrap(),
        Some(current.clone())
    );
    assert_eq!(store.load_revision(earlier.id, 3).unwrap(), None);
    assert!(activity.0.lock().unwrap().is_empty());

    let restored = app.restore_revision(earlier.id, earlier.revision).unwrap();
    assert_eq!(restored.id, earlier.id);
    assert_eq!(restored.revision, 3);
    assert_eq!(restored.title, earlier.title);
    assert_eq!(store.commit_attempts.load(Ordering::SeqCst), 2);
    assert_eq!(store.load(earlier.id).unwrap(), Some(restored.clone()));
    assert_eq!(
        store.load_revision(earlier.id, current.revision).unwrap(),
        Some(current)
    );
    let events = activity.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, ActivityKind::Restored);
    assert_eq!(events[0].object_id, restored.id);
    assert_eq!(events[0].revision, restored.revision);
}

#[test]
fn delete_and_restore_keep_the_note_recoverable() {
    let app = make_app(
        Arc::new(InMemoryNoteStore::new()),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("trash").unwrap();
    let id = session.flush().unwrap().id;
    let deleted = app.delete_note(id).unwrap();
    assert!(deleted.deleted);
    assert!(app.list_notes().unwrap().is_empty());
    assert_eq!(app.list_trash().unwrap().len(), 1);
    assert!(app.open_note(id).is_err());
    let restored = app.restore_note(id).unwrap();
    assert!(!restored.deleted);
    assert_eq!(app.list_notes().unwrap().len(), 1);
}

#[test]
fn search_provider_emits_note_and_block_metadata_without_owning_an_index() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("Project Nagi").unwrap();
    let block_id = app.new_block_id();
    session
        .append_block(Block::new(
            block_id,
            BlockKind::Paragraph("検索対象の日本語".to_owned()),
        ))
        .unwrap();
    session.set_workspace(Some(WorkspaceId(23))).unwrap();
    session.set_tags(vec!["planning".to_owned()]).unwrap();
    session.flush().unwrap();
    let provider = NotesSearchProvider::new(store);
    let records = provider.records().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].object_id, session.note().id);
    assert_eq!(records[0].workspace_id, Some(WorkspaceId(23)));
    assert_eq!(records[0].tags, vec!["planning"]);
    let hits = provider.search("日本語").unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].block_id, Some(block_id));
}

#[test]
fn home_title_search_keeps_an_older_exact_japanese_match_within_the_result_limit() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let exact = app.create_note("にほんご").unwrap();
    exact.flush().unwrap();
    let exact_id = exact.note().id;
    drop(exact);

    let limit = 40;
    for number in 0..limit {
        let title = if number % 2 == 0 {
            format!("にほんごの{number}")
        } else {
            format!("おにほんご{number}")
        };
        app.create_note(&title).unwrap().flush().unwrap();
    }

    let provider = NotesSearchProvider::new(store);
    let rows = provider
        .search_titles_for_home("　にほんご　", limit, || Ok(()))
        .unwrap();
    assert_eq!(rows.len(), limit);
    assert_eq!(rows[0].object_id, exact_id);
    assert_eq!(rows[0].title, "にほんご");
    assert_eq!(rows[1].title, "おにほんご39");
    assert_eq!(rows[2].title, "にほんごの38");
}

#[test]
fn home_title_search_returns_no_rows_after_permission_changes() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let older = app.create_note("plan 旅行案").unwrap();
    older.flush().unwrap();
    let title = app.create_note("ＰＬＡＮ 旅行").unwrap();
    title.flush().unwrap();

    let body = app.create_note("別のメモ").unwrap();
    body.append_block(Block::new(
        app.new_block_id(),
        BlockKind::Paragraph("plan 旅行".to_owned()),
    ))
    .unwrap();
    body.flush().unwrap();

    let deleted = app.create_note("plan 旅行（削除済み）").unwrap();
    deleted.flush().unwrap();
    let deleted_id = deleted.note().id;
    drop(deleted);
    app.delete_note(deleted_id).unwrap();

    let provider = NotesSearchProvider::new(store);
    let rows = provider
        .search_titles_for_home("plan 旅行", 1, || Ok(()))
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].object_id, title.note().id);
    assert_eq!(rows[0].title, "ＰＬＡＮ 旅行");

    let all_matches = provider
        .search_titles_for_home("plan 旅行", 10, || Ok(()))
        .unwrap();
    assert_eq!(
        all_matches
            .iter()
            .map(|row| row.object_id)
            .collect::<Vec<_>>(),
        [title.note().id, older.note().id]
    );

    assert!(matches!(
        provider.search_titles_for_home("plan 旅行", 1, || Err(StoreError::SessionGateRejected)),
        Err(StoreError::SessionGateRejected)
    ));
    let mut checks = 0;
    assert!(matches!(
        provider.search_titles_for_home("plan 旅行", 1, || {
            checks += 1;
            if checks == 1 {
                Ok(())
            } else {
                Err(StoreError::SessionGateRejected)
            }
        }),
        Err(StoreError::SessionGateRejected)
    ));
    assert_eq!(checks, 2);
}

#[test]
fn search_provider_normalizes_stored_full_width_text() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("ＰＬＡＮ").unwrap();
    session.flush().unwrap();
    let provider = NotesSearchProvider::new(store);

    let hits = provider.search("plan").unwrap();

    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].object_id, session.note().id);
    assert_eq!(hits[0].block_id, None);
}

#[test]
fn search_provider_matches_terms_put_in_different_fields_and_blocks() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("会議メモ").unwrap();
    for text in ["予算 ガイド", "来週まで"] {
        session
            .append_block(Block::new(
                app.new_block_id(),
                BlockKind::Paragraph(text.to_owned()),
            ))
            .unwrap();
    }
    session.flush().unwrap();
    let provider = NotesSearchProvider::new(store);

    for query in ["会議 予算", "予算 来週"] {
        let hits = provider.search(query).unwrap();
        assert_eq!(hits.len(), 1, "{query}");
        assert_eq!(hits[0].block_id, None, "{query}");
        for term in query.split_whitespace() {
            assert!(
                hits[0].snippet.contains(term),
                "{query}: {}",
                hits[0].snippet
            );
        }
    }
    assert!(provider.search("会議 存在しない").unwrap().is_empty());
}

#[test]
fn search_provider_skips_a_note_that_disappears_or_is_deleted_after_listing() {
    for mode in [VanishMode::Missing, VanishMode::Deleted] {
        for app_bound in [false, true] {
            let store = Arc::new(VanishingStore::new());
            let app = Arc::new(make_app(
                store.clone(),
                Arc::new(RecordingActivity::default()),
                Duration::from_secs(30),
            ));
            let create = |title: &str| {
                let session = app.create_note(title).unwrap();
                let id = session.note().id;
                session
                    .append_block(Block::new(
                        app.new_block_id(),
                        BlockKind::Paragraph("needle".to_owned()),
                    ))
                    .unwrap();
                session.flush().unwrap();
                app.close_note(id).unwrap();
                id
            };
            let disappearing = create("disappearing note");
            let available = create("available note");
            store.vanish_during_read(disappearing, mode);
            let provider = if app_bound {
                NotesSearchProvider::for_app(app)
            } else {
                NotesSearchProvider::new(store)
            };

            let records = provider.records().unwrap();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].object_id, available);
            let hits = provider.search("needle").unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].object_id, available);
        }
    }
}

#[test]
fn search_provider_skips_a_note_busy_while_it_closes() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let store = Arc::new(BlockingStore::new(entered_tx, release_rx));
    store.should_block.store(false, Ordering::SeqCst);
    let app = Arc::new(make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    ));
    let closing = app.create_note("closing note").unwrap();
    let closing_id = closing.note().id;
    let block_id = app.new_block_id();
    closing
        .append_block(Block::new(
            block_id,
            BlockKind::Paragraph("needle".to_owned()),
        ))
        .unwrap();
    closing.flush().unwrap();
    let available = app.create_note("available note").unwrap();
    let available_id = available.note().id;
    available
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Paragraph("needle".to_owned()),
        ))
        .unwrap();
    available.flush().unwrap();

    closing
        .update_block(block_id, BlockKind::Paragraph("changed needle".to_owned()))
        .unwrap();
    store.should_block.store(true, Ordering::SeqCst);
    let closing_app = Arc::clone(&app);
    let close_thread = thread::spawn(move || closing_app.close_note(closing_id));
    entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();

    let provider = NotesSearchProvider::for_app(app);
    let hits = provider.search("needle").unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].object_id, available_id);

    release_tx.send(()).unwrap();
    close_thread.join().unwrap().unwrap();
}

#[test]
fn search_provider_snippet_keeps_separated_terms_after_a_long_prefix() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("long paragraph").unwrap();
    let text = format!("{}alpha{}beta", "前".repeat(200), "間".repeat(200));
    session
        .append_block(Block::new(app.new_block_id(), BlockKind::Paragraph(text)))
        .unwrap();
    session.flush().unwrap();
    let provider = NotesSearchProvider::new(store);

    let hits = provider.search("alpha beta").unwrap();

    assert_eq!(hits.len(), 1);
    assert!(hits[0].snippet.contains("alpha"));
    assert!(hits[0].snippet.contains("beta"));
    assert!(hits[0].snippet.chars().count() <= 160);
}

#[test]
fn search_provider_bounds_title_and_tag_snippets() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let title = format!("{}titlematch", "前".repeat(200));
    let tags = (0..8)
        .map(|index| format!("{}tagmatch{index}", "間".repeat(8)))
        .collect();
    let session = app.create_note(&title).unwrap();
    session.set_tags(tags).unwrap();
    session.flush().unwrap();
    let provider = NotesSearchProvider::new(store);

    for term in ["titlematch", "tagmatch"] {
        let hits = provider.search(term).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, title);
        assert!(hits[0].snippet.contains(term));
        assert!(hits[0].snippet.chars().count() <= 160);
    }
}

#[test]
fn app_bound_search_includes_unsaved_edits_and_stable_block_ids() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = Arc::new(make_app(
        store,
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    ));
    let session = app.create_note("live searchable note").unwrap();
    let block_id = app.new_block_id();
    session
        .append_block(Block::new(
            block_id,
            BlockKind::Paragraph("uncommitted phrase".to_owned()),
        ))
        .unwrap();
    let provider = NotesSearchProvider::for_app(app);
    let hits = provider.search("uncommitted").unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].block_id, Some(block_id));
}

#[test]
fn activity_failure_does_not_fail_note_persistence_or_leak_body_text() {
    let (activity_entered_tx, activity_entered_rx) = mpsc::channel();
    let (release_first_activity_tx, release_first_activity_rx) = mpsc::channel();
    let app = make_app(
        Arc::new(InMemoryNoteStore::new()),
        Arc::new(FailingActivity {
            first_call: AtomicBool::new(true),
            entered: activity_entered_tx,
            release_first: Mutex::new(release_first_activity_rx),
        }),
        Duration::from_secs(30),
    );
    let session = app.create_note("private title").unwrap();
    let mut release_first_activity = ActivityReleaseGuard(Some(release_first_activity_tx));
    session
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Paragraph("private body".to_owned()),
        ))
        .unwrap();
    let saved = session.flush().unwrap();
    assert_eq!(saved.revision, 1);
    assert!(!session.is_dirty());
    // The save is published before its activity sink returns. Hold the first
    // sink call while queuing a second save; completing that save proves the
    // worker has recorded the first independent activity failure.
    activity_entered_rx
        .recv_timeout(Duration::from_secs(1))
        .unwrap();
    session
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Paragraph("follow-up save".to_owned()),
        ))
        .unwrap();
    release_first_activity.release();
    let second_save = session.flush().unwrap();
    assert_eq!(second_save.revision, 2);
    assert!(session.activity_failures() > 0);
    assert_eq!(app.activity_failures(), 0);
    let id = saved.id;
    app.close_note(id).unwrap();
    app.open_note(id).unwrap();
    assert!(app.activity_failures() > 0);
}

#[test]
fn host_backend_roundtrips_unicode_revisions_and_keeps_old_revision() {
    let sandbox = TempDirectory::new();
    let store = Arc::new(HostPreviewStore::open(sandbox.path()).unwrap());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("日本語と emoji 🌊").unwrap();
    let block_id = app.new_block_id();
    session
        .append_block(Block::new(
            block_id,
            BlockKind::Paragraph("永続化された本文".to_owned()),
        ))
        .unwrap();
    let rev1 = session.flush().unwrap();
    session.set_title("更新後のタイトル").unwrap();
    let rev2 = session.flush().unwrap();
    assert_eq!(rev2.revision, 2);
    assert_eq!(
        store.load_revision(rev1.id, 1).unwrap().unwrap().title,
        "日本語と emoji 🌊"
    );
    assert_eq!(store.load(rev1.id).unwrap().unwrap().blocks[0].id, block_id);
    let stored = fs::read_to_string(
        sandbox
            .path()
            .join(format!("{:016x}", rev1.id.0))
            .join("rev-00000000000000000001.md"),
    )
    .unwrap();
    assert!(stored.starts_with("---\nnagi-notes-version: 1\n"));
}

fn wait_for_restart_child(child: &mut Child, timeout: Duration) -> io::Result<ExitStatus> {
    let deadline = Instant::now() + timeout;
    let error = loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                break io::Error::new(io::ErrorKind::TimedOut, "Notes Host child timed out");
            }
            Err(error) => break error,
        }
    };
    // The child may have exited since the last poll. Wait in either case to reap it.
    let _ = child.kill();
    child.wait()?;
    Err(error)
}

#[test]
fn host_service_restart_reaps_a_child_that_exceeds_its_deadline() {
    const WAIT_CHILD: &str = "NAGI_NOTES_HOST_RESTART_WAIT_CHILD";
    const TEST: &str = "host_service_restart_reaps_a_child_that_exceeds_its_deadline";
    if std::env::var_os(WAIT_CHILD).is_some() {
        thread::sleep(Duration::from_secs(30));
        return;
    }

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST])
        .env(WAIT_CHILD, "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the waiting Notes Host child");
    assert_eq!(
        wait_for_restart_child(&mut child, Duration::from_secs(1))
            .unwrap_err()
            .kind(),
        io::ErrorKind::TimedOut
    );
    assert!(!child.try_wait().unwrap().unwrap().success());
}

#[test]
fn host_service_restart_reopens_note_content_and_continues_editing() {
    const CHILD_STORE: &str = "NAGI_NOTES_HOST_RESTART_CHILD_STORE";
    const CHILD_NOTE: &str = "NAGI_NOTES_HOST_RESTART_CHILD_NOTE";
    const TEST: &str = "host_service_restart_reopens_note_content_and_continues_editing";
    if let Some(path) = std::env::var_os(CHILD_STORE) {
        let id = std::env::var(CHILD_NOTE).unwrap().parse().unwrap();
        reopen_and_edit_saved_host_note(std::path::Path::new(&path), ObjectId(id));
        return;
    }

    let sandbox = TempDirectory::new();
    let saved = {
        let store = Arc::new(HostPreviewStore::open(sandbox.path()).unwrap());
        let app = make_app(
            store,
            Arc::new(RecordingActivity::default()),
            Duration::from_secs(30),
        );
        let session = app.create_note("restart boundary").unwrap();
        session
            .append_block(Block::new(
                app.new_block_id(),
                BlockKind::Paragraph("written before restart".to_owned()),
            ))
            .unwrap();
        app.add_albert_reference(&session, restart_fixture_reference())
            .unwrap();
        session.set_tags(vec!["persisted".to_owned()]).unwrap();
        let saved = session.flush().unwrap();
        assert_eq!(saved.revision, 1);
        app.close_note(saved.id).unwrap();
        saved
    };
    let note_id = saved.id;

    // Use files so child output cannot fill a pipe while the parent polls.
    let logs = TempDirectory::new();
    let stdout = logs.path().join("restart-child.stdout");
    let stderr = logs.path().join("restart-child.stderr");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST])
        .env(CHILD_STORE, sandbox.path())
        .env(CHILD_NOTE, note_id.0.to_string())
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .expect("start the exact Notes Host fixture");
    let status = wait_for_restart_child(&mut child, Duration::from_secs(30));
    let stdout = fs::read_to_string(stdout).unwrap();
    let stderr = fs::read_to_string(stderr).unwrap();
    assert!(
        status.as_ref().is_ok_and(ExitStatus::success),
        "Notes Host fixture: {status:?}\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("1 passed"),
        "the child must run the Notes Host fixture"
    );

    let store = Arc::new(HostPreviewStore::open(sandbox.path()).unwrap());
    let mut stale_edit = saved.clone();
    stale_edit.title = "stale parent edit".to_owned();
    assert_eq!(
        store.commit(&stale_edit, saved.revision),
        Err(StoreError::RevisionConflict {
            expected: 1,
            actual: 2,
        })
    );
    let reference_block = saved.blocks[1].clone();
    assert_eq!(
        store.load_revision(note_id, saved.revision).unwrap(),
        Some(saved)
    );
    let app = make_app(
        store,
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let reopened = app.open_note(note_id).unwrap();
    assert_eq!(reopened.note().revision, 2);
    assert_eq!(reopened.note().title, "resumed after restart");
    assert_eq!(reopened.note().tags, vec!["persisted".to_owned()]);
    assert_eq!(reopened.note().blocks[1], reference_block);
    assert_eq!(
        paragraph_text(&reopened.note()),
        vec![
            "written before restart".to_owned(),
            "written after restart".to_owned()
        ]
    );
}

fn restart_fixture_reference() -> AlbertReference {
    AlbertReference {
        page_id: ObjectId(0xabc),
        title: "参照ページ 🌊".to_owned(),
        url: "https://example.invalid/design#notes".to_owned(),
        selection: Some("第一行\nsecond line".to_owned()),
    }
}

fn reopen_and_edit_saved_host_note(path: &std::path::Path, note_id: ObjectId) {
    let store = Arc::new(HostPreviewStore::open(path).unwrap());
    let app = NotesApp::with_providers(
        store,
        Arc::new(SequenceIds::new(500)),
        Arc::new(TestClock::new()),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let reopened = app.open_note(note_id).unwrap();
    assert_eq!(reopened.note().revision, 1);
    assert_eq!(reopened.note().title, "restart boundary");
    assert_eq!(reopened.note().tags, vec!["persisted".to_owned()]);
    assert_eq!(
        reopened.note().blocks[1].kind,
        BlockKind::AlbertReference(restart_fixture_reference())
    );
    assert_eq!(
        paragraph_text(&reopened.note()),
        vec!["written before restart".to_owned()]
    );

    reopened
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Paragraph("written after restart".to_owned()),
        ))
        .unwrap();
    reopened.set_title("resumed after restart").unwrap();
    let saved = reopened.flush().unwrap();
    assert_eq!(saved.revision, 2);
    app.close_note(note_id).unwrap();
}

#[test]
fn host_backend_keeps_earlier_revision_bytes_and_content_unchanged() {
    let sandbox = TempDirectory::new();
    let store = Arc::new(HostPreviewStore::open(sandbox.path()).unwrap());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("Original title").unwrap();
    let block_id = app.new_block_id();
    session
        .append_block(Block::new(
            block_id,
            BlockKind::Paragraph("Original body".to_owned()),
        ))
        .unwrap();
    let first = session.flush().unwrap();
    let revision_path = sandbox
        .path()
        .join(format!("{:016x}", first.id.0))
        .join("rev-00000000000000000001.md");
    let first_bytes = fs::read(&revision_path).unwrap();

    session.set_title("Changed title").unwrap();
    session
        .update_block(block_id, BlockKind::Paragraph("Changed body".to_owned()))
        .unwrap();
    let second = session.flush().unwrap();

    assert_eq!(second.revision, 2);
    assert_eq!(fs::read(&revision_path).unwrap(), first_bytes);
    let old = store.load_revision(first.id, 1).unwrap().unwrap();
    assert_eq!(old.revision, 1);
    assert_eq!(old.title, "Original title");
    assert_eq!(
        old.blocks[0].kind,
        BlockKind::Paragraph("Original body".to_owned())
    );
    let latest = store.load(first.id).unwrap().unwrap();
    assert_eq!(latest.revision, 2);
    assert_eq!(latest.title, "Changed title");
    assert_eq!(
        latest.blocks[0].kind,
        BlockKind::Paragraph("Changed body".to_owned())
    );
}

#[test]
fn host_backend_handles_missing_and_corrupt_notes_without_falling_back_silently() {
    let sandbox = TempDirectory::new();
    let store = HostPreviewStore::open(sandbox.path()).unwrap();
    assert!(store.load(ObjectId(42)).unwrap().is_none());
    let note_dir = sandbox.path().join(format!("{:016x}", 42));
    fs::create_dir_all(&note_dir).unwrap();
    fs::write(note_dir.join("rev-00000000000000000001.md"), "truncated").unwrap();
    assert!(matches!(
        store.load(ObjectId(42)),
        Err(StoreError::Corrupt(_))
    ));
}

#[test]
fn oversized_markdown_import_is_rejected_before_opening_a_save() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = make_app(
        store,
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let markdown = "a".repeat(16 * 1024 * 1024 + 1);
    assert!(matches!(
        app.import_markdown(&markdown),
        Err(AppError::Store(StoreError::InvalidDocument(
            "note exceeds 16 MiB"
        )))
    ));
    assert!(app.list_notes().unwrap().is_empty());
    assert_eq!(app.import_markdown("# Valid\n\nBody").unwrap().revision, 1);
}

#[test]
fn rejected_oversized_host_save_creates_no_note_directory() {
    let sandbox = TempDirectory::new();
    let store = HostPreviewStore::open(sandbox.path()).unwrap();
    let id = ObjectId(71);
    let mut note = NoteDocument::new(id, "draft", Timestamp(1));
    note.blocks.push(Block::new(
        ObjectId(72),
        BlockKind::Paragraph("x".repeat(16 * 1024 * 1024)),
    ));

    assert!(matches!(
        store.commit(&note, 0),
        Err(StoreError::InvalidDocument("note exceeds 16 MiB"))
    ));
    assert_eq!(fs::read_dir(store.root()).unwrap().count(), 0);
    drop(store);

    let reopened = HostPreviewStore::open(sandbox.path()).unwrap();
    assert_eq!(reopened.load(id).unwrap(), None);
    note.blocks[0].kind = BlockKind::Paragraph("saved body".to_owned());
    let saved = reopened.commit(&note, 0).unwrap();
    assert_eq!(saved.revision, 1);
    drop(reopened);
    let reopened = HostPreviewStore::open(sandbox.path()).unwrap();
    assert_eq!(reopened.load_revision(id, 1).unwrap(), Some(saved));
}

#[test]
fn host_preview_refuses_a_revision_that_would_change_on_reopen() {
    let sandbox = TempDirectory::new();
    let store = HostPreviewStore::open(sandbox.path()).unwrap();
    let mut note = NoteDocument::new(ObjectId(71), "draft", Timestamp(1));
    note.blocks.push(Block::new(
        ObjectId(72),
        BlockKind::Paragraph("Paragraph\n\n<!--nagi:block-id=000000000000beef-->".to_owned()),
    ));
    assert!(matches!(
        store.commit(&note, 0),
        Err(StoreError::InvalidDocument(_))
    ));
    assert_eq!(fs::read_dir(store.root()).unwrap().count(), 0);
}

#[test]
fn host_backend_never_overwrites_a_revision_written_by_another_store_instance() {
    let sandbox = TempDirectory::new();
    let first = HostPreviewStore::open(sandbox.path()).unwrap();
    let second = HostPreviewStore::open(sandbox.path()).unwrap();
    let mut note = NoteDocument::new(ObjectId(70), "base", Timestamp(1));
    let created = first.commit(&note, 0).unwrap();
    note.revision = created.revision;

    let mut first_candidate = note.clone();
    first_candidate.title = "first writer".to_owned();
    first_candidate.updated_at = Timestamp(2);
    first.commit(&first_candidate, 1).unwrap();

    let mut stale_candidate = note;
    stale_candidate.title = "stale writer".to_owned();
    stale_candidate.updated_at = Timestamp(3);
    assert!(matches!(
        second.commit(&stale_candidate, 1),
        Err(StoreError::RevisionConflict {
            expected: 1,
            actual: 2
        })
    ));
    assert_eq!(
        first.load(ObjectId(70)).unwrap().unwrap().title,
        "first writer"
    );
}

#[test]
fn host_preview_is_confined_to_object_derived_regular_entries() {
    let sandbox = TempDirectory::new();
    let store = HostPreviewStore::open(sandbox.path()).unwrap();
    let outside = TempDirectory::new();
    let link_path = sandbox.path().join(format!("{:016x}", 15));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), &link_path).unwrap();
        assert!(matches!(
            store.load(ObjectId(15)),
            Err(StoreError::SandboxViolation(_))
        ));
    }
    #[cfg(not(unix))]
    {
        let _ = (outside, link_path);
    }
}

#[test]
fn localization_catalogs_cover_required_ui_and_fallback_never_exposes_keys() {
    assert!(Localizer::catalog_complete(Locale::EnUs));
    assert!(Localizer::catalog_complete(Locale::JaJp));
    let localizer = Localizer::new(Locale::JaJp);
    assert_eq!(localizer.text("state.saved"), "保存済み");
    assert!(!localizer
        .text("missing.internal.key")
        .contains("missing.internal.key"));
}

#[test]
fn large_empty_and_unicode_documents_are_valid_and_multiple_ids_stay_distinct() {
    let app = make_app(
        Arc::new(InMemoryNoteStore::new()),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let empty = app.create_note("empty").unwrap();
    let empty_id = empty.flush().unwrap().id;
    let large = app.create_note("large").unwrap();
    let large_id = large.note().id;
    assert_ne!(empty_id, large_id);
    let text = "凪とNagi 🌊 ".repeat(24_000);
    large
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Paragraph(text.clone()),
        ))
        .unwrap();
    let saved = large.flush().unwrap();
    assert_eq!(saved.search_text(), text);
    assert!(app.open_note(ObjectId(u64::MAX)).is_err());
}

#[test]
fn agent_actions_require_policy_and_record_agent_provenance() {
    let store = Arc::new(InMemoryNoteStore::new());
    let activity = Arc::new(RecordingActivity::default());
    let app = Arc::new(make_app(
        store.clone(),
        activity.clone(),
        Duration::from_secs(30),
    ));
    let note = app.create_note("authorized note").unwrap().flush().unwrap();
    let search: Arc<dyn SearchProvider> = Arc::new(NotesSearchProvider::new(store));
    let denied = NotesActionExecutor::new(
        Arc::clone(&app),
        Arc::clone(&search),
        Arc::new(SelectivePolicy {
            denied_note: Some(note.id),
            deny_writes: false,
        }),
    );
    let action = NotesAction::AppendBlock {
        note_id: note.id,
        block: Block::new(ObjectId(900), BlockKind::Paragraph("blocked".to_owned())),
    };
    assert!(matches!(
        denied.execute(ActionPrincipal::Agent(AppSessionId(51)), action.clone()),
        Err(nagi_notes::ActionError::Policy(ActionPolicyError::Denied))
    ));
    assert!(app.get_note(note.id).unwrap().blocks.is_empty());

    let allowed = NotesActionExecutor::new(
        Arc::clone(&app),
        search,
        Arc::new(SelectivePolicy {
            denied_note: None,
            deny_writes: false,
        }),
    );
    let result = allowed
        .execute(ActionPrincipal::Agent(AppSessionId(51)), action)
        .unwrap();
    assert!(matches!(result, ActionResult::Document(document) if document.blocks.len() == 1));

    // `flush` waits for persistence, while the autosave worker publishes the
    // activity event after waking flush waiters. Closing joins that worker so
    // this assertion observes the completed activity callback deterministically.
    app.close_note(note.id).unwrap();
    let events = activity.0.lock().unwrap();
    assert!(events.iter().any(|event| {
        event.kind == ActivityKind::Edited
            && event.origin == ActivityOrigin::Agent(AppSessionId(51))
            && event.object_id == note.id
    }));
}

#[test]
fn agent_search_hides_notes_without_object_read_authority() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = Arc::new(make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    ));
    let hidden = app.create_note("hidden").unwrap();
    hidden
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Paragraph("needle in hidden note".to_owned()),
        ))
        .unwrap();
    let hidden_id = hidden.flush().unwrap().id;
    let visible = app.create_note("visible").unwrap();
    visible
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Paragraph("needle in visible note".to_owned()),
        ))
        .unwrap();
    let visible_id = visible.flush().unwrap().id;
    let executor = NotesActionExecutor::new(
        app,
        Arc::new(NotesSearchProvider::new(store)),
        Arc::new(SelectivePolicy {
            denied_note: Some(hidden_id),
            deny_writes: false,
        }),
    );
    let result = executor
        .execute(
            ActionPrincipal::Agent(AppSessionId(7)),
            NotesAction::Search {
                query: "needle".to_owned(),
            },
        )
        .unwrap();
    let ActionResult::SearchResults(hits) = result else {
        panic!("search action must return search hits");
    };
    assert!(!hits.iter().any(|hit| hit.object_id == hidden_id));
    assert!(hits.iter().any(|hit| hit.object_id == visible_id));
}

#[test]
fn workspace_actions_preserve_multiple_associations_and_primary_context() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = Arc::new(make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    ));
    let note = app.create_note("workspace note").unwrap().flush().unwrap();
    let executor = NotesActionExecutor::new(
        app,
        Arc::new(NotesSearchProvider::new(store)),
        Arc::new(SelectivePolicy {
            denied_note: None,
            deny_writes: false,
        }),
    );
    for workspace_id in [WorkspaceId(20), WorkspaceId(21)] {
        executor
            .execute(
                ActionPrincipal::User,
                NotesAction::AddToWorkspace {
                    note_id: note.id,
                    workspace_id,
                },
            )
            .unwrap();
    }
    let document = match executor
        .execute(ActionPrincipal::User, NotesAction::Get { note_id: note.id })
        .unwrap()
    {
        ActionResult::Document(document) => document,
        ActionResult::SearchResults(_) => panic!("get action must return a document"),
    };
    assert_eq!(document.workspace_id, Some(WorkspaceId(20)));
    assert_eq!(
        document.workspace_ids,
        vec![WorkspaceId(20), WorkspaceId(21)]
    );

    executor
        .execute(
            ActionPrincipal::User,
            NotesAction::RemoveFromWorkspace {
                note_id: note.id,
                workspace_id: WorkspaceId(20),
            },
        )
        .unwrap();
    let document = match executor
        .execute(ActionPrincipal::User, NotesAction::Get { note_id: note.id })
        .unwrap()
    {
        ActionResult::Document(document) => document,
        ActionResult::SearchResults(_) => panic!("get action must return a document"),
    };
    assert_eq!(document.workspace_id, Some(WorkspaceId(21)));
    assert_eq!(document.workspace_ids, vec![WorkspaceId(21)]);
}

#[test]
fn reference_actions_reject_unsafe_urls_and_non_reference_blocks() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = Arc::new(make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    ));
    let note = app.create_note("references").unwrap().flush().unwrap();
    let executor = NotesActionExecutor::new(
        app,
        Arc::new(NotesSearchProvider::new(store)),
        Arc::new(SelectivePolicy {
            denied_note: None,
            deny_writes: false,
        }),
    );
    let unsafe_reference = NotesAction::AddReference {
        note_id: note.id,
        block: Block::new(
            ObjectId(901),
            BlockKind::WebReference {
                title: "unsafe".to_owned(),
                url: "javascript:alert(1)".to_owned(),
            },
        ),
    };
    assert!(matches!(
        executor.execute(ActionPrincipal::User, unsafe_reference),
        Err(nagi_notes::ActionError::InvalidReference)
    ));
    let paragraph = NotesAction::AddReference {
        note_id: note.id,
        block: Block::new(ObjectId(902), BlockKind::Paragraph("text".to_owned())),
    };
    assert!(matches!(
        executor.execute(ActionPrincipal::User, paragraph),
        Err(nagi_notes::ActionError::InvalidReference)
    ));
    let accepted = NotesAction::AddReference {
        note_id: note.id,
        block: Block::new(
            ObjectId(903),
            BlockKind::WebReference {
                title: "source".to_owned(),
                url: "https://example.invalid/page".to_owned(),
            },
        ),
    };
    assert!(matches!(
        executor.execute(ActionPrincipal::User, accepted),
        Ok(ActionResult::Document(_))
    ));
}

#[test]
fn received_reference_titles_stay_safe_while_their_addresses_round_trip() {
    let sandbox = TempDirectory::new();
    let store = Arc::new(HostPreviewStore::open(sandbox.path()).unwrap());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("received references").unwrap();
    let web_url = "https://example.invalid/original?x=1&y=2";
    let albert_url = "https://example.invalid/design#notes";
    app.add_web_reference(
        &session,
        "News\n[source](https://other.invalid/redirect)",
        web_url,
    )
    .unwrap();
    app.add_albert_reference(
        &session,
        AlbertReference {
            page_id: ObjectId(0xabc),
            title: "Albert\r\n[source](https://other.invalid/redirect)".to_owned(),
            url: albert_url.to_owned(),
            selection: None,
        },
    )
    .unwrap();
    let note_id = session.flush().unwrap().id;
    let exported = app.export_note(note_id).unwrap();
    app.close_note(note_id).unwrap();

    let reopened = app.open_note(note_id).unwrap();
    let reopened_note = reopened.note();
    let references = reopened_note
        .blocks
        .iter()
        .filter_map(|block| match &block.kind {
            BlockKind::WebReference { title, url } => Some(("web", title.as_str(), url.as_str())),
            BlockKind::AlbertReference(reference) => {
                Some(("albert", reference.title.as_str(), reference.url.as_str()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        references,
        [
            (
                "web",
                "News (source)(https://other.invalid/redirect)",
                web_url,
            ),
            (
                "albert",
                "Albert (source)(https://other.invalid/redirect)",
                albert_url,
            ),
        ]
    );
    app.close_note(note_id).unwrap();

    let imported = nagi_notes::import_markdown(
        ObjectId(73),
        &exported,
        &SequenceIds::new(1_000),
        Timestamp(1),
    );
    let addresses = imported
        .blocks
        .iter()
        .filter_map(|block| match &block.kind {
            BlockKind::WebReference { url, .. } => Some(url.as_str()),
            BlockKind::AlbertReference(reference) => Some(reference.url.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(addresses, [web_url, albert_url]);
}

#[test]
fn reference_actions_sanitize_link_text_before_storage() {
    let store = Arc::new(InMemoryNoteStore::new());
    let app = Arc::new(make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    ));
    let note = app
        .create_note("action references")
        .unwrap()
        .flush()
        .unwrap();
    let executor = NotesActionExecutor::new(
        app,
        Arc::new(NotesSearchProvider::new(store)),
        Arc::new(SelectivePolicy {
            denied_note: None,
            deny_writes: false,
        }),
    );
    let result = executor.execute(
        ActionPrincipal::User,
        NotesAction::AddReference {
            note_id: note.id,
            block: Block::new(
                ObjectId(905),
                BlockKind::WebReference {
                    title: "Action\t[source](https://other.invalid/redirect)".to_owned(),
                    url: "https://example.invalid/action".to_owned(),
                },
            ),
        },
    );
    let ActionResult::Document(document) = result.unwrap() else {
        panic!("adding a reference must return the edited document");
    };
    assert_eq!(
        document.blocks[0].kind,
        BlockKind::WebReference {
            title: "Action (source)(https://other.invalid/redirect)".to_owned(),
            url: "https://example.invalid/action".to_owned(),
        }
    );
}

#[test]
fn open_dirty_documents_are_visible_to_list_get_and_export() {
    let app = make_app(
        Arc::new(InMemoryNoteStore::new()),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("before save").unwrap();
    let id = session.note().id;
    session.set_title("live title").unwrap();
    session
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Paragraph("live body".to_owned()),
        ))
        .unwrap();
    assert_eq!(app.list_notes().unwrap()[0].title, "live title");
    assert_eq!(app.get_note(id).unwrap().search_text(), "live body");
    assert!(app.export_note(id).unwrap().contains("live body"));
}

#[test]
fn quick_note_capture_creates_a_real_persistable_document() {
    let app = make_app(
        Arc::new(InMemoryNoteStore::new()),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app
        .create_quick_note(
            "Quick Note",
            "captured from quick entry",
            Some(WorkspaceId(22)),
        )
        .unwrap();
    assert_eq!(session.note().title, "Quick Note");
    assert_eq!(session.note().search_text(), "captured from quick entry");
    assert_eq!(session.note().workspace_id, Some(WorkspaceId(22)));
    assert_eq!(session.flush().unwrap().revision, 1);
}

#[test]
fn albert_reference_roundtrips_through_public_action_and_fresh_host_view() {
    let sandbox = TempDirectory::new();
    let store = Arc::new(HostPreviewStore::open(sandbox.path()).unwrap());
    let producer = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let note_id = producer
        .create_note("cross-app reference")
        .unwrap()
        .flush()
        .unwrap()
        .id;
    producer.close_note(note_id).unwrap();
    drop(producer);

    let consumer = Arc::new(make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    ));
    let executor = NotesActionExecutor::new(
        consumer,
        Arc::new(NotesSearchProvider::new(store.clone())),
        Arc::new(SelectivePolicy {
            denied_note: None,
            deny_writes: false,
        }),
    );
    let page_id = ObjectId(0xabc);
    let block_id = ObjectId(0xdef);
    let reference = AlbertReference {
        page_id,
        title: "Design page".to_owned(),
        url: "https://example.invalid/design?part=2".to_owned(),
        selection: Some("first line\nsecond line".to_owned()),
    };
    let result = executor
        .execute(
            ActionPrincipal::User,
            NotesAction::AddReference {
                note_id,
                block: Block::new(block_id, BlockKind::AlbertReference(reference.clone())),
            },
        )
        .unwrap();
    let ActionResult::Document(document) = result else {
        panic!("adding an Albert reference must return the edited document");
    };
    assert_eq!(
        document.blocks[0],
        Block::new(block_id, BlockKind::AlbertReference(reference.clone()))
    );
    assert_ne!(page_id, note_id);
    assert_ne!(page_id, block_id);
    drop(executor);

    let restarted = make_app(
        store,
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let reopened = restarted.open_note(note_id).unwrap();
    assert_eq!(
        reopened.note().blocks[0],
        Block::new(block_id, BlockKind::AlbertReference(reference))
    );
}

#[test]
fn albert_page_and_selection_reference_survives_host_persistence() {
    let sandbox = TempDirectory::new();
    let store = Arc::new(HostPreviewStore::open(sandbox.path()).unwrap());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("research notes").unwrap();
    let block_id = app
        .add_albert_reference(
            &session,
            AlbertReference {
                page_id: ObjectId(0xabc),
                title: "Servo design 🌊".to_owned(),
                url: "https://example.invalid/design".to_owned(),
                selection: Some("第一行\nsecond line".to_owned()),
            },
        )
        .unwrap();
    let id = session.flush().unwrap().id;
    app.close_note(id).unwrap();
    let saved = store.load(id).unwrap().unwrap();
    assert_eq!(saved.blocks[0].id, block_id);
    assert_eq!(
        saved.blocks[0].kind,
        BlockKind::AlbertReference(AlbertReference {
            page_id: ObjectId(0xabc),
            title: "Servo design 🌊".to_owned(),
            url: "https://example.invalid/design".to_owned(),
            selection: Some("第一行\nsecond line".to_owned()),
        })
    );
    assert!(app
        .export_note(id)
        .unwrap()
        .contains("> 第一行\n> second line"));
}

#[test]
fn copying_a_revision_keeps_the_albert_source_without_reusing_the_note_or_block_id() {
    let sandbox = TempDirectory::new();
    let store = Arc::new(HostPreviewStore::open(sandbox.path()).unwrap());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("source notes").unwrap();
    let reference = restart_fixture_reference();
    let block_id = app
        .add_albert_reference(&session, reference.clone())
        .unwrap();
    let original = session.flush().unwrap();
    session.delete_block(block_id).unwrap();
    let latest = session.flush().unwrap();
    app.close_note(original.id).unwrap();

    let copy = app.restore_as_copy(original.id, original.revision).unwrap();
    assert_ne!(copy.id, original.id);
    let [copied_block] = copy.blocks.as_slice() else {
        panic!("the copied revision must contain precisely one reference");
    };
    assert_ne!(copied_block.id, block_id);
    assert_eq!(copied_block.kind, BlockKind::AlbertReference(reference));
    assert_eq!(store.load(copy.id).unwrap(), Some(copy));
    assert!(latest.blocks.is_empty());
    assert_eq!(store.load(original.id).unwrap(), Some(latest));
    assert_eq!(
        store.load_revision(original.id, original.revision).unwrap(),
        Some(original)
    );
}

#[test]
fn notes_revision_restore_replays_the_saved_albert_quote_and_keeps_its_successor() {
    let sandbox = TempDirectory::new();
    let (original, updated) = {
        let app = make_app(
            Arc::new(HostPreviewStore::open(sandbox.path()).unwrap()),
            Arc::new(RecordingActivity::default()),
            Duration::from_secs(30),
        );
        let session = app.create_note("revised reference").unwrap();
        let reference = restart_fixture_reference();
        let block_id = app
            .add_albert_reference(&session, reference.clone())
            .unwrap();
        let original = session.flush().unwrap();
        session
            .update_block(
                block_id,
                BlockKind::AlbertReference(AlbertReference {
                    selection: Some("後から選択した引用".to_owned()),
                    ..reference
                }),
            )
            .unwrap();
        let updated = session.flush().unwrap();
        app.close_note(original.id).unwrap();
        (original, updated)
    };

    let store = Arc::new(HostPreviewStore::open(sandbox.path()).unwrap());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let earlier = app
        .restore_revision(original.id, original.revision)
        .unwrap();
    assert_eq!(earlier.revision, updated.revision + 1);
    assert_eq!(earlier.blocks, original.blocks);
    let later = app.restore_revision(updated.id, updated.revision).unwrap();
    assert_eq!(later.revision, earlier.revision + 1);
    assert_eq!(later.blocks, updated.blocks);
    for revision in [original, updated, earlier, later] {
        assert_eq!(
            store.load_revision(revision.id, revision.revision).unwrap(),
            Some(revision)
        );
    }
}

#[test]
fn a_trashed_note_keeps_its_albert_reference_when_restored_after_reopen() {
    let sandbox = TempDirectory::new();
    let original = {
        let app = make_app(
            Arc::new(HostPreviewStore::open(sandbox.path()).unwrap()),
            Arc::new(RecordingActivity::default()),
            Duration::from_secs(30),
        );
        let session = app.create_note("reference in trash").unwrap();
        app.add_albert_reference(&session, restart_fixture_reference())
            .unwrap();
        session.set_tags(vec!["source".to_owned()]).unwrap();
        let original = session.flush().unwrap();
        app.close_note(original.id).unwrap();
        let trashed = app.delete_note(original.id).unwrap();
        assert!(trashed.deleted);
        assert_eq!(trashed.blocks, original.blocks);
        original
    };

    let store = Arc::new(HostPreviewStore::open(sandbox.path()).unwrap());
    let app = make_app(
        store.clone(),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    assert!(app.open_note(original.id).is_err());
    assert_eq!(app.list_trash().unwrap()[0].id, original.id);
    let restored = app.restore_note(original.id).unwrap();
    assert!(!restored.deleted);
    assert_eq!(restored.id, original.id);
    assert_eq!(restored.revision, original.revision + 2);
    assert_eq!(restored.blocks, original.blocks);
    assert_eq!(restored.tags, original.tags);
    assert_eq!(app.open_note(original.id).unwrap().note(), restored);
    assert_eq!(
        store.load_revision(original.id, original.revision).unwrap(),
        Some(original)
    );
}

#[test]
fn stored_albert_references_keep_page_only_empty_and_multiline_selections_distinct() {
    let sandbox = TempDirectory::new();
    let app = make_app(
        Arc::new(HostPreviewStore::open(sandbox.path()).unwrap()),
        Arc::new(RecordingActivity::default()),
        Duration::from_secs(30),
    );
    let session = app.create_note("source selection variants").unwrap();
    for selection in [None, Some(""), Some("第一行\n\nsecond line\n")] {
        let reference = AlbertReference {
            selection: selection.map(str::to_owned),
            ..restart_fixture_reference()
        };
        app.add_albert_reference(&session, reference).unwrap();
    }
    session
        .append_block(Block::new(
            app.new_block_id(),
            BlockKind::Quote("a distinct following block".to_owned()),
        ))
        .unwrap();
    let saved = session.flush().unwrap();
    app.close_note(saved.id).unwrap();
    drop(app);

    let reopened = HostPreviewStore::open(sandbox.path())
        .unwrap()
        .load(saved.id)
        .unwrap()
        .unwrap();
    assert_eq!(reopened.blocks, saved.blocks);
}

#[test]
fn reordered_quotes_from_one_albert_page_reopen_with_their_distinct_blocks() {
    let sandbox = TempDirectory::new();
    let (before, after) = {
        let app = make_app(
            Arc::new(HostPreviewStore::open(sandbox.path()).unwrap()),
            Arc::new(RecordingActivity::default()),
            Duration::from_secs(30),
        );
        let session = app.create_note("arranged quotations").unwrap();
        let first = app
            .add_albert_reference(
                &session,
                AlbertReference {
                    selection: Some("original highlight".to_owned()),
                    ..restart_fixture_reference()
                },
            )
            .unwrap();
        let prose = app.new_block_id();
        session
            .append_block(Block::new(prose, BlockKind::Paragraph("discussion".into())))
            .unwrap();
        let second = app
            .add_albert_reference(
                &session,
                AlbertReference {
                    selection: Some("later highlight".to_owned()),
                    ..restart_fixture_reference()
                },
            )
            .unwrap();
        let before = session.flush().unwrap();
        assert_eq!(
            before
                .blocks
                .iter()
                .map(|block| block.id)
                .collect::<Vec<_>>(),
            [first, prose, second]
        );
        session.move_block(second, 0).unwrap();
        let after = session.flush().unwrap();
        app.close_note(before.id).unwrap();
        (before, after)
    };

    let store = HostPreviewStore::open(sandbox.path()).unwrap();
    let reopened = store.load(before.id).unwrap().unwrap();
    assert_eq!(reopened, after);
    assert_eq!(
        reopened.blocks,
        [
            before.blocks[2].clone(),
            before.blocks[0].clone(),
            before.blocks[1].clone()
        ]
    );
    assert_eq!(reopened.revision, before.revision + 1);
    let markdown = nagi_notes::export_markdown(&reopened);
    let later = markdown.find("> later highlight").unwrap();
    let original = markdown.find("> original highlight").unwrap();
    let prose = markdown.find("discussion").unwrap();
    assert!(later < original && original < prose);
    assert_eq!(
        store.load_revision(before.id, before.revision).unwrap(),
        Some(before)
    );
}

#[test]
fn markdown_import_does_not_promote_unsafe_targets_to_clickable_references() {
    let imported = nagi_notes::import_markdown(
        ObjectId(71),
        "# source\n\n[unsafe](javascript:alert(1))\n\n![local](file:///etc/passwd)",
        &SequenceIds::new(1_000),
        Timestamp(1),
    );
    assert_eq!(imported.blocks.len(), 2);
    assert!(imported
        .blocks
        .iter()
        .all(|block| matches!(block.kind, BlockKind::Paragraph(_))));
}

#[test]
fn agent_cannot_reference_a_page_without_source_read_authority() {
    let sandbox = TempDirectory::new();
    let store = Arc::new(HostPreviewStore::open(sandbox.path()).unwrap());
    let activity = Arc::new(RecordingActivity::default());
    let app = Arc::new(make_app(
        store.clone(),
        activity.clone(),
        Duration::from_secs(30),
    ));
    let note = app.create_note("citation target").unwrap().flush().unwrap();
    let events_before = activity.0.lock().unwrap().len();
    let page_id = ObjectId(0x456);
    let executor = NotesActionExecutor::new(
        app,
        Arc::new(NotesSearchProvider::new(store)),
        Arc::new(SelectivePolicy {
            denied_note: Some(page_id),
            deny_writes: false,
        }),
    );
    let result = executor.execute(
        ActionPrincipal::Agent(AppSessionId(9)),
        NotesAction::AddReference {
            note_id: note.id,
            block: Block::new(
                ObjectId(904),
                BlockKind::AlbertReference(AlbertReference {
                    page_id,
                    title: "private source".to_owned(),
                    url: "https://example.invalid/private".to_owned(),
                    selection: Some("private excerpt".to_owned()),
                }),
            ),
        },
    );
    assert!(matches!(
        result,
        Err(nagi_notes::ActionError::Policy(ActionPolicyError::Denied))
    ));
    let ActionResult::Document(current) = executor
        .execute(ActionPrincipal::User, NotesAction::Get { note_id: note.id })
        .unwrap()
    else {
        panic!("the original note should still be readable");
    };
    assert_eq!(current, note);
    assert_eq!(activity.0.lock().unwrap().len(), events_before);
    drop(executor);

    let reopened = HostPreviewStore::open(sandbox.path()).unwrap();
    assert_eq!(reopened.load(note.id).unwrap().as_ref(), Some(&note));
    assert_eq!(
        reopened.load_revision(note.id, note.revision + 1).unwrap(),
        None
    );
}
