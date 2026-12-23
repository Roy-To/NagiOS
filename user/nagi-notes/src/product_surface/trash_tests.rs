//! Looking at the trash and moving notes back out of it.

use super::layout_tests::{draw, find, has_hint, note, press, show, LOCALES};
use super::{
    text_advance, wrap_text, ColorRole, NotesProductCanvas, NotesProductView, OptionalHints,
    ProductInputOutcome, INPUT_KEY_DELETE, INPUT_KEY_KEYPAD_ENTER, INPUT_KEY_PAGE_DOWN,
};
use crate::owner_channel::{dispatch, read_request, write_reply, OwnerChannelNoteStore};
use crate::{
    InMemoryNoteStore, Locale, NoteDocument, NoteStore, NoteSummary, ObjectId, StoreError,
};
use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB, INPUT_KEY_UP};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

const KEY_N: u16 = 49;
const KEY_T: u16 = 20;
const SIZE: (u16, u16) = (320, 200);
const LARGE: (u16, u16) = (640, 480);
const SIZES: [(u16, u16); 3] = [LARGE, SIZE, (240, 200)];

/// Notes 1 to `count`, the newest last, with those in `trashed` deleted.
fn stored(count: u64, trashed: &[u64]) -> Arc<InMemoryNoteStore> {
    let store = InMemoryNoteStore::new();
    for id in 1..=count {
        let mut note = note(id, Some("body"));
        note.title = format!("Note {id}");
        store.commit(&note, 0).unwrap();
    }
    for &id in trashed {
        set_deleted(&store, id, true);
    }
    Arc::new(store)
}

fn set_deleted(store: &dyn NoteStore, id: u64, deleted: bool) {
    let mut note = store.load(ObjectId(id)).unwrap().unwrap();
    note.deleted = deleted;
    store.commit(&note, note.revision).unwrap();
}

fn step(view: &mut NotesProductView, code: u16) -> ProductInputOutcome {
    show(view, SIZE);
    press(view, code)
}

fn listed(view: &NotesProductView) -> Vec<u64> {
    view.notes.iter().map(|note| note.id.0).collect()
}

fn selected(view: &NotesProductView) -> Option<u64> {
    view.selected_document.as_ref().map(|note| note.id.0)
}

fn text(view: &NotesProductView, key: &str) -> String {
    view.localizer.text(key).to_owned()
}

fn warns(view: &NotesProductView, key: &str) -> bool {
    let canvas = draw(view, LARGE.0, LARGE.1);
    find(&canvas, view.localizer.text(key), ColorRole::Warning).is_some()
}

fn reports_refusal(view: &NotesProductView) -> bool {
    let canvas = draw(view, SIZE.0, SIZE.1);
    let room = 320 - 2 * (12 + super::CARD_PADDING);
    wrap_text(view.localizer.text("product.restore_rejected"), room)
        .iter()
        .all(|line| find(&canvas, line.trim_start(), ColorRole::Danger).is_some())
}

#[test]
fn t_shows_only_the_trash_and_both_keys_return_to_the_note_read_before() {
    for locale in LOCALES {
        for back in [KEY_T, INPUT_KEY_ESCAPE] {
            let store = stored(5, &[2, 4]);
            let mut view = NotesProductView::with_store(locale, store.clone());
            step(&mut view, INPUT_KEY_DOWN);
            assert_eq!(selected(&view), Some(3));

            assert_eq!(step(&mut view, KEY_T), ProductInputOutcome::Refresh);
            assert_eq!(listed(&view), [4, 2]);
            assert_eq!(selected(&view), Some(4));
            assert!(warns(&view, "product.trash_notice"));
            step(&mut view, INPUT_KEY_DOWN);
            assert_eq!(selected(&view), Some(2));

            assert_eq!(step(&mut view, back), ProductInputOutcome::Refresh);
            assert_eq!(listed(&view), [5, 3, 1]);
            assert_eq!(selected(&view), Some(3));
            assert!(warns(&view, "product.read_only_notice"));
            // From the list, Escape closes the app again.
            assert_eq!(
                step(&mut view, INPUT_KEY_ESCAPE),
                ProductInputOutcome::Close
            );
            for id in 1..=5 {
                let revision = if id % 2 == 0 { 2 } else { 1 };
                assert_eq!(
                    store.load(ObjectId(id)).unwrap().unwrap().revision,
                    revision
                );
            }
        }
    }
}

