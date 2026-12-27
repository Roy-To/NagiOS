//! Notes that change in the storage while the product screen shows them.

use super::layout_tests::{discard, find, note, press, show, LOCALES};
use super::{
    ColorRole, NotesProductView, ProductInputOutcome, ProductStorageState, INPUT_KEY_BACKSPACE,
    INPUT_KEY_DELETE,
};
use crate::owner_channel::{dispatch, read_request, write_reply, OwnerChannelNoteStore};
use crate::{
    BlockKind, InMemoryNoteStore, Locale, NoteDocument, NoteStore, NoteSummary, ObjectId,
    StoreError, Timestamp,
};
use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

const KEY_A: u16 = 30;
const SIZE: (u16, u16) = (320, 200);
/// The keys that start editing the title and the body.
const FIELDS: [u16; 2] = [INPUT_KEY_ENTER, INPUT_KEY_TAB];

fn stored(count: u64) -> Arc<InMemoryNoteStore> {
    let store = Arc::new(InMemoryNoteStore::new());
    for id in 1..=count {
        let mut note = note(id, Some("body"));
        note.title = format!("Note {id}");
        store.commit(&note, 0).unwrap();
    }
    store
}

/// Saves the next revision of a note without the screen knowing.
fn change_elsewhere(store: &InMemoryNoteStore, id: u64, change: impl FnOnce(&mut NoteDocument)) {
    let mut note = store.load(ObjectId(id)).unwrap().unwrap();
    let revision = note.revision;
    change(&mut note);
    store.commit(&note, revision).unwrap();
}

fn rewrite(note: &mut NoteDocument) {
    note.title = "Newer".to_owned();
    note.blocks[0].kind = BlockKind::Paragraph("newer body".to_owned());
    // The newest note comes first, so its place in the list changes as well.
    note.updated_at = Timestamp(100);
}

/// Draws and then presses, as the product loop does.
fn step(view: &mut NotesProductView, code: u16) -> ProductInputOutcome {
    show(view, SIZE);
    press(view, code)
}

fn selected(view: &NotesProductView) -> Option<(u64, u64)> {
    view.selected_document
        .as_ref()
        .map(|note| (note.id.0, note.revision))
}

fn assert_list_matches(view: &NotesProductView, store: &InMemoryNoteStore) {
    assert_eq!(view.notes, store.list(false).unwrap());
    let summary = &view.notes[view.selected_index];
    assert_eq!(selected(view), Some((summary.id.0, summary.revision)));
}

#[test]
fn leaving_a_refused_edit_shows_the_newer_note_which_can_then_be_saved() {
    for field in FIELDS {
        let store = stored(3);
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        step(&mut view, INPUT_KEY_DOWN);
        assert_eq!(selected(&view), Some((2, 1)));
        step(&mut view, field);
        step(&mut view, KEY_A);
        change_elsewhere(&store, 2, rewrite);

        // The typed text stays until the user leaves it, and nothing is overwritten.
        for _ in 0..2 {
            assert_eq!(
                step(&mut view, INPUT_KEY_ENTER),
                ProductInputOutcome::SaveRejected
            );
            assert_eq!(view.refusal, Some(super::Refusal::Unconfirmed));
            let title = view.title_draft.as_deref();
            let body = view.body_draft.as_ref().map(|(_, text)| text.as_str());
            assert!(title == Some("Note 2a") || body == Some("bodya"));
        }
        assert_eq!(store.load(ObjectId(2)).unwrap().unwrap().title, "Newer");

        assert_eq!(discard(&mut view), ProductInputOutcome::Refresh);
        assert!(view.refusal.is_none());
        assert_eq!(selected(&view), Some((2, 2)));
        assert_list_matches(&view, &store);
        let image = show(&mut view, SIZE);
        assert!(find(&image, "Newer", ColorRole::TextPrimary).is_some());

        step(&mut view, field);
        step(&mut view, KEY_A);
        assert_eq!(
            step(&mut view, INPUT_KEY_ENTER),
            ProductInputOutcome::Refresh
        );
        let saved = store.load(ObjectId(2)).unwrap().unwrap();
        assert_eq!(saved.revision, 3);
        let expected = if field == INPUT_KEY_ENTER {
            ("Newera", "newer body")
        } else {
            ("Newer", "newer bodya")
        };
        assert_eq!(
            (saved.title.as_str(), saved.search_text().as_str()),
            expected
        );
    }
}

