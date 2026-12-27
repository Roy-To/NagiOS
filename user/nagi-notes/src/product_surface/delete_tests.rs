//! Moving the note being read to the trash with two presses of Delete.

use super::layout_tests::{draw, find, has_hint, note, open, press, show, LOCALES};
use super::{
    ColorRole, NotesProductView, ProductInputOutcome, ProductStorageState, INPUT_KEY_DELETE,
    INPUT_KEY_PAGE_DOWN,
};
use crate::owner_channel::{dispatch, read_request, write_reply, OwnerChannelNoteStore};
use crate::{
    InMemoryNoteStore, Locale, NoteDocument, NoteStore, NoteSummary, ObjectId, StoreError,
};
use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB, INPUT_KEY_UP};
use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread;

const KEY_S: u16 = 31;
const KEY_N: u16 = 49;
const SIZE: (u16, u16) = (320, 200);

fn titled(id: u64) -> NoteDocument {
    let mut note = note(id, Some("body"));
    note.title = format!("Note {id}");
    note
}

/// Opens on the newest note, which has the highest number.
fn open_stored(locale: Locale, count: u64) -> (NotesProductView, Arc<InMemoryNoteStore>) {
    let store = Arc::new(InMemoryNoteStore::new());
    for id in 1..=count {
        store.commit(&titled(id), 0).unwrap();
    }
    (NotesProductView::with_store(locale, store.clone()), store)
}

/// Draws and then presses, as the product loop does.
fn step(view: &mut NotesProductView, code: u16) -> ProductInputOutcome {
    show(view, SIZE);
    press(view, code)
}

fn click(view: &mut NotesProductView, x: i32, y: i32) -> ProductInputOutcome {
    view.apply_input(SurfaceInputEvent {
        surface_id: 1,
        surface_generation: 1,
        focus_generation: 1,
        sequence: 1,
        kind: SurfaceInputKind::PointerButton {
            button: 1,
            pressed: true,
            x: x as u16,
            y: y as u16,
        },
    })
}

fn control(view: &NotesProductView, code: Option<u16>) -> super::WheelTarget {
    view.pointer_controls
        .iter()
        .find(|control| control.code == code)
        .expect("required pointer control is visible")
        .target
}

fn shows(view: &mut NotesProductView, key: &str) -> bool {
    let text = view.localizer.text(key).to_owned();
    let canvas = show(view, SIZE);
    let lines = super::wrap_text(&text, 320 - 2 * (12 + super::CARD_PADDING));
    let shown = |line: &String| find(&canvas, line.trim_start(), ColorRole::Danger).is_some();
    lines.iter().all(shown)
}

fn selected_title(view: &NotesProductView) -> Option<&str> {
    view.selected_document
        .as_ref()
        .map(|note| note.title.as_str())
}

#[test]
fn two_presses_move_the_note_to_the_trash_and_keep_its_content() {
    for locale in LOCALES {
        let (mut view, store) = open_stored(locale, 3);
        step(&mut view, INPUT_KEY_DOWN);
        let before = store.load(ObjectId(2)).unwrap().unwrap();
        assert_eq!(
            step(&mut view, INPUT_KEY_DELETE),
            ProductInputOutcome::Refresh
        );
        assert!(shows(&mut view, "product.delete_confirm"));
        let asked = show(&mut view, SIZE);
        assert!(find(&asked, "Note 2", ColorRole::TextPrimary).is_some());
        assert_eq!(store.load(ObjectId(2)).unwrap().unwrap(), before);

        assert_eq!(
            step(&mut view, INPUT_KEY_DELETE),
            ProductInputOutcome::Refresh
        );
        let mut expected = before;
        let trashed = store.load(ObjectId(2)).unwrap().unwrap();
        expected.deleted = true;
        expected.revision += 1;
        expected.updated_at = trashed.updated_at;
        assert_eq!(trashed, expected);
        assert!(trashed.updated_at.0 > 2);
        assert_eq!(
            store.load_revision(ObjectId(2), 1).unwrap().unwrap().title,
            "Note 2"
        );

        // The note after it is selected, and the others are as they were.
        assert_eq!(selected_title(&view), Some("Note 1"));
        assert!(!shows(&mut view, "product.delete_confirm"));
        let left: Vec<_> = view.notes.iter().map(|note| note.id.0).collect();
        assert_eq!(left, [3, 1]);
        assert_eq!(store.list(false).unwrap(), view.notes);

        // The last note of the list gives way to the one before it.
        step(&mut view, INPUT_KEY_DELETE);
        step(&mut view, INPUT_KEY_DELETE);
        assert_eq!(selected_title(&view), Some("Note 3"));
        step(&mut view, INPUT_KEY_DELETE);
        step(&mut view, INPUT_KEY_DELETE);
        assert_eq!(view.storage_state, ProductStorageState::Empty);
        assert_eq!(
            step(&mut view, INPUT_KEY_DELETE),
            ProductInputOutcome::Unchanged
        );
        assert_eq!(store.list(true).unwrap().len(), 3);
        // A new note can still be started.
        assert_eq!(
            step(&mut view, INPUT_KEY_ENTER),
            ProductInputOutcome::Refresh
        );
        assert!(view.new_note_draft);
    }
}