#[test]
fn enter_moves_the_note_back_with_its_content_and_history() {
    for enter in [INPUT_KEY_ENTER, INPUT_KEY_KEYPAD_ENTER] {
        let store = stored(4, &[1, 2, 3]);
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        step(&mut view, KEY_T);
        for _ in 0..3 {
            if selected(&view) != Some(2) {
                step(&mut view, INPUT_KEY_DOWN);
            }
        }
        assert_eq!(selected(&view), Some(2));
        let before = store.load(ObjectId(2)).unwrap().unwrap();
        assert_eq!(step(&mut view, enter), ProductInputOutcome::Refresh);

        let restored = store.load(ObjectId(2)).unwrap().unwrap();
        let mut expected = before.clone();
        expected.deleted = false;
        expected.revision += 1;
        expected.updated_at = restored.updated_at;
        assert_eq!(restored, expected);
        assert!(restored.updated_at.0 > before.updated_at.0);
        let old = store.load_revision(ObjectId(2), 2).unwrap().unwrap();
        assert_eq!(old, before);

        // The trash stays open for the next one, and the way back leads to the
        // note that was moved.
        let mut left = listed(&view);
        left.sort_unstable();
        assert_eq!(left, [1, 3]);
        assert!(selected(&view).is_some());
        step(&mut view, INPUT_KEY_ESCAPE);
        assert_eq!(listed(&view), [2, 4]);
        assert_eq!(selected(&view), Some(2));
        assert_eq!(store.list(false).unwrap(), view.notes);
    }
}

/// Enter moves back only a note that the screen tells apart from the others,
/// and is offered only then.
#[test]
fn a_surface_too_small_to_name_the_note_never_moves_it_back() {
    for locale in LOCALES {
        for title in ["Note 1", " "] {
            let mut moved_at = Vec::new();
            let heights = (20..=480).step_by(4).map(|height| (320, height));
            let widths = (20..=640).step_by(20).map(|width| (width, 200));
            for size in heights.chain(widths) {
                let store = InMemoryNoteStore::new();
                let mut only = note(1, Some("body"));
                only.title = title.into();
                store.commit(&only, 0).unwrap();
                set_deleted(&store, 1, true);
                let store = Arc::new(store);
                let mut view = NotesProductView::with_store(locale, store.clone());
                show(&mut view, size);
                press(&mut view, KEY_T);
                let canvas = show(&mut view, size);
                let context = format!("{locale:?} {title:?} {size:?}");

                let position = format!("{} 1/1 r2", text(&view, "product.note_position"));
                let named = find(&canvas, "N", ColorRole::TextPrimary).is_some()
                    || find(&canvas, &position, ColorRole::TextSecondary).is_some();
                let offered = has_hint(&canvas, view.localizer.text("product.restore_hint"));
                assert!(named || !offered, "{context}");

                let outcome = press(&mut view, INPUT_KEY_ENTER);
                let after = store.load(ObjectId(1)).unwrap().unwrap();
                let expected = if named {
                    (ProductInputOutcome::Refresh, 3, false)
                } else {
                    (ProductInputOutcome::Unchanged, 2, true)
                };
                assert_eq!(
                    (outcome, after.revision, after.deleted),
                    expected,
                    "{context}"
                );
                if named {
                    moved_at.push(size);
                } else {
                    // The way back still works.
                    assert_eq!(press(&mut view, KEY_T), ProductInputOutcome::Refresh);
                }
            }
            // At a height of 68 the body and the hint give way to the name.
            for size in [(320, 200), (240, 200), (320, 480), (640, 200), (320, 68)] {
                assert!(moved_at.contains(&size), "{locale:?} {title:?} {size:?}");
            }
            assert!(!moved_at.contains(&(320, 20)) && !moved_at.contains(&(20, 200)));
        }
    }
}

#[test]
fn the_offer_to_move_a_note_back_is_never_shown_without_its_name() {
    for locale in LOCALES {
        let store = stored(1, &[1]);
        let mut unnamed = store.load(ObjectId(1)).unwrap().unwrap();
        unnamed.title = " ".into();
        store.commit(&unnamed, unnamed.revision).unwrap();
        let mut view = NotesProductView::with_store(locale, store);
        step(&mut view, KEY_T);
        let mut offered = Vec::new();
        for text_width in 20..=200 {
            for height in [100, 200, 480] {
                let chosen = NotesProductCanvas::arrange(&view, text_width, 12, height);
                let offers = chosen.parts.contains(&super::Part::KeyHints);
                let named = chosen.content.names_note(&chosen.parts);
                assert!(named || !offers, "{locale:?} {text_width}x{height}");
                offered.push(offers);
            }
        }
        assert!(offered.contains(&true) && offered.contains(&false));
    }
}

