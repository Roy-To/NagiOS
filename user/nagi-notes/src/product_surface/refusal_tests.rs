//! Why typed text was not taken or saved, and what happens to it.

use super::layout_tests::{discard, find, note, press, show, LOCALES};
use super::{
    wrap_lines, ColorRole, NotesProductCanvas, NotesProductView, ProductInputOutcome,
    INPUT_KEY_BACKSPACE, INPUT_KEY_SPACE, MAX_BODY_INPUT_BYTES, MAX_TITLE_INPUT_BYTES,
};
use crate::owner_channel::{dispatch, read_request, write_reply, OwnerChannelNoteStore};
use crate::{
    Block, BlockKind, InMemoryNoteStore, Locale, NoteDocument, NoteStore, NoteSummary, ObjectId,
    StoreError,
};
use nagi_abi::{INPUT_KEY_ENTER, INPUT_KEY_TAB};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::thread;

const KEY_A: u16 = 30;
const KEY_N: u16 = 49;
const SIZES: [(u16, u16); 3] = [(640, 480), (320, 200), (240, 200)];

const REASONS: [&str; 4] = [
    "product.save_rejected",
    "error.title_required",
    "product.input_full",
    "product.save_unsupported",
];

/// Runs `test` on the screen as the product connects it, so that every write
/// passes the stored form. The store is what the owner has.
pub(super) fn through_owner(
    locale: Locale,
    notes: &[NoteDocument],
    test: impl FnOnce(&mut NotesProductView, &InMemoryNoteStore),
) {
    let store = Arc::new(InMemoryNoteStore::new());
    for note in notes {
        store.commit(note, 0).unwrap();
    }
    with_owner_channel(locale, store, test);
}

fn with_owner_channel<S: NoteStore + 'static>(
    locale: Locale,
    store: Arc<S>,
    test: impl FnOnce(&mut NotesProductView, &S),
) {
    let (client, mut peer) = UnixStream::pair().unwrap();
    let owned = store.clone();
    let owner = thread::spawn(move || {
        while let Ok(request) = read_request(&mut peer) {
            write_reply(&mut peer, &dispatch(&*owned, request)).unwrap();
        }
    });
    let channel = Arc::new(OwnerChannelNoteStore::new(client).unwrap());
    let mut view = NotesProductView::with_store(locale, channel);
    test(&mut view, &store);
    drop(view);
    owner.join().unwrap();
}

/// A heading and a paragraph. The stored form has no way to keep the
/// paragraph once it is empty.
pub(super) fn heading_and_paragraph() -> NoteDocument {
    let mut note = note(1, Some("a"));
    note.blocks.insert(
        0,
        Block::new(
            ObjectId(0x2000),
            BlockKind::Heading {
                level: 2,
                text: "Heading".to_owned(),
            },
        ),
    );
    note
}

fn shows(view: &NotesProductView, canvas: &NotesProductCanvas, key: &str) -> bool {
    let width = i32::from(canvas.width);
    let margin = (width.min(i32::from(canvas.height)) / 16).clamp(8, 24);
    let text = view.localizer.text(key);
    wrap_lines(text, width - margin * 2 - 32)
        .into_iter()
        .all(|line| find(canvas, text[line].trim(), ColorRole::Danger).is_some())
}

/// The reason is readable, no other reason is, and the field reports the same.
fn assert_reason(view: &mut NotesProductView, reason: Option<&str>) {
    for size in SIZES {
        let canvas = show(view, size);
        for key in REASONS {
            assert_eq!(
                shows(view, &canvas, key),
                Some(key) == reason,
                "{size:?} {key} {reason:?}"
            );
        }
    }
    let reported = view
        .fields()
        .into_iter()
        .find_map(|field| field.error_message);
    assert_eq!(reported.as_ref().map(|key| key.as_str()), reason);
}

fn revision_and_text(store: &InMemoryNoteStore, id: u64) -> (u64, String) {
    let note = store.load(ObjectId(id)).unwrap().unwrap();
    (note.revision, note.search_text())
}

