//! Received content at the size limit of one saved note, over the owner
//! channel and the store that the product uses.

use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use nagi_model::ObjectId;

use super::*;
use crate::activity::NoopActivitySink;
use crate::owner_channel::{
    commit_frame_length, dispatch, read_request, write_reply, OwnerChannelNoteStore,
};
use crate::store::{encode_note_record, NotesObjectAccess, NotesObjectIo, ProfileNotesObjectStore};

const RECEIVED: ActivityOrigin = ActivityOrigin::User;
const MINE: ObjectId = ObjectId(0x500);
const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct MemoryObject(Mutex<Vec<u8>>);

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

/// A clock whose reading gains digits each time it is asked.
struct GrowingClock(Mutex<u64>);

impl Clock for GrowingClock {
    fn now(&self) -> Timestamp {
        let mut now = self.0.lock().unwrap();
        *now = now.saturating_mul(1_000);
        Timestamp(*now)
    }
}

/// One saved note with one paragraph, kept by an owner on another thread.
fn saved_note() -> (Arc<dyn NoteStore>, Arc<NoteSession>) {
    let (client, mut server) = UnixStream::pair().unwrap();
    thread::spawn(move || {
        let store = ProfileNotesObjectStore::new(MemoryObject::default());
        store.ensure_initialized().unwrap();
        while let Ok(request) = read_request(&mut server) {
            if write_reply(&mut server, &dispatch(&store, request)).is_err() {
                break;
            }
        }
    });
    let store: Arc<dyn NoteStore> = Arc::new(OwnerChannelNoteStore::new(client).unwrap());
    let mut note = NoteDocument::new(ObjectId(0x77), "limit", Timestamp(1));
    note.blocks.push(Block::new(MINE, paragraph("mine")));
    let session = NoteSession::start(
        note,
        store.clone(),
        Arc::new(GrowingClock(Mutex::new(1))),
        Arc::new(NoopActivitySink),
        Duration::from_secs(30),
        true,
        ActivityOrigin::User,
    )
    .unwrap();
    session.flush().unwrap();
    (store, session)
}

fn paragraph(text: &str) -> BlockKind {
    BlockKind::Paragraph(text.to_owned())
}

fn received(text: String) -> Block {
    Block::new(ObjectId(0x900), BlockKind::Paragraph(text))
}

fn is_too_large(result: Result<(), SessionError>) -> bool {
    matches!(
        result,
        Err(SessionError::SaveFailed(error))
            if matches!(error.source, StoreError::InvalidDocument(_))
    )
}

/// The most plain text that one more paragraph of this note can hold and still
/// be saved at any later time and revision.
fn room(note: &NoteDocument) -> usize {
    let frame = |length| {
        let mut full = note.clone();
        full.blocks.push(received("x".repeat(length)));
        full.revision = u64::MAX;
        full.updated_at = Timestamp(u64::MAX);
        commit_frame_length(encode_note_record(&full).unwrap()).unwrap()
    };
    let guess = LIMIT - 4096;
    let room = guess + LIMIT - frame(guess);
    assert_eq!(frame(room), LIMIT);
    room
}

#[test]
fn received_content_that_just_fits_is_saved() {
    let (_store, session) = saved_note();
    let block = received("x".repeat(room(&session.note())));
    session
        .append_received_block(RECEIVED, block.clone())
        .unwrap();
    // The owner decoded, stored and returned it.
    let saved = session.flush().unwrap();
    assert!(saved.blocks[1] == block);
    assert_eq!(saved.revision, 2);
    assert!(!session.is_dirty());
}

#[test]
fn received_content_over_the_limit_is_refused_and_the_draft_can_still_be_saved() {
    let (store, session) = saved_note();
    let room = room(&session.note());
    session.update_block(MINE, paragraph("typed")).unwrap();
    let draft = session.note();
    // "typed" took one of the bytes that were free.
    let one_too_many = received("x".repeat(room));
    // Within the limit in the store, but not once quoted in a request.
    let quoted = received("\"".repeat(LIMIT / 2));
    assert!(is_too_large(
        session.append_received_block(RECEIVED, one_too_many)
    ));
    assert!(is_too_large(
        session.insert_received_block(RECEIVED, 0, quoted)
    ));
    assert!(session.note() == draft);
    assert!(session.is_dirty());

    let saved = session.flush().unwrap();
    assert_eq!(saved.blocks, [Block::new(MINE, paragraph("typed"))]);
    let small = received("small".to_owned());
    session.append_received_block(RECEIVED, small).unwrap();
    let saved = session.flush().unwrap();
    assert_eq!(saved.blocks.len(), 2);
    assert_eq!(store.load(saved.id).unwrap(), Some(saved));
}

#[test]
fn a_block_cannot_be_replaced_by_received_content_over_the_limit() {
    let (_store, session) = saved_note();
    let before = session.note();
    let refused = session.update_received_block(RECEIVED, MINE, paragraph(&"x".repeat(LIMIT)));
    assert!(is_too_large(refused));
    assert_eq!(session.note(), before);
    assert!(!session.is_dirty());
}

#[test]
fn the_store_keeps_its_own_limit_for_one_note() {
    let mut note = NoteDocument::new(ObjectId(0x77), "limit", Timestamp(1));
    note.revision = 1;
    note.blocks.push(received("x".repeat(LIMIT)));
    assert_eq!(
        encode_note_record(&note),
        Err(StoreError::InvalidDocument("note exceeds 16 MiB"))
    );
}