#[test]
fn a_note_is_not_moved_back_before_it_was_drawn() {
    let store = stored(3, &[1, 2]);
    let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
    step(&mut view, KEY_T);
    assert_eq!(
        press(&mut view, INPUT_KEY_ENTER),
        ProductInputOutcome::Unchanged
    );
    step(&mut view, INPUT_KEY_DOWN);
    assert_eq!(
        press(&mut view, INPUT_KEY_ENTER),
        ProductInputOutcome::Unchanged
    );
    assert_eq!(store.list(false).unwrap().len(), 1);
    step(&mut view, INPUT_KEY_ENTER);
    assert_eq!(store.list(false).unwrap().len(), 2);
}

#[test]
fn a_note_deleted_on_this_screen_can_be_fetched_back() {
    for locale in LOCALES {
        let store = stored(1, &[]);
        let mut view = NotesProductView::with_store(locale, store.clone());
        step(&mut view, INPUT_KEY_DELETE);
        step(&mut view, INPUT_KEY_DELETE);
        assert!(warns(&view, "product.empty_notice"));
        for size in SIZES {
            let canvas = show(&mut view, size);
            let hint = text(&view, "product.trash_hint");
            assert!(has_hint(&canvas, &hint), "{locale:?} {size:?}");
        }
        step(&mut view, KEY_T);
        assert_eq!(selected(&view), Some(1));
        step(&mut view, INPUT_KEY_ENTER);
        assert!(warns(&view, "product.trash_empty_notice"));
        // Nothing is left to move, and Enter does not start a note here.
        assert_eq!(
            step(&mut view, INPUT_KEY_ENTER),
            ProductInputOutcome::Unchanged
        );
        step(&mut view, KEY_T);
        assert_eq!(selected(&view), Some(1));
        step(&mut view, INPUT_KEY_ENTER);
        assert_eq!(view.title_draft.as_deref(), Some("Note 1"));
    }
}

#[test]
fn a_trashed_note_can_be_read_but_not_changed() {
    let long = "abcdefghij ".repeat(300);
    for locale in LOCALES {
        let store = InMemoryNoteStore::new();
        store.commit(&note(1, Some(&long)), 0).unwrap();
        set_deleted(&store, 1, true);
        let store = Arc::new(store);
        let mut view = NotesProductView::with_store(locale, store.clone());
        step(&mut view, KEY_T);
        assert_eq!(
            step(&mut view, INPUT_KEY_PAGE_DOWN),
            ProductInputOutcome::Refresh
        );
        assert!(view.body_scroll > 0);
        for code in [INPUT_KEY_TAB, KEY_N, INPUT_KEY_DELETE, INPUT_KEY_DELETE] {
            assert_eq!(
                step(&mut view, code),
                ProductInputOutcome::Unchanged,
                "{code}"
            );
        }
        for field in view.fields() {
            assert!(field.control.state.disabled && !field.control.focusable);
        }
        assert_eq!(store.load(ObjectId(1)).unwrap().unwrap().revision, 2);
    }
}

#[test]
fn t_is_typed_into_a_field_and_does_nothing_without_storage() {
    let store = stored(2, &[1]);
    for editor in [INPUT_KEY_ENTER, INPUT_KEY_TAB, KEY_N] {
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        step(&mut view, editor);
        step(&mut view, KEY_T);
        let typed = view
            .title_draft
            .clone()
            .or(view.body_draft.clone().map(|(_, text)| text));
        assert!(typed.unwrap().ends_with('t'), "{editor}");
        assert_eq!(listed(&view), [2]);
    }
    let mut view = NotesProductView::new(Locale::EnUs);
    assert_eq!(step(&mut view, KEY_T), ProductInputOutcome::Unchanged);
    assert_eq!(
        step(&mut view, INPUT_KEY_ESCAPE),
        ProductInputOutcome::Close
    );
}

#[test]
fn the_trash_offers_exactly_the_keys_that_work_there() {
    for locale in LOCALES {
        for (trashed, restore, select) in [
            (&[][..], false, false),
            (&[1][..], true, false),
            (&[1, 2][..], true, true),
        ] {
            for size in SIZES {
                let context = format!("{locale:?} {trashed:?} {size:?}");
                let mut view = NotesProductView::with_store(locale, stored(3, trashed));
                show(&mut view, size);
                press(&mut view, KEY_T);
                let canvas = show(&mut view, size);
                let offers = |key| has_hint(&canvas, view.localizer.text(key));
                assert!(offers("product.trash_back_hint"), "{context}");
                assert_eq!(offers("product.restore_hint"), restore, "{context}");
                assert_eq!(offers("product.selection_hint"), select, "{context}");
                for key in [
                    "product.close_hint",
                    "product.trash_hint",
                    "product.new_note_hint",
                    "product.empty_hint",
                    "product.delete_hint",
                ] {
                    assert!(!offers(key), "{key} {context}");
                }
                for edit in view.localizer.text("product.save_hint").split("  ") {
                    assert!(!has_hint(&canvas, edit), "{edit} {context}");
                }
            }
        }
        // The list names the way in where there is room for it.
        let mut view = NotesProductView::with_store(locale, stored(2, &[]));
        let canvas = show(&mut view, LARGE);
        assert!(has_hint(&canvas, &text(&view, "product.trash_hint")));
        assert!(has_hint(&canvas, &text(&view, "product.delete_hint")));
    }
}