#[test]
fn a_body_of_only_spaces_is_saved_as_an_empty_body() {
    through_owner(Locale::EnUs, &[note(1, Some("a"))], |view, store| {
        for key in [
            INPUT_KEY_TAB,
            INPUT_KEY_BACKSPACE,
            INPUT_KEY_SPACE,
            INPUT_KEY_SPACE,
        ] {
            press(view, key);
        }
        assert_eq!(press(view, INPUT_KEY_ENTER), ProductInputOutcome::Refresh);
        assert_reason(view, None);
        assert_eq!(revision_and_text(store, 1), (2, String::new()));

        // The body is already empty, so more spaces change nothing.
        press(view, INPUT_KEY_TAB);
        press(view, INPUT_KEY_SPACE);
        assert_eq!(press(view, INPUT_KEY_ENTER), ProductInputOutcome::Refresh);
        assert!(view.body_draft.is_none());
        assert_eq!(revision_and_text(store, 1), (2, String::new()));

        // Spaces next to a word are text.
        for key in [INPUT_KEY_TAB, INPUT_KEY_SPACE, KEY_A, INPUT_KEY_SPACE] {
            press(view, key);
        }
        assert_eq!(press(view, INPUT_KEY_ENTER), ProductInputOutcome::Refresh);
        assert_eq!(revision_and_text(store, 1), (3, " a ".to_owned()));
    });
}

#[test]
fn a_blank_title_asks_for_a_title() {
    for locale in LOCALES {
        for new_note in [false, true] {
            for spaces in [0, 2] {
                through_owner(locale, &[note(1, Some("a"))], |view, store| {
                    if new_note {
                        press(view, KEY_N);
                    } else {
                        press(view, INPUT_KEY_ENTER);
                        for _ in 0.."Title".len() {
                            press(view, INPUT_KEY_BACKSPACE);
                        }
                    }
                    for _ in 0..spaces {
                        press(view, INPUT_KEY_SPACE);
                    }
                    assert_eq!(
                        press(view, INPUT_KEY_ENTER),
                        ProductInputOutcome::SaveRejected
                    );
                    assert_reason(view, Some("error.title_required"));
                    assert_eq!(store.list(true).unwrap().len(), 1);
                    assert_eq!(revision_and_text(store, 1).0, 1);

                    press(view, KEY_A);
                    assert_reason(view, None);
                    assert_eq!(press(view, INPUT_KEY_ENTER), ProductInputOutcome::Refresh);
                    assert_eq!(store.list(true).unwrap().len(), 1 + usize::from(new_note));
                });
            }
        }
    }
}

#[test]
fn text_beyond_the_limit_is_named_as_such_and_the_rest_can_be_saved() {
    for locale in LOCALES {
        for (field, limit) in [
            (INPUT_KEY_ENTER, MAX_TITLE_INPUT_BYTES),
            (INPUT_KEY_TAB, MAX_BODY_INPUT_BYTES),
        ] {
            let mut full = note(1, Some(&"a".repeat(MAX_BODY_INPUT_BYTES - 1)));
            full.title = "a".repeat(MAX_TITLE_INPUT_BYTES - 1);
            through_owner(locale, &[full], |view, store| {
                press(view, field);
                assert_eq!(press(view, KEY_A), ProductInputOutcome::Refresh);
                assert_eq!(press(view, KEY_A), ProductInputOutcome::SaveRejected);
                assert_reason(view, Some("product.input_full"));

                assert_eq!(press(view, INPUT_KEY_ENTER), ProductInputOutcome::Refresh);
                assert_reason(view, None);
                let saved = store.load(ObjectId(1)).unwrap().unwrap();
                let length = if field == INPUT_KEY_ENTER {
                    saved.title.len()
                } else {
                    saved.search_text().len()
                };
                assert_eq!((saved.revision, length), (2, limit));
            });
        }
    }
}

