//! M24.04: restoring an earlier revision and then the one that was current
//! before it, through the store the product uses. Each restore is a new
//! revision, and the revisions saved before the restores stay as they were.
//!
//! The first test builds the Notes object itself. The ignored one reads a
//! Notes object that a booted Minagi wrote to its Data disk; it is run by
//! tools/linux-boot/run_notes_revision_checks.py, which passes the copied
//! index through environment variables. It works on a copy in memory and
//! writes the result only to the output path it is given.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nagi_model::ObjectId;
use nagi_notes::{
    empty_profile_notes_object, Block, BlockKind, Clock, NoopActivitySink, NoteDocument, NoteStore,
    NotesApp, NotesObjectAccess, NotesObjectIo, ObjectIdSource, ProfileNotesObjectStore,
    StoreError, Timestamp,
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

/// The Notes object in memory. It is never initialized over existing bytes.
struct MemoryObject(Arc<Mutex<Vec<u8>>>);

struct MemoryIo<'a>(&'a mut Vec<u8>);

impl NotesObjectIo for MemoryIo<'_> {
    fn read(&mut self) -> Result<Vec<u8>, StoreError> {
        Ok(self.0.clone())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), StoreError> {
        *self.0 = bytes.to_vec();
        Ok(())
    }

    fn confirm_directory_sync(&mut self) -> Result<(), StoreError> {
        Ok(())
    }

    fn initialize(
        &mut self,
        _empty_index: &[u8],
        _validate: &mut dyn FnMut(&[u8]) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        Err(StoreError::Unavailable)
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

type Bytes = Arc<Mutex<Vec<u8>>>;

fn open(bytes: Vec<u8>) -> (Arc<ProfileNotesObjectStore<MemoryObject>>, NotesApp, Bytes) {
    let object = Arc::new(Mutex::new(bytes));
    let store = Arc::new(ProfileNotesObjectStore::new(MemoryObject(object.clone())));
    let app = NotesApp::with_providers(
        store.clone(),
        Arc::new(Counter(AtomicU64::new(0x7000))),
        // Later than any time a real note carries, so updated_at only grows.
        Arc::new(Counter(AtomicU64::new(u64::MAX / 2))),
        Arc::new(NoopActivitySink),
        Duration::from_secs(30),
    );
    (store, app, object)
}

/// What a restore copies from the revision it restores.
fn content(note: &NoteDocument) -> impl PartialEq + std::fmt::Debug + '_ {
    (
        &note.title,
        &note.blocks,
        &note.workspace_id,
        &note.workspace_ids,
        &note.tags,
        note.deleted,
    )
}

/// Restores `earlier`, then the revision that was current before, and checks
/// both results and every revision saved before the restores. Returns the
/// object's bytes after the two restores.
fn restore_and_return(bytes: Vec<u8>, id: ObjectId, earlier: u64) -> Vec<u8> {
    let (store, app, object) = open(bytes);
    let current = store.load(id).unwrap().expect("the note is saved");
    assert!(!current.deleted, "the note is not in the trash");
    assert!(
        (1..current.revision).contains(&earlier),
        "revision {earlier} is not earlier than {}",
        current.revision
    );
    let saved: Vec<NoteDocument> = (1..=current.revision)
        .map(|revision| store.load_revision(id, revision).unwrap().unwrap())
        .collect();
    let prior = &saved[(earlier - 1) as usize];
    assert_ne!(
        content(prior),
        content(&current),
        "the earlier revision must differ from the current one"
    );

    let restored = app.restore_revision(id, earlier).unwrap();
    assert_eq!(restored.revision, current.revision + 1);
    assert_eq!(content(&restored), content(prior));
    assert_eq!(store.load(id).unwrap().as_ref(), Some(&restored));

    let back = app.restore_revision(id, current.revision).unwrap();
    assert_eq!(back.revision, current.revision + 2);
    assert_eq!(content(&back), content(&current));
    assert_eq!(store.load(id).unwrap().as_ref(), Some(&back));

    for (index, before) in saved.iter().enumerate() {
        let revision = index as u64 + 1;
        assert_eq!(
            store.load_revision(id, revision).unwrap().as_ref(),
            Some(before),
            "revision {revision} changed"
        );
    }
    assert_eq!(
        store.load_revision(id, current.revision + 1).unwrap(),
        Some(restored)
    );

    let after = object.lock().unwrap().clone();
    // A second store instance reads the same history from the bytes alone.
    let (reopened, _, _) = open(after.clone());
    assert_eq!(reopened.load(id).unwrap(), Some(back));
    for (index, before) in saved.iter().enumerate() {
        assert_eq!(
            reopened
                .load_revision(id, index as u64 + 1)
                .unwrap()
                .as_ref(),
            Some(before)
        );
    }
    after
}

fn paragraph(text: &str) -> BlockKind {
    BlockKind::Paragraph(text.to_owned())
}

#[test]
fn restoring_an_earlier_revision_can_be_undone_by_restoring_the_later_one() {
    let (store, app, object) = open(empty_profile_notes_object());
    let session = app.create_note("Weekly plan").unwrap();
    let id = session.note().id;
    let block = ObjectId(0x900);
    session
        .append_block(Block::new(block, paragraph("Review tasks.")))
        .unwrap();
    session.flush().unwrap();
    session
        .update_block(block, paragraph("Review tasks and call the team."))
        .unwrap();
    session.flush().unwrap();
    app.close_note(id).unwrap();
    // Another note's revisions sit in the same object and must stay too.
    let other = app.create_note("Other").unwrap();
    let other_id = other.note().id;
    other.flush().unwrap();
    app.close_note(other_id).unwrap();
    let other_saved = store.load(other_id).unwrap();

    let current = store.load(id).unwrap().unwrap();
    let bytes = object.lock().unwrap().clone();
    let after = restore_and_return(bytes, id, current.revision - 1);

    let (reopened, _, _) = open(after);
    assert_eq!(reopened.load(other_id).unwrap(), other_saved);
    let newest = reopened.load(id).unwrap().unwrap();
    assert_eq!(newest.revision, current.revision + 2);
    assert_eq!(
        newest.blocks,
        vec![Block::new(
            block,
            paragraph("Review tasks and call the team.")
        )]
    );
    let restored = reopened
        .load_revision(id, current.revision + 1)
        .unwrap()
        .unwrap();
    assert_eq!(
        restored.blocks,
        vec![Block::new(block, paragraph("Review tasks."))]
    );
}

#[test]
fn an_unknown_earlier_revision_is_refused_and_changes_nothing() {
    let (_, app, object) = open(empty_profile_notes_object());
    let session = app.create_note("One revision").unwrap();
    let id = session.note().id;
    session.flush().unwrap();
    app.close_note(id).unwrap();
    let before = object.lock().unwrap().clone();
    assert!(app.restore_revision(id, 7).is_err());
    assert_eq!(*object.lock().unwrap(), before);
}

/// Run by run_notes_revision_checks.py with the Notes index copied from a
/// booted Minagi's Data disk.
#[test]
#[ignore = "needs a Notes object copied from a booted Minagi"]
fn guest_written_notes_object_restores_and_returns() {
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let bytes = std::fs::read(env("NAGI_NOTES_GUEST_INDEX")).unwrap();
    let id = u64::from_str_radix(&env("NAGI_NOTES_GUEST_OBJECT_ID"), 16).unwrap();
    let earlier = env("NAGI_NOTES_GUEST_EARLIER_REVISION").parse().unwrap();
    let after = restore_and_return(bytes, ObjectId(id), earlier);
    std::fs::write(env("NAGI_NOTES_RESTORED_INDEX"), after).unwrap();
}