#[test]
fn naming_the_way_in_never_pushes_anything_off_a_low_surface() {
    for locale in LOCALES {
        for trashed in [&[][..], &[1, 2][..]] {
            let view = NotesProductView::with_store(locale, stored(2, trashed));
            let hint = view.localizer.text("product.trash_hint");
            let mut named = 0;
            for height in 40..=480 {
                for text_width in [184, 264, 560] {
                    let chosen = NotesProductCanvas::arrange(&view, text_width, 12, height);
                    let hints = [&chosen.content.lead_hint, &chosen.content.key_hints];
                    if !hints.into_iter().flatten().any(|line| line.contains(hint)) {
                        continue;
                    }
                    named += 1;
                    let without = OptionalHints {
                        new_note: true,
                        ..OptionalHints::default()
                    };
                    let before =
                        NotesProductCanvas::arrange_with(&view, text_width, 12, height, without);
                    let context = format!("{locale:?} {trashed:?} {text_width}x{height}");
                    assert_eq!(chosen.parts, before.parts, "{context}");
                }
            }
            assert!(named > 0);
        }
    }
}

/// Every text of the trash has its glyphs and fits one line of a small card.
#[test]
fn the_texts_of_the_trash_are_complete_in_both_languages() {
    for locale in LOCALES {
        let view = NotesProductView::new(locale);
        for key in [
            "product.trash_hint",
            "product.trash_notice",
            "product.trash_empty_notice",
            "product.trash_back_hint",
            "product.restore_hint",
            "product.restore_rejected",
        ] {
            let text = view.localizer.text(key);
            assert!(
                text.chars()
                    .all(|character| super::lookup_glyph(character).is_some()),
                "{text}"
            );
            if key != "product.restore_rejected" {
                assert!(
                    text_advance(text) <= 240 - 2 * (12 + super::CARD_PADDING),
                    "{text}"
                );
            }
        }
    }
}

/// Answers a commit as `answer` does, and lists only while `lists` is set.
struct AnsweringStore {
    inner: Arc<InMemoryNoteStore>,
    commits: Mutex<usize>,
    lists: AtomicBool,
    answer: Answer,
}

type Answer = fn(&InMemoryNoteStore, &NoteDocument, u64) -> Result<NoteDocument, StoreError>;

impl NoteStore for AnsweringStore {
    fn list(&self, include_deleted: bool) -> Result<Vec<NoteSummary>, StoreError> {
        if !self.lists.load(Ordering::SeqCst) {
            return Err(StoreError::Io("synthetic".into()));
        }
        self.inner.list(include_deleted)
    }

    fn load(&self, id: ObjectId) -> Result<Option<NoteDocument>, StoreError> {
        self.inner.load(id)
    }

    fn load_revision(&self, id: ObjectId, at: u64) -> Result<Option<NoteDocument>, StoreError> {
        self.inner.load_revision(id, at)
    }

    fn commit(&self, note: &NoteDocument, expected: u64) -> Result<NoteDocument, StoreError> {
        *self.commits.lock().unwrap() += 1;
        (self.answer)(&self.inner, note, expected)
    }
}

fn answering(trashed: &[u64], answer: Answer) -> (NotesProductView, Arc<AnsweringStore>) {
    let store = Arc::new(AnsweringStore {
        inner: stored(3, trashed),
        commits: Mutex::new(0),
        lists: AtomicBool::new(true),
        answer,
    });
    let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
    step(&mut view, KEY_T);
    (view, store)
}