#[test]
fn text_the_stored_form_cannot_keep_is_named_as_such_and_stays_on_screen() {
    for locale in LOCALES {
        through_owner(locale, &[heading_and_paragraph()], |view, store| {
            let before = store.load(ObjectId(1)).unwrap();
            press(view, INPUT_KEY_TAB);
            press(view, INPUT_KEY_BACKSPACE);
            for _ in 0..2 {
                assert_eq!(
                    press(view, INPUT_KEY_ENTER),
                    ProductInputOutcome::SaveRejected
                );
                assert_reason(view, Some("product.save_unsupported"));
                assert!(view.body_draft.is_some());
                assert_eq!(store.load(ObjectId(1)).unwrap(), before);
            }

            // Typing something else is enough to save it.
            press(view, INPUT_KEY_SPACE);
            press(view, KEY_A);
            assert_reason(view, None);
            assert_eq!(press(view, INPUT_KEY_ENTER), ProductInputOutcome::Refresh);
            assert_eq!(revision_and_text(store, 1), (2, "Heading\n a".to_owned()));
        });
    }
}

pub(super) struct FullStore {
    pub(super) inner: InMemoryNoteStore,
    pub(super) full: std::sync::atomic::AtomicBool,
}

impl NoteStore for FullStore {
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

    fn commit(&self, note: &NoteDocument, expected: u64) -> Result<NoteDocument, StoreError> {
        if self.full.load(std::sync::atomic::Ordering::SeqCst) {
            Err(StoreError::SnapshotNotApplied)
        } else {
            self.inner.commit(note, expected)
        }
    }
}

#[test]
fn a_storage_failure_is_still_reported_as_unconfirmed() {
    for locale in LOCALES {
        for field in [INPUT_KEY_ENTER, INPUT_KEY_TAB] {
            let store = InMemoryNoteStore::new();
            store.commit(&note(1, Some("a")), 0).unwrap();
            let mut view = NotesProductView::with_store(
                locale,
                Arc::new(FullStore {
                    inner: store,
                    full: std::sync::atomic::AtomicBool::new(true),
                }),
            );
            press(&mut view, field);
            press(&mut view, KEY_A);
            assert_eq!(
                press(&mut view, INPUT_KEY_ENTER),
                ProductInputOutcome::SaveRejected
            );
            assert_reason(&mut view, Some("product.save_rejected"));
            discard(&mut view);
            assert_reason(&mut view, None);
        }
    }
}

#[test]
fn a_rejected_manual_save_keeps_the_warning_and_retries_after_five_seconds() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    let inner = InMemoryNoteStore::new();
    let original = inner.commit(&note(1, Some("body")), 0).unwrap();
    let store = Arc::new(FullStore {
        inner,
        full: AtomicBool::new(true),
    });
    let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
    press(&mut view, INPUT_KEY_TAB);
    press(&mut view, KEY_A);
    let before = Instant::now();
    assert_eq!(
        press(&mut view, INPUT_KEY_ENTER),
        ProductInputOutcome::SaveRejected
    );
    let retry = view.autosave.deadline().unwrap();
    assert!(retry >= before + Duration::from_secs(5));
    press(&mut view, KEY_A);
    assert_eq!(view.autosave.deadline(), Some(retry));
    assert_reason(&mut view, Some("product.save_rejected"));
    assert_eq!(store.load(ObjectId(1)).unwrap(), Some(original.clone()));

    store.full.store(false, Ordering::SeqCst);
    view.save_pending_draft(retry);
    assert_reason(&mut view, None);
    assert_eq!(view.autosave.deadline(), None);
    assert_eq!(store.load_revision(ObjectId(1), 1).unwrap(), Some(original));
    let saved = store.load(ObjectId(1)).unwrap().unwrap();
    assert_eq!(
        (saved.revision, saved.search_text().as_str()),
        (2, "bodyaa")
    );
}