#[test]
fn any_other_key_cancels_and_escape_does_nothing_else() {
    for locale in LOCALES {
        for code in [
            INPUT_KEY_ESCAPE,
            INPUT_KEY_UP,
            INPUT_KEY_DOWN,
            INPUT_KEY_PAGE_DOWN,
            INPUT_KEY_TAB,
            INPUT_KEY_ENTER,
            KEY_N,
            KEY_S,
        ] {
            let (mut view, store) = open_stored(locale, 3);
            let reading = show(&mut view, SIZE);
            step(&mut view, INPUT_KEY_DELETE);
            // Something is always drawn, as the question has to go.
            assert_eq!(
                step(&mut view, code),
                ProductInputOutcome::Refresh,
                "{code}"
            );
            assert!(!shows(&mut view, "product.delete_confirm"), "{code}");
            if code == INPUT_KEY_ESCAPE {
                assert!(show(&mut view, SIZE).pixels == reading.pixels);
            }
            // Leave an editor, if the key opened one, and ask again.
            if view.title_draft.is_some() || view.body_draft.is_some() {
                step(&mut view, INPUT_KEY_ESCAPE);
            }
            step(&mut view, INPUT_KEY_DELETE);
            assert!(shows(&mut view, "product.delete_confirm"), "{code}");
            assert_eq!(store.list(false).unwrap().len(), 3, "{code}");
        }
    }
}

#[test]
fn releases_repeats_and_the_pointer_neither_confirm_nor_cancel() {
    let (mut view, store) = open_stored(Locale::EnUs, 1);
    step(&mut view, INPUT_KEY_DELETE);
    // The desktop passes on a repeated key as one that is not pressed.
    for kind in [
        SurfaceInputKind::Key {
            code: INPUT_KEY_DELETE,
            pressed: false,
        },
        SurfaceInputKind::PointerMotion { x: 1, y: 1 },
    ] {
        let event = SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation: 1,
            sequence: 1,
            kind,
        };
        assert_eq!(view.apply_input(event), ProductInputOutcome::Unchanged);
    }
    assert!(shows(&mut view, "product.delete_confirm"));
    assert_eq!(store.list(false).unwrap().len(), 1);
    step(&mut view, INPUT_KEY_DELETE);
    assert!(store.list(false).unwrap().is_empty());
}

#[test]
fn delete_does_nothing_while_typing_or_without_a_readable_note() {
    for locale in LOCALES {
        for editor in [INPUT_KEY_ENTER, INPUT_KEY_TAB, KEY_N] {
            let (mut view, store) = open_stored(locale, 1);
            step(&mut view, editor);
            step(&mut view, KEY_S);
            let typed = show(&mut view, SIZE);
            for _ in 0..2 {
                let outcome = step(&mut view, INPUT_KEY_DELETE);
                assert_eq!(outcome, ProductInputOutcome::Unchanged);
            }
            assert!(show(&mut view, SIZE).pixels == typed.pixels);
            assert_eq!(store.load(ObjectId(1)).unwrap().unwrap().revision, 1);
        }
        for mut view in [NotesProductView::new(locale), open(locale, &[])] {
            assert_eq!(
                step(&mut view, INPUT_KEY_DELETE),
                ProductInputOutcome::Unchanged
            );
        }
    }
}