#[test]
fn a_note_leaves_the_trash_only_when_the_storage_confirms_it() {
    let cases: [(&str, Answer, bool, usize); 4] = [
        (
            "refused",
            |_, _, _| Err(StoreError::Io("synthetic".into())),
            false,
            2,
        ),
        (
            "written, then an error",
            |inner, note, expected| {
                inner.commit(note, expected)?;
                Err(StoreError::Io("synthetic".into()))
            },
            true,
            1,
        ),
        // Another version is in the trash now. It is shown before it is moved.
        (
            "changed elsewhere",
            |inner, note, expected| {
                if expected == 2 {
                    let mut newer = inner.load(note.id)?.unwrap();
                    newer.title = "Newer".into();
                    inner.commit(&newer, 2)?;
                }
                inner.commit(note, expected)
            },
            false,
            2,
        ),
        // Whether it arrived is not known, so nothing is written again.
        (
            "unknown",
            |_, _, _| Err(StoreError::OutcomeUnknown),
            false,
            1,
        ),
    ];
    for (case, answer, moved, commits) in cases {
        let (mut view, store) = answering(&[1], answer);
        let outcome = step(&mut view, INPUT_KEY_ENTER);
        assert_eq!(outcome == ProductInputOutcome::Refresh, moved, "{case}");
        assert_eq!(reports_refusal(&view), !moved, "{case}");
        assert_eq!(listed(&view).is_empty(), moved, "{case}");
        if !moved {
            // The note stays readable, and any other key takes the message off.
            assert_eq!(selected(&view), Some(1), "{case}");
            assert_eq!(
                step(&mut view, INPUT_KEY_UP),
                ProductInputOutcome::Refresh,
                "{case}"
            );
            assert!(!reports_refusal(&view), "{case}");
            step(&mut view, INPUT_KEY_ENTER);
        }
        assert_eq!(*store.commits.lock().unwrap(), commits, "{case}");
        if case == "changed elsewhere" {
            let note = store.load(ObjectId(1)).unwrap().unwrap();
            assert_eq!((note.title.as_str(), note.deleted), ("Newer", false));
        }
    }
}

#[test]
fn a_note_already_moved_back_elsewhere_is_no_failure() {
    let store = stored(3, &[1, 2]);
    let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
    step(&mut view, KEY_T);
    let id = selected(&view).unwrap();
    set_deleted(&*store, id, false);
    let revision = store.load(ObjectId(id)).unwrap().unwrap().revision;
    // An edit after it keeps the storage from taking this for the same write.
    let mut edited = store.load(ObjectId(id)).unwrap().unwrap();
    edited.title = "Edited".into();
    store.commit(&edited, revision).unwrap();

    assert_eq!(
        step(&mut view, INPUT_KEY_ENTER),
        ProductInputOutcome::Refresh
    );
    assert!(!reports_refusal(&view));
    assert_eq!(listed(&view), [3 - id]);
    step(&mut view, KEY_T);
    assert_eq!(selected(&view), Some(id));
    assert_eq!(view.selected_document.as_ref().unwrap().title, "Edited");
}

#[test]
fn a_trash_that_cannot_be_listed_leaves_the_way_back_open() {
    let (mut view, store) = answering(&[1], |inner, note, expected| inner.commit(note, expected));
    step(&mut view, KEY_T);
    assert_eq!(selected(&view), Some(3));
    store.lists.store(false, Ordering::SeqCst);
    step(&mut view, KEY_T);
    assert!(listed(&view).is_empty() && selected(&view).is_none());
    assert!(warns(&view, "product.storage_notice"));
    let canvas = show(&mut view, SIZE);
    assert!(has_hint(&canvas, &text(&view, "product.trash_back_hint")));
    assert_eq!(
        step(&mut view, INPUT_KEY_ENTER),
        ProductInputOutcome::Unchanged
    );
    store.lists.store(true, Ordering::SeqCst);
    assert_eq!(
        step(&mut view, INPUT_KEY_ESCAPE),
        ProductInputOutcome::Refresh
    );
    assert_eq!(selected(&view), Some(3));
}

#[test]
fn the_trash_works_through_the_owner_channel() {
    let store = stored(2, &[1]);
    let (client, mut owner) = UnixStream::pair().unwrap();
    let owned = store.clone();
    let served = thread::spawn(move || {
        while let Ok(request) = read_request(&mut owner) {
            write_reply(&mut owner, &dispatch(&*owned, request)).unwrap();
        }
    });
    let remote = Arc::new(OwnerChannelNoteStore::new(client).unwrap());
    let mut view = NotesProductView::with_store(Locale::JaJp, remote);
    step(&mut view, KEY_T);
    assert_eq!(selected(&view), Some(1));
    step(&mut view, INPUT_KEY_ENTER);
    step(&mut view, KEY_T);
    assert_eq!(listed(&view), [1, 2]);
    assert_eq!(selected(&view), Some(1));
    assert!(!store.load(ObjectId(1)).unwrap().unwrap().deleted);
    drop(view);
    served.join().unwrap();
}