#[test]
fn successful_autosave_dismisses_the_discard_question() {
    use nagi_abi::INPUT_KEY_ESCAPE;

    for (field, expected_title, expected_body) in [
        (INPUT_KEY_ENTER, "Titlea", "body"),
        (INPUT_KEY_TAB, "Title", "bodya"),
    ] {
        let store = Arc::new(InMemoryNoteStore::new());
        let initial = store.commit(&note(1, Some("body")), 0).unwrap();
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        press(&mut view, field);
        press(&mut view, KEY_A);
        assert!(view.has_unsaved_text());
        assert_eq!(
            press(&mut view, INPUT_KEY_ESCAPE),
            ProductInputOutcome::Refresh
        );
        assert!(view.discard_asked);

        let deadline = view.autosave.deadline().unwrap();
        view.save_pending_draft(deadline);
        assert!(!view.discard_asked);
        assert!(!view.has_unsaved_text());
        assert_eq!(view.title_draft.is_some(), field == INPUT_KEY_ENTER);
        assert_eq!(view.body_draft.is_some(), field == INPUT_KEY_TAB);
        assert_eq!(
            press(&mut view, INPUT_KEY_ESCAPE),
            ProductInputOutcome::Refresh
        );
        assert!(view.title_draft.is_none());
        assert!(view.body_draft.is_none());

        let saved = store.load(initial.id).unwrap().unwrap();
        assert_eq!(
            (
                saved.revision,
                saved.title.as_str(),
                saved.search_text().as_str()
            ),
            (2, expected_title, expected_body)
        );
        assert_eq!(store.load_revision(initial.id, 1).unwrap(), Some(initial));
    }
}

#[test]
fn autosave_refuses_to_replace_a_newer_owner_revision() {
    let original = note(1, Some("body"));
    through_owner(Locale::EnUs, &[original], |view, store| {
        let original = store.load(ObjectId(1)).unwrap().unwrap();
        press(view, INPUT_KEY_TAB);
        press(view, KEY_A);
        let deadline = view.autosave.deadline().unwrap();

        let mut other_edit = original.clone();
        other_edit.title = "Other writer".to_owned();
        let newer = store.commit(&other_edit, 1).unwrap();
        view.save_pending_draft(deadline);

        assert_eq!(view.autosave.deadline(), None);
        assert_reason(view, Some("product.save_rejected"));
        assert_eq!(
            view.body_draft.as_ref().map(|(_, text)| text.as_str()),
            Some("bodya")
        );
        assert_eq!(store.load(original.id).unwrap(), Some(newer.clone()));
        assert_eq!(store.load_revision(original.id, 1).unwrap(), Some(original));
        assert_eq!(store.load_revision(newer.id, 3).unwrap(), None);

        assert_eq!(discard(view), ProductInputOutcome::Refresh);
        assert_eq!(view.selected_document.as_ref(), Some(&newer));
        assert_reason(view, None);
    });
}

#[test]
fn autosave_retry_stops_when_the_owner_commits_a_newer_revision() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let inner = InMemoryNoteStore::new();
    let original = inner.commit(&note(1, Some("body")), 0).unwrap();
    let store = Arc::new(FullStore {
        inner,
        full: AtomicBool::new(true),
    });
    with_owner_channel(Locale::EnUs, store, |view, store| {
        press(view, INPUT_KEY_ENTER);
        press(view, KEY_A);

        let attempt = view.autosave.deadline().unwrap();
        view.save_pending_draft(attempt);
        let retry = view.autosave.deadline().unwrap();
        assert_eq!(retry, attempt + Duration::from_secs(5));
        assert_eq!(store.load(original.id).unwrap(), Some(original.clone()));

        let mut other_edit = original.clone();
        other_edit.title = "Other writer".to_owned();
        let newer = store.inner.commit(&other_edit, 1).unwrap();
        store.full.store(false, Ordering::SeqCst);

        view.save_pending_draft(retry);
        assert_eq!(view.autosave.deadline(), None);
        assert_reason(view, Some("product.save_rejected"));
        assert_eq!(view.title_draft.as_deref(), Some("Titlea"));
        assert_eq!(store.load(original.id).unwrap(), Some(newer.clone()));
        assert_eq!(store.load_revision(original.id, 1).unwrap(), Some(original));
        assert_eq!(store.load_revision(newer.id, 3).unwrap(), None);

        assert_eq!(discard(view), ProductInputOutcome::Refresh);
        assert_eq!(view.selected_document.as_ref(), Some(&newer));
        assert_reason(view, None);

        press(view, INPUT_KEY_TAB);
        press(view, KEY_A);
        let next_save = view.autosave.deadline().unwrap();
        view.save_pending_draft(next_save);

        assert_reason(view, None);
        assert_eq!(view.autosave.deadline(), None);
        let saved = store.load(newer.id).unwrap().unwrap();
        assert_eq!(saved.revision, 3);
        assert_eq!(saved.title, newer.title);
        assert_eq!(saved.search_text(), "bodya");
        assert_eq!(store.load_revision(newer.id, 2).unwrap(), Some(newer));
        assert_eq!(store.load_revision(saved.id, 4).unwrap(), None);
    });
}

