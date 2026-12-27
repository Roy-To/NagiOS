//! Content that other apps and agents hand to Notes, saved through the store
//! that the product uses. That store refuses a note it cannot read back.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nagi_model::{AppSessionId, ObjectId};
use nagi_notes::{
    export_markdown, import_markdown, ActionError, ActionPolicyError, ActionPrincipal,
    ActionResult, AppError, Block, BlockKind, Clock, NoopActivitySink, NoteDocument, NoteStore,
    NotesAction, NotesActionExecutor, NotesActionKind, NotesActionPolicy, NotesApp,
    NotesObjectAccess, NotesObjectIo, NotesSearchProvider, ObjectIdSource, ProfileNotesObjectStore,
    SessionError, StoreError, Timestamp,
};

struct Counter(AtomicU64);

impl ObjectIdSource for Counter {
    fn next_object_id(&self) -> ObjectId {
        ObjectId(self.0.fetch_add(1, Ordering::Relaxed))
    }
}

impl Clock for Counter {
    fn now(&self) -> Timestamp {
        Timestamp(self.0.fetch_add(1, Ordering::Relaxed))
    }
}

struct AllowAll;

impl NotesActionPolicy for AllowAll {
    fn authorize(
        &self,
        _principal: ActionPrincipal,
        _action: NotesActionKind,
        _object_id: Option<ObjectId>,
    ) -> Result<(), ActionPolicyError> {
        Ok(())
    }
}

#[derive(Default)]
struct MemoryObject(Mutex<Option<Vec<u8>>>);

struct MemoryIo<'a>(&'a mut Option<Vec<u8>>);

impl NotesObjectIo for MemoryIo<'_> {
    fn read(&mut self) -> Result<Vec<u8>, StoreError> {
        self.0.clone().ok_or(StoreError::Unavailable)
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), StoreError> {
        *self.0 = Some(bytes.to_vec());
        Ok(())
    }

    fn confirm_directory_sync(&mut self) -> Result<(), StoreError> {
        Ok(())
    }

    fn initialize(
        &mut self,
        empty_index: &[u8],
        _validate: &mut dyn FnMut(&[u8]) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        self.write(empty_index)
    }
}

impl NotesObjectAccess for MemoryObject {
    fn with_notes_object<R>(
        &self,
        operation: impl FnOnce(&mut dyn NotesObjectIo) -> Result<R, StoreError>,
    ) -> Result<R, StoreError> {
        operation(&mut MemoryIo(&mut self.0.lock().unwrap()))
    }
}

struct Notes {
    store: Arc<dyn NoteStore>,
    app: Arc<NotesApp>,
    executor: NotesActionExecutor,
    note_id: ObjectId,
}

const FIRST_BLOCK: ObjectId = ObjectId(0x500);

impl Notes {
    /// One saved note with one paragraph.
    fn new() -> Self {
        let store = ProfileNotesObjectStore::new(MemoryObject::default());
        store.ensure_initialized().unwrap();
        let store: Arc<dyn NoteStore> = Arc::new(store);
        let app = Arc::new(NotesApp::with_providers(
            store.clone(),
            Arc::new(Counter(AtomicU64::new(100))),
            Arc::new(Counter(AtomicU64::new(10_000))),
            Arc::new(NoopActivitySink),
            Duration::from_secs(30),
        ));
        let session = app.create_note("received").unwrap();
        session
            .append_block(Block::new(FIRST_BLOCK, paragraph("mine")))
            .unwrap();
        let note_id = session.flush().unwrap().id;
        let executor = NotesActionExecutor::new(
            app.clone(),
            Arc::new(NotesSearchProvider::for_app(app.clone())),
            Arc::new(AllowAll),
        );
        Self {
            store,
            app,
            executor,
            note_id,
        }
    }

    fn agent(&self, action: NotesAction) -> Result<NoteDocument, ActionError> {
        let agent = ActionPrincipal::Agent(AppSessionId(7));
        match self.executor.execute(agent, action)? {
            ActionResult::Document(note) => Ok(note),
            ActionResult::SearchResults(_) => panic!("expected a document"),
        }
    }

    fn append(&self, id: u64, kind: BlockKind) -> NotesAction {
        NotesAction::AppendBlock {
            note_id: self.note_id,
            block: Block::new(ObjectId(id), kind),
        }
    }

    fn add_reference(&self, id: u64, kind: BlockKind) -> NotesAction {
        NotesAction::AddReference {
            note_id: self.note_id,
            block: Block::new(ObjectId(id), kind),
        }
    }

    fn stored(&self) -> NoteDocument {
        self.store.load(self.note_id).unwrap().unwrap()
    }
}

fn paragraph(text: &str) -> BlockKind {
    BlockKind::Paragraph(text.to_owned())
}

fn file(label: &str) -> BlockKind {
    BlockKind::FileReference {
        label: label.to_owned(),
        object_id: ObjectId(0x44),
    }
}