/// The question and the name of the note must be on screen for the second press
/// to count.
#[test]
fn a_surface_too_small_for_the_question_never_deletes() {
    for locale in LOCALES {
        let mut deleted_at = Vec::new();
        let sizes = (20..=480).step_by(4).map(|height| (320, height));
        for (width, height) in sizes.chain((20..=640).step_by(20).map(|width| (width, 200))) {
            let (mut view, store) = open_stored(locale, 2);
            show(&mut view, (width, height));
            press(&mut view, INPUT_KEY_DELETE);
            let canvas = show(&mut view, (width, height));
            press(&mut view, INPUT_KEY_DELETE);
            let deleted = store.list(false).unwrap().len() == 1;
            let margin = (i32::from(width.min(height)) / 16).clamp(8, 24);
            let room = i32::from(width) - 2 * (margin + super::CARD_PADDING);
            let question = view.localizer.text("product.delete_confirm");
            let readable = room >= super::MIN_TEXT_WIDTH
                && find(&canvas, "N", ColorRole::TextPrimary).is_some()
                && super::wrap_text(question, room)
                    .iter()
                    .all(|line| find(&canvas, line.trim_start(), ColorRole::Danger).is_some());
            assert_eq!(deleted, readable, "{locale:?} {width}x{height}");
            if deleted {
                deleted_at.push((width, height));
            }
        }
        // At a height of 100 the body gives way to the title.
        for size in [
            (320, 200),
            (320, 164),
            (320, 100),
            (240, 200),
            (320, 480),
            (640, 200),
        ] {
            assert!(deleted_at.contains(&size), "{locale:?} {size:?}");
        }
        assert!(!deleted_at.contains(&(320, 20)) && !deleted_at.contains(&(20, 200)));
    }
}

#[test]
fn shrinking_notes_withdraws_a_visible_delete_confirmation_until_it_fits_again() {
    for locale in LOCALES {
        let (mut view, store) = open_stored(locale, 2);
        show(&mut view, SIZE);
        let delete = control(&view, Some(INPUT_KEY_DELETE));
        assert_eq!(
            click(&mut view, delete.x, delete.y),
            ProductInputOutcome::Refresh
        );
        assert!(shows(&mut view, "product.delete_confirm"));
        let original = store.load(ObjectId(2)).unwrap().unwrap();

        show(&mut view, (320, 20));
        assert!(view
            .pointer_controls
            .iter()
            .all(|control| control.code != Some(INPUT_KEY_DELETE)));
        let hidden_confirmation = press(&mut view, INPUT_KEY_DELETE);
        assert_eq!(store.load(ObjectId(2)).unwrap().unwrap(), original);
        assert_eq!(hidden_confirmation, ProductInputOutcome::Unchanged);

        assert!(shows(&mut view, "product.delete_confirm"));
        let confirm = control(&view, Some(INPUT_KEY_DELETE));
        assert_eq!(
            click(&mut view, confirm.x, confirm.y),
            ProductInputOutcome::Refresh
        );
        let trashed = store.load(ObjectId(2)).unwrap().unwrap();
        assert!(trashed.deleted);
        assert_eq!(trashed.blocks, original.blocks);
        assert_eq!(trashed.revision, original.revision + 1);
    }
}

#[test]
fn the_question_names_its_keys_and_the_hint_never_displaces_the_others() {
    for locale in LOCALES {
        for size in [(640, 480), (320, 200), (240, 200)] {
            let (mut view, _) = open_stored(locale, 2);
            let text = |view: &NotesProductView, key| view.localizer.text(key).to_owned();
            let hint = text(&view, "product.delete_hint");
            let reading = show(&mut view, size);
            assert!(
                has_hint(&reading, &hint) || size != (640, 480),
                "{locale:?}"
            );
            assert!(has_hint(&reading, &text(&view, "product.new_note_hint")));
            press(&mut view, INPUT_KEY_DELETE);
            let asked = show(&mut view, size);
            for key in ["product.delete_hint", "product.cancel_hint"] {
                assert!(
                    has_hint(&asked, &text(&view, key)),
                    "{locale:?} {size:?} {key}"
                );
            }
            for key in ["product.close_hint", "product.new_note_hint"] {
                assert!(
                    !has_hint(&asked, &text(&view, key)),
                    "{locale:?} {size:?} {key}"
                );
            }
        }
        // Nothing to delete, nothing offered.
        let empty = open(locale, &[]);
        let hint = empty.localizer.text("product.delete_hint").to_owned();
        assert!(!has_hint(&draw(&empty, 640, 480), &hint));
    }
}

/// Answers a commit as `answer` does.
struct AnsweringStore {
    inner: InMemoryNoteStore,
    commits: Mutex<usize>,
    answer: fn(&InMemoryNoteStore, &NoteDocument, u64) -> Result<NoteDocument, StoreError>,
}