#[test]
fn a_note_deleted_elsewhere_leaves_the_list_after_a_refused_edit() {
    for (count, left) in [(3, Some((1, 1))), (2, Some((1, 1))), (1, None)] {
        for field in FIELDS {
            let store = stored(count);
            let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
            let id = count.min(2);
            if count == 3 {
                step(&mut view, INPUT_KEY_DOWN);
            }
            step(&mut view, field);
            step(&mut view, KEY_A);
            change_elsewhere(&store, id, |note| note.deleted = true);
            step(&mut view, INPUT_KEY_ENTER);
            discard(&mut view);

            assert!(store.load(ObjectId(id)).unwrap().unwrap().deleted);
            assert_eq!(selected(&view), left, "{count}");
            if left.is_some() {
                assert_list_matches(&view, &store);
            } else {
                assert_eq!(view.storage_state, ProductStorageState::Empty);
                assert!(view.notes.is_empty());
            }
        }
    }
}

#[test]
fn a_refused_deletion_shows_the_newer_note_and_asks_again() {
    for locale in LOCALES {
        let store = stored(3);
        let mut view = NotesProductView::with_store(locale, store.clone());
        step(&mut view, INPUT_KEY_DOWN);
        step(&mut view, INPUT_KEY_DELETE);
        change_elsewhere(&store, 2, rewrite);
        assert_eq!(
            step(&mut view, INPUT_KEY_DELETE),
            ProductInputOutcome::SaveRejected
        );
        let kept = store.load(ObjectId(2)).unwrap().unwrap();
        assert!(!kept.deleted);
        assert_eq!(selected(&view), Some((2, 2)));
        assert_list_matches(&view, &store);

        // The content is new to the user, so one press is not enough.
        step(&mut view, INPUT_KEY_DELETE);
        assert_eq!(store.load(ObjectId(2)).unwrap().unwrap(), kept);
        step(&mut view, INPUT_KEY_DELETE);
        assert!(store.load(ObjectId(2)).unwrap().unwrap().deleted);
        assert_list_matches(&view, &store);
    }
}

#[test]
fn deleting_a_note_that_was_deleted_elsewhere_is_no_failure() {
    let store = stored(3);
    let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
    step(&mut view, INPUT_KEY_DELETE);
    change_elsewhere(&store, 3, |note| {
        note.title = "Newer".to_owned();
        note.deleted = true;
    });
    assert_eq!(
        step(&mut view, INPUT_KEY_DELETE),
        ProductInputOutcome::Refresh
    );
    assert_eq!(view.delete, super::DeleteState::Idle);
    assert_eq!(selected(&view), Some((2, 1)));
    assert_list_matches(&view, &store);
}

#[test]
fn saving_an_unchanged_body_writes_nothing_and_keeps_the_order() {
    let store = stored(3);
    let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
    step(&mut view, INPUT_KEY_DOWN);
    let before = store.list(false).unwrap();
    for keys in [&[][..], &[KEY_A, INPUT_KEY_BACKSPACE][..]] {
        step(&mut view, INPUT_KEY_TAB);
        for key in keys {
            step(&mut view, *key);
        }
        assert_eq!(
            step(&mut view, INPUT_KEY_ENTER),
            ProductInputOutcome::Refresh
        );
        assert!(view.body_draft.is_none() && view.refusal.is_none());
        assert_eq!(store.list(false).unwrap(), before);
        assert_eq!(selected(&view), Some((2, 1)));
    }
}

#[test]
fn undoing_a_refused_change_by_hand_also_shows_the_newer_note() {
    for field in FIELDS {
        let store = stored(2);
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        step(&mut view, field);
        step(&mut view, KEY_A);
        change_elsewhere(&store, 2, rewrite);
        step(&mut view, INPUT_KEY_ENTER);
        step(&mut view, INPUT_KEY_BACKSPACE);
        step(&mut view, INPUT_KEY_ENTER);
        assert_eq!(selected(&view), Some((2, 2)));
        assert_eq!(store.load(ObjectId(2)).unwrap().unwrap().revision, 2);
    }
}