fn image(alt: &str) -> BlockKind {
    BlockKind::ImageReference {
        alt: alt.to_owned(),
        target: "nagi-object://0000000000000033".to_owned(),
    }
}

fn is_unstorable<T: std::fmt::Debug>(result: Result<T, ActionError>) -> bool {
    matches!(
        result,
        Err(ActionError::App(AppError::Session(SessionError::SaveFailed(error))))
            if matches!(error.source, StoreError::InvalidDocument(_))
    )
}

#[test]
fn file_and_image_names_that_would_end_the_link_early_are_saved_as_one_safe_line() {
    for (received, kept) in [
        ("a](b", "a)(b"),
        ("copy[1](2).pdf", "copy(1)(2).pdf"),
        ("two\nlines", "two lines"),
        ("two\r\nlines ", "two lines"),
    ] {
        for make in [file, image] {
            let notes = Notes::new();
            notes
                .agent(notes.add_reference(0x900, make(received)))
                .unwrap_or_else(|error| panic!("{received:?}: {error}"));
            let stored = notes.stored();
            assert_eq!(stored.blocks[1].kind, make(kept), "{received:?}");

            let ids = Counter(AtomicU64::new(1));
            let copy = import_markdown(ObjectId(1), &export_markdown(&stored), &ids, Timestamp(1));
            assert_eq!(copy.blocks[1].kind, make(kept), "{received:?}");
        }
    }
}

#[test]
fn file_and_image_names_that_are_already_safe_are_kept_exactly() {
    for name in [
        "",
        "report[1].pdf",
        "[draft] plan.txt",
        "a] (b).txt",
        "two  spaces",
        "見積書［最終］.pdf",
    ] {
        for make in [file, image] {
            let notes = Notes::new();
            notes
                .agent(notes.add_reference(0x900, make(name)))
                .unwrap_or_else(|error| panic!("{name:?}: {error}"));
            assert_eq!(notes.stored().blocks[1].kind, make(name));
        }
    }
}

#[test]
fn refused_content_leaves_the_note_as_it_was_and_later_edits_still_save() {
    // Each of these reads back as something else.
    let unstorable = [
        paragraph("# not a heading"),
        paragraph("one\n\ntwo"),
        BlockKind::Heading {
            level: 2,
            text: "two\nlines".to_owned(),
        },
        BlockKind::ImageReference {
            alt: "picture".to_owned(),
            target: "file:///picture.png".to_owned(),
        },
    ];
    for kind in unstorable {
        let notes = Notes::new();
        let before = notes.stored();
        for action in [
            notes.append(0x900, kind.clone()),
            NotesAction::InsertBlock {
                note_id: notes.note_id,
                index: 0,
                block: Block::new(ObjectId(0x901), kind.clone()),
            },
            NotesAction::UpdateBlock {
                note_id: notes.note_id,
                block_id: FIRST_BLOCK,
                kind: kind.clone(),
            },
        ] {
            let name = action.kind().name();
            assert!(is_unstorable(notes.agent(action)), "{name} {kind:?}");
            let open = notes.app.open_note(notes.note_id).unwrap();
            assert_eq!(open.note(), before, "{name} {kind:?}");
            assert!(!open.is_dirty(), "{name} {kind:?}");
        }

        let saved = notes.agent(notes.append(0x902, paragraph("next"))).unwrap();
        assert_eq!(saved.blocks[1].kind, paragraph("next"));
        assert_eq!(notes.stored(), saved);
        notes.app.close_note(notes.note_id).unwrap();
    }
}

#[test]
fn refused_content_does_not_discard_what_the_user_has_not_saved_yet() {
    let notes = Notes::new();
    let session = notes.app.open_note(notes.note_id).unwrap();
    session
        .update_block(FIRST_BLOCK, paragraph("still typing"))
        .unwrap();

    assert!(is_unstorable(
        notes.agent(notes.append(0x900, paragraph("> not a quote")))
    ));
    assert!(session.is_dirty());
    assert_eq!(notes.stored().blocks[0].kind, paragraph("mine"));

    session.flush().unwrap();
    let stored = notes.stored();
    assert_eq!(stored.blocks.len(), 1);
    assert_eq!(stored.blocks[0].kind, paragraph("still typing"));
}

#[test]
fn a_note_that_was_never_saved_takes_received_content() {
    let notes = Notes::new();
    let session = notes.app.create_note("new").unwrap();
    let note_id = session.note().id;
    assert_eq!(session.note().revision, 0);

    let saved = notes
        .agent(NotesAction::AppendBlock {
            note_id,
            block: Block::new(ObjectId(0x900), paragraph("first")),
        })
        .unwrap();
    assert_eq!(saved.revision, 1);
    assert_eq!(notes.store.load(note_id).unwrap(), Some(saved));
}