#[test]
fn discard_question_survives_an_autosave_refusal_until_the_retry_succeeds() {
    use nagi_abi::INPUT_KEY_ESCAPE;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let inner = InMemoryNoteStore::new();
    let original = inner.commit(&note(1, Some("body")), 0).unwrap();
    let store = Arc::new(FullStore {
        inner,
        full: AtomicBool::new(true),
    });
    let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
    press(&mut view, INPUT_KEY_TAB);
    press(&mut view, KEY_A);
    assert_eq!(
        press(&mut view, INPUT_KEY_ESCAPE),
        ProductInputOutcome::Refresh
    );

    let attempted = view.autosave.deadline().unwrap();
    view.save_pending_draft(attempted);
    assert!(view.discard_asked);
    assert!(view.body_draft.is_some());
    assert_eq!(view.autosave.failure(), Some(super::Refusal::Unconfirmed));
    assert_eq!(store.load(original.id).unwrap(), Some(original.clone()));
    let retry = view.autosave.deadline().unwrap();
    assert_eq!(retry, attempted + Duration::from_secs(5));

    store.full.store(false, Ordering::SeqCst);
    view.save_pending_draft(retry);
    assert!(!view.discard_asked);
    assert!(view.body_draft.is_some());
    assert_eq!(view.autosave.failure(), None);
    assert_eq!(view.autosave.deadline(), None);
    let saved = store.load(original.id).unwrap().unwrap();
    assert_eq!((saved.revision, saved.search_text().as_str()), (2, "bodya"));
}

#[test]
fn moving_past_a_normalized_noop_starts_a_fresh_autosave_window() {
    use std::time::{Duration, Instant};

    through_owner(Locale::EnUs, &[note(1, Some(""))], |view, store| {
        press(view, INPUT_KEY_TAB);
        press(view, INPUT_KEY_SPACE);
        assert!(view.autosave.deadline().is_some());
        assert_eq!(press(view, INPUT_KEY_TAB), ProductInputOutcome::Refresh);
        assert_eq!(view.autosave.deadline(), None);
        assert_eq!(revision_and_text(store, 1), (1, String::new()));

        let next_edit = Instant::now();
        press(view, KEY_A);
        assert!(view.autosave.deadline().unwrap() >= next_edit + Duration::from_secs(2));
    });
}

#[test]
fn discarding_a_known_unapplied_save_cancels_its_pending_retry() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let inner = InMemoryNoteStore::new();
    let original = inner.commit(&note(1, Some("body")), 0).unwrap();
    let store = Arc::new(FullStore {
        inner,
        full: AtomicBool::new(true),
    });
    let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
    press(&mut view, INPUT_KEY_TAB);
    press(&mut view, KEY_A);
    let attempt = view.autosave.deadline().unwrap();
    view.save_pending_draft(attempt);
    assert_eq!(view.autosave.failure(), Some(super::Refusal::Unconfirmed));
    let retry = view.autosave.deadline().unwrap();

    assert_eq!(discard(&mut view), ProductInputOutcome::Refresh);
    assert_eq!(view.autosave.deadline(), None);
    assert_reason(&mut view, None);

    store.full.store(false, Ordering::SeqCst);
    view.save_pending_draft(retry);
    assert_eq!(view.autosave.deadline(), None);
    assert_eq!(store.load(original.id).unwrap(), Some(original.clone()));
    assert_eq!(store.load_revision(original.id, 2).unwrap(), None);
}