/// Refuses every write, and the list once `list_fails` is set.
struct RefusingStore {
    inner: Arc<InMemoryNoteStore>,
    list_fails: AtomicBool,
}

impl NoteStore for RefusingStore {
    fn list(&self, include_deleted: bool) -> Result<Vec<NoteSummary>, StoreError> {
        if self.list_fails.load(Ordering::SeqCst) {
            return Err(StoreError::Io("list".to_owned()));
        }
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

    fn commit(&self, _: &NoteDocument, _: u64) -> Result<NoteDocument, StoreError> {
        Err(StoreError::Io("full".to_owned()))
    }
}

#[test]
fn a_write_refused_for_another_reason_does_not_read_the_list_again() {
    for field in FIELDS {
        let store = Arc::new(RefusingStore {
            inner: stored(2),
            list_fails: AtomicBool::new(false),
        });
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        store.list_fails.store(true, Ordering::SeqCst);
        step(&mut view, field);
        step(&mut view, KEY_A);
        step(&mut view, INPUT_KEY_ENTER);
        discard(&mut view);
        assert_eq!(view.storage_state, ProductStorageState::Ready);
        assert_eq!(selected(&view), Some((2, 1)));
        step(&mut view, INPUT_KEY_DELETE);
        assert_eq!(
            step(&mut view, INPUT_KEY_DELETE),
            ProductInputOutcome::SaveRejected
        );
        assert_eq!(view.storage_state, ProductStorageState::Ready);
        assert_eq!(selected(&view), Some((2, 1)));
    }
}

#[test]
fn a_list_that_cannot_be_read_again_is_reported_and_offers_no_old_note() {
    for delete in [false, true] {
        let store = Arc::new(RefusingStore {
            inner: stored(2),
            list_fails: AtomicBool::new(false),
        });
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        store.list_fails.store(true, Ordering::SeqCst);
        change_elsewhere(&store.inner, 2, rewrite);
        let keys: &[u16] = if delete {
            &[INPUT_KEY_DELETE, INPUT_KEY_DELETE]
        } else {
            &[
                INPUT_KEY_TAB,
                KEY_A,
                INPUT_KEY_ENTER,
                INPUT_KEY_ESCAPE,
                INPUT_KEY_ESCAPE,
            ]
        };
        for key in keys {
            step(&mut view, *key);
        }
        assert_eq!(view.storage_state, ProductStorageState::Unavailable);
        assert_eq!(selected(&view), None);
        assert!(view.notes.is_empty());
        assert_eq!(view.delete == super::DeleteState::Rejected, delete);
    }
}

#[test]
fn the_newer_note_is_read_through_the_owner_channel() {
    let (client, mut peer) = UnixStream::pair().unwrap();
    let store = stored(2);
    let owned = store.clone();
    let owner = thread::spawn(move || {
        while let Ok(request) = read_request(&mut peer) {
            write_reply(&mut peer, &dispatch(&*owned, request)).unwrap();
        }
    });
    let channel = Arc::new(OwnerChannelNoteStore::new(client).unwrap());
    let mut view = NotesProductView::with_store(Locale::EnUs, channel);
    step(&mut view, INPUT_KEY_TAB);
    step(&mut view, KEY_A);
    change_elsewhere(&store, 2, rewrite);
    step(&mut view, INPUT_KEY_ENTER);
    discard(&mut view);
    assert_eq!(selected(&view), Some((2, 2)));
    step(&mut view, INPUT_KEY_TAB);
    step(&mut view, KEY_A);
    assert_eq!(
        step(&mut view, INPUT_KEY_ENTER),
        ProductInputOutcome::Refresh
    );
    drop(view);
    owner.join().unwrap();
    let saved = store.load(ObjectId(2)).unwrap().unwrap();
    assert_eq!(
        (saved.revision, saved.search_text().as_str()),
        (3, "newer bodya")
    );
}