impl NoteStore for AnsweringStore {
    fn list(&self, include_deleted: bool) -> Result<Vec<NoteSummary>, StoreError> {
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

#[test]
fn a_note_leaves_the_list_only_when_the_storage_confirms_it() {
    type Answer = fn(&InMemoryNoteStore, &NoteDocument, u64) -> Result<NoteDocument, StoreError>;
    let cases: [(&str, Answer, bool, usize); 5] = [
        (
            "refused",
            |_, _, _| Err(StoreError::Io("synthetic".into())),
            false,
            2,
        ),
        // The write arrived although the answer was an error: read once, done.
        (
            "written, then an error",
            |inner, note, expected| {
                inner.commit(note, expected)?;
                Err(StoreError::Io("synthetic".into()))
            },
            true,
            1,
        ),
        // Changed elsewhere in the meantime: that change is not deleted.
        (
            "changed elsewhere",
            |inner, note, expected| {
                let mut other = inner.load(note.id)?.unwrap();
                if other.revision == expected {
                    other.title = "Changed".to_owned();
                    inner.commit(&other, expected)?;
                }
                inner.commit(note, expected)
            },
            false,
            2,
        ),
        // The answer is a note that is not in the trash.
        (
            "wrong answer",
            |inner, note, _| Ok(inner.load(note.id)?.unwrap()),
            false,
            2,
        ),
        // After an unknown outcome nothing more is written.
        (
            "unknown",
            |_, _, _| Err(StoreError::OutcomeUnknown),
            false,
            1,
        ),
    ];
    for locale in LOCALES {
        for (case, answer, removed, commits) in cases {
            let inner = InMemoryNoteStore::new();
            for id in 1..=2 {
                inner.commit(&titled(id), 0).unwrap();
            }
            let store = Arc::new(AnsweringStore {
                inner,
                commits: Mutex::new(0),
                answer,
            });
            let mut view = NotesProductView::with_store(locale, store.clone());
            step(&mut view, INPUT_KEY_DELETE);
            let outcome = step(&mut view, INPUT_KEY_DELETE);
            if removed {
                assert_eq!(outcome, ProductInputOutcome::Refresh, "{case}");
                assert_eq!(selected_title(&view), Some("Note 1"), "{case}");
                assert_eq!(*store.commits.lock().unwrap(), commits, "{case}");
                continue;
            }
            assert_eq!(outcome, ProductInputOutcome::SaveRejected, "{case}");
            assert!(shows(&mut view, "product.delete_rejected"), "{case}");
            // The note stays, as the storage has it now.
            let stored = store.inner.load(ObjectId(2)).unwrap().unwrap();
            assert_eq!(view.selected_document.as_ref(), Some(&stored), "{case}");
            let changed = case == "changed elsewhere";
            let title = if changed { "Changed" } else { "Note 2" };
            assert_eq!(selected_title(&view), Some(title), "{case}");
            assert_eq!(view.notes.len(), 2, "{case}");
            // The message goes with the next key. Trying again asks again.
            step(&mut view, INPUT_KEY_DELETE);
            assert!(!shows(&mut view, "product.delete_rejected"), "{case}");
            assert!(shows(&mut view, "product.delete_confirm"), "{case}");
            step(&mut view, INPUT_KEY_DELETE);
            assert!(shows(&mut view, "product.delete_rejected"), "{case}");
            assert_eq!(*store.commits.lock().unwrap(), commits, "{case}");
        }
    }
}

#[test]
fn the_owner_channel_carries_the_delete_without_a_new_request() {
    let (client, mut peer) = UnixStream::pair().unwrap();
    let store = Arc::new(InMemoryNoteStore::new());
    for id in 1..=2 {
        store.commit(&titled(id), 0).unwrap();
    }
    let owned = store.clone();
    let owner = thread::spawn(move || {
        while let Ok(request) = read_request(&mut peer) {
            write_reply(&mut peer, &dispatch(&*owned, request)).unwrap();
        }
    });
    let channel = Arc::new(OwnerChannelNoteStore::new(client).unwrap());
    let mut view = NotesProductView::with_store(Locale::EnUs, channel);
    step(&mut view, INPUT_KEY_DELETE);
    step(&mut view, INPUT_KEY_DELETE);
    assert_eq!(selected_title(&view), Some("Note 1"));
    drop(view);
    owner.join().unwrap();
    assert!(store.load(ObjectId(2)).unwrap().unwrap().deleted);
    assert_eq!(store.list(false).unwrap().len(), 1);
}

/// Titles of which nothing identifies the note on the screen: none at all, only
/// spaces, and characters the font has no glyph for.
const NAMELESS: [&str; 5] = ["", "   ", "\u{3000}\t ", "\n", "\u{200b}\u{e000}"];

fn open_nameless(locale: Locale, title: &str) -> (NotesProductView, Arc<InMemoryNoteStore>) {
    let store = Arc::new(InMemoryNoteStore::new());
    for id in 1..=3 {
        let mut note = titled(id);
        if id > 1 {
            note.title = title.to_owned();
        }
        store.commit(&note, 0).unwrap();
    }
    (NotesProductView::with_store(locale, store.clone()), store)
}

#[test]
fn a_blank_title_is_shown_as_untitled_until_it_is_edited() {
    for locale in LOCALES {
        for title in &NAMELESS[..4] {
            let (mut view, store) = open_nameless(locale, title);
            let untitled = view.localizer.text("product.untitled").to_owned();
            let shown = |view: &mut NotesProductView| {
                find(&show(view, SIZE), &untitled, ColorRole::TextSecondary).is_some()
            };
            assert!(shown(&mut view), "{locale:?} {title:?}");
            step(&mut view, INPUT_KEY_DELETE);
            assert!(shown(&mut view), "{locale:?} {title:?}");
            step(&mut view, INPUT_KEY_ESCAPE);
            // The name is only drawn. Editing starts from the saved title.
            step(&mut view, INPUT_KEY_ENTER);
            assert_eq!(view.title_draft.as_deref(), Some(*title));
            let editing = show(&mut view, SIZE);
            for ink in [ColorRole::TextPrimary, ColorRole::TextSecondary] {
                assert!(
                    find(&editing, &untitled, ink).is_none(),
                    "{locale:?} {title:?}"
                );
            }
            step(&mut view, INPUT_KEY_ESCAPE);
            assert_eq!(store.load(ObjectId(3)).unwrap().unwrap().title, *title);
        }
        // Spaces before a title do not hide it.
        let (mut view, _) = open_nameless(locale, &format!("{}Plan", " ".repeat(80)));
        let canvas = show(&mut view, SIZE);
        assert!(find(&canvas, "Plan", ColorRole::TextPrimary).is_some());
    }
}

/// Without a readable title, the place in the list has to be on screen, whole,
/// together with the question.
#[test]
fn a_note_without_a_readable_title_is_deleted_only_by_its_place_in_the_list() {
    for locale in LOCALES {
        // Blank, line break and missing glyphs. The other blanks draw the same.
        for title in [NAMELESS[1], NAMELESS[3], NAMELESS[4]] {
            let mut deleted_at = Vec::new();
            let sizes = (20..=480)
                .step_by(8)
                .chain([164, 480])
                .map(|height| (320, height));
            for (width, height) in sizes.chain((20..=640).step_by(10).map(|width| (width, 200))) {
                let (mut view, store) = open_nameless(locale, title);
                show(&mut view, (width, height));
                press(&mut view, INPUT_KEY_DOWN);
                show(&mut view, (width, height));
                press(&mut view, INPUT_KEY_DELETE);
                let canvas = show(&mut view, (width, height));
                press(&mut view, INPUT_KEY_DELETE);
                let left: Vec<_> = view.notes.iter().map(|note| note.id.0).collect();
                let deleted = store.list(false).unwrap().len() == 2;
                assert_eq!(left == [3, 1], deleted);

                let margin = (i32::from(width.min(height)) / 16).clamp(8, 24);
                let room = i32::from(width) - 2 * (margin + super::CARD_PADDING);
                let place = format!("{} 2/3 r1", view.localizer.text("product.note_position"));
                let question = view.localizer.text("product.delete_confirm");
                let readable = room >= super::MIN_TEXT_WIDTH
                    && find(&canvas, &place, ColorRole::TextSecondary).is_some()
                    && super::wrap_text(question, room)
                        .iter()
                        .all(|line| find(&canvas, line.trim_start(), ColorRole::Danger).is_some());
                let context = format!("{locale:?} {title:?} {width}x{height}");
                assert_eq!(deleted, readable, "{context}");
                if deleted {
                    deleted_at.push((width, height));
                    let untitled = view.localizer.text("product.untitled");
                    let named = find(&canvas, untitled, ColorRole::TextSecondary).is_some();
                    assert_eq!(named, title.trim().is_empty(), "{context}");
                }
            }
            for size in [(320, 200), (320, 164), (240, 200), (320, 480), (640, 200)] {
                assert!(
                    deleted_at.contains(&size),
                    "{locale:?} {title:?} {size:?} {deleted_at:?}"
                );
            }
        }
    }
}
