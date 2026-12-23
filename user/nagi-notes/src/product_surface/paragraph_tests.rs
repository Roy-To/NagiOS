//! Going from one paragraph to the next while editing, and adding paragraphs.

use super::caret_tests::{caret, draft, press_all};
use super::layout_tests::{find, has_hint, note, open, press, show, LOCALES};
use super::refusal_tests::{heading_and_paragraph, through_owner};
use super::{
    lookup_glyph, ColorRole, NotesProductCanvas, NotesProductView, OptionalHints,
    ProductInputOutcome, Refusal, CARD_PADDING, EDITED_BODY_LINES,
};
use crate::{Block, BlockKind, InMemoryNoteStore, Locale, NoteDocument, NoteStore, ObjectId};
use nagi_abi::{INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB, INPUT_KEY_UP};
use std::collections::BTreeSet;

const BACKSPACE: u16 = 14;
const KEY_A: u16 = 30;
const KEY_S: u16 = 31;
const SPACE: u16 = 57;
const HINT: &str = "product.next_paragraph_hint";

use ProductInputOutcome::{Refresh, SaveRejected, Unchanged};

fn paragraphs(texts: &[&str]) -> NoteDocument {
    let mut note = note(1, None);
    for (index, text) in texts.iter().enumerate() {
        note.blocks.push(Block::new(
            ObjectId(0x1001 + index as u64),
            BlockKind::Paragraph((*text).to_owned()),
        ));
    }
    note
}

fn stored(store: &InMemoryNoteStore) -> NoteDocument {
    store.load(ObjectId(1)).unwrap().unwrap()
}

fn texts(note: &NoteDocument) -> Vec<String> {
    note.blocks.iter().map(Block::search_text).collect()
}

/// The storage has these texts, and so has the app after it is opened again.
fn assert_stored(store: &InMemoryNoteStore, view: &NotesProductView, expected: &[&str]) {
    let saved = stored(store);
    assert_eq!(texts(&saved), expected);
    assert_eq!(view.selected_document.as_ref(), Some(&saved));
    let ids: BTreeSet<_> = saved.blocks.iter().map(|block| block.id.0).collect();
    assert_eq!(ids.len(), saved.blocks.len());
}

#[test]
fn tab_saves_each_paragraph_and_goes_to_the_next() {
    through_owner(
        Locale::EnUs,
        &[paragraphs(&["a", "b", "c"])],
        |view, store| {
            let original = stored(store);
            press_all(view, &[INPUT_KEY_TAB, KEY_S]);
            assert_eq!(press(view, INPUT_KEY_TAB), Refresh);
            assert_eq!((draft(view), view.caret), ("b", 1));
            assert_stored(store, view, &["as", "b", "c"]);

            // Nothing is written for a paragraph that was only passed.
            let revision = stored(store).revision;
            assert_eq!(press(view, INPUT_KEY_TAB), Refresh);
            assert_eq!(draft(view), "c");
            assert_eq!(stored(store).revision, revision);

            press_all(view, &[KEY_A, INPUT_KEY_ENTER]);
            assert!(view.body_draft.is_none());
            assert_stored(store, view, &["as", "b", "ca"]);
            let ids = |note: &NoteDocument| note.blocks.iter().map(|b| b.id).collect::<Vec<_>>();
            assert_eq!(ids(&stored(store)), ids(&original));
        },
    );
}

#[test]
fn tab_after_the_last_paragraph_adds_one_once_it_has_text() {
    through_owner(Locale::JaJp, &[paragraphs(&["a"])], |view, store| {
        press_all(view, &[INPUT_KEY_TAB, INPUT_KEY_TAB]);
        assert_eq!((draft(view), view.caret), ("", 0));
        assert_eq!(stored(store).revision, 1);

        // Tab, Enter and Escape on an empty new paragraph write nothing.
        assert_eq!(press(view, INPUT_KEY_TAB), Unchanged);
        press(view, SPACE);
        assert_eq!(press(view, INPUT_KEY_TAB), Unchanged);
        assert_eq!(press(view, INPUT_KEY_ENTER), Refresh);
        assert!(view.body_draft.is_none());
        press_all(
            view,
            &[INPUT_KEY_TAB, INPUT_KEY_TAB, KEY_S, INPUT_KEY_ESCAPE],
        );
        assert!(view.body_draft.is_none());
        assert_eq!(stored(store).revision, 1);
        assert_stored(store, view, &["a"]);

        // Two in a row, the first saved with Tab and the second with Enter.
        press_all(view, &[INPUT_KEY_TAB, INPUT_KEY_TAB, KEY_S, INPUT_KEY_TAB]);
        assert_eq!(draft(view), "");
        assert_stored(store, view, &["a", "s"]);
        press_all(view, &[KEY_A, INPUT_KEY_ENTER]);
        assert!(view.body_draft.is_none());
        assert_stored(store, view, &["a", "s", "a"]);
        assert_eq!(stored(store).revision, 3);
    });
}

#[test]
fn other_kinds_of_content_are_passed_and_kept() {
    let mut mixed = heading_and_paragraph();
    let quote = |id, text: &str| Block::new(ObjectId(id), BlockKind::Quote(text.to_owned()));
    mixed.blocks.push(quote(0x2001, "between"));
    mixed.blocks.push(Block::new(
        ObjectId(0x2002),
        BlockKind::Paragraph("b".to_owned()),
    ));
    mixed.blocks.push(quote(0x2003, "last"));
    through_owner(Locale::EnUs, &[mixed], |view, store| {
        press_all(view, &[INPUT_KEY_TAB, INPUT_KEY_TAB]);
        assert_eq!(draft(view), "b");
        // The new paragraph is where the screen shows it: below the last one.
        press_all(view, &[INPUT_KEY_TAB, KEY_S]);
        let drawn = show(view, (640, 480));
        let row = |text| find(&drawn, text, ColorRole::TextPrimary).unwrap().1;
        assert!(row("between") < caret(&drawn).1 && caret(&drawn).1 < row("last"));
        press(view, INPUT_KEY_ENTER);
        assert_stored(store, view, &["Heading", "a", "between", "b", "s", "last"]);
    });
}

#[test]
fn an_empty_paragraph_is_left_as_the_storage_takes_it() {
    // The only paragraph can be empty, as in a new note. There is no use in
    // another one below it.
    through_owner(Locale::EnUs, &[paragraphs(&["a"])], |view, store| {
        press_all(view, &[INPUT_KEY_TAB, BACKSPACE, INPUT_KEY_TAB]);
        assert_stored(store, view, &[""]);
        assert_eq!((draft(view), view.new_paragraph_below), ("", None));
        press_all(view, &[KEY_S, INPUT_KEY_TAB, KEY_A, INPUT_KEY_ENTER]);
        assert_stored(store, view, &["s", "a"]);
    });
}

#[test]
fn an_emptied_paragraph_below_the_first_is_removed() {
    let remove = [INPUT_KEY_TAB, INPUT_KEY_TAB, BACKSPACE];
    // Enter shows the note without it. A blank one counts as empty.
    for blank in [&[][..], &[SPACE]] {
        through_owner(
            Locale::JaJp,
            &[paragraphs(&["a", "b", "c"])],
            |view, store| {
                press_all(view, &remove);
                press_all(view, blank);
                assert_eq!(press(view, INPUT_KEY_ENTER), Refresh);
                assert!(view.body_draft.is_none());
                assert_stored(store, view, &["a", "c"]);
                assert_eq!(stored(store).revision, 2);
            },
        );
    }
    // Tab goes on to the one that was below it.
    through_owner(
        Locale::EnUs,
        &[paragraphs(&["a", "b", "c"])],
        |view, store| {
            press_all(view, &remove);
            assert_eq!(press(view, INPUT_KEY_TAB), Refresh);
            assert_eq!((draft(view), view.new_paragraph_below), ("c", None));
            assert_stored(store, view, &["a", "c"]);
        },
    );
    // After the last one the text can go on in its place.
    through_owner(Locale::EnUs, &[paragraphs(&["a", "b"])], |view, store| {
        press_all(view, &remove);
        assert_eq!(press(view, INPUT_KEY_TAB), Refresh);
        assert_eq!((draft(view), view.caret), ("", 0));
        assert_stored(store, view, &["a"]);
        assert_eq!(press(view, INPUT_KEY_TAB), Unchanged);
        press_all(view, &[KEY_S, INPUT_KEY_ENTER]);
        assert_stored(store, view, &["a", "s"]);
    });
    // Escape removes nothing.
    through_owner(Locale::EnUs, &[paragraphs(&["a", "b"])], |view, store| {
        press_all(view, &remove);
        press(view, INPUT_KEY_ESCAPE);
        assert_stored(store, view, &["a", "b"]);
        assert_eq!(stored(store).revision, 1);
    });
    // Other content around it stays, and the text goes on between it.
    let mut mixed = heading_and_paragraph();
    let quote = |id, text: &str| Block::new(ObjectId(id), BlockKind::Quote(text.to_owned()));
    mixed.blocks.push(quote(0x2001, "between"));
    mixed.blocks.push(Block::new(
        ObjectId(0x2002),
        BlockKind::Paragraph("b".to_owned()),
    ));
    mixed.blocks.push(quote(0x2003, "last"));
    through_owner(Locale::EnUs, &[mixed], |view, store| {
        press_all(view, &remove);
        press(view, INPUT_KEY_TAB);
        assert_stored(store, view, &["Heading", "a", "between", "last"]);
        press_all(view, &[KEY_S, INPUT_KEY_ENTER]);
        assert_stored(store, view, &["Heading", "a", "between", "s", "last"]);
    });
}

#[test]
fn the_first_paragraph_is_never_removed() {
    // The stored form cannot keep it empty here, so the note stays as it is.
    for note in [paragraphs(&["a", "b"]), heading_and_paragraph()] {
        through_owner(Locale::EnUs, std::slice::from_ref(&note), |view, store| {
            press_all(view, &[INPUT_KEY_TAB, BACKSPACE]);
            press(view, INPUT_KEY_ENTER);
            let saved = stored(store);
            assert_eq!(saved.blocks.len(), note.blocks.len());
            assert_eq!(view.selected_document.as_ref(), Some(&saved));
        });
    }
}

#[test]
fn a_refused_save_keeps_the_paragraph_and_its_text() {
    // The stored form cannot keep an empty paragraph below a heading.
    through_owner(Locale::EnUs, &[heading_and_paragraph()], |view, store| {
        press_all(view, &[INPUT_KEY_TAB, BACKSPACE]);
        assert_eq!(press(view, INPUT_KEY_TAB), SaveRejected);
        assert_eq!(view.refusal, Some(Refusal::Unsupported));
        assert_eq!(draft(view), "");
        assert_eq!(texts(&stored(store)), ["Heading", "a"]);
    });
    // Another writer was faster than the new paragraph.
    through_owner(Locale::EnUs, &[paragraphs(&["a"])], |view, store| {
        press_all(view, &[INPUT_KEY_TAB, INPUT_KEY_TAB, KEY_S]);
        let mut other = stored(store);
        other.title = "Other".to_owned();
        store.commit(&other, other.revision).unwrap();
        for save in [INPUT_KEY_TAB, INPUT_KEY_ENTER] {
            assert_eq!(press(view, save), SaveRejected);
            assert_eq!(draft(view), "s");
        }
        assert_eq!(texts(&stored(store)), ["a"]);
        press(view, INPUT_KEY_ESCAPE);
        assert_eq!(view.selected_document, Some(stored(store)));
        assert_eq!(texts(&stored(store)), ["a"]);
    });
    // Without a change left to save, Tab shows what the storage has instead of
    // opening another paragraph of the old version.
    through_owner(Locale::EnUs, &[paragraphs(&["a", "b"])], |view, store| {
        press_all(view, &[INPUT_KEY_TAB, KEY_S]);
        let mut other = stored(store);
        other.title = "Other".to_owned();
        store.commit(&other, other.revision).unwrap();
        assert_eq!(press(view, INPUT_KEY_TAB), SaveRejected);
        press_all(view, &[BACKSPACE, INPUT_KEY_TAB]);
        assert!(view.body_draft.is_none());
        assert_eq!(view.selected_document, Some(stored(store)));
    });
}

#[test]
fn a_new_paragraph_is_drawn_on_its_own_line() {
    for locale in LOCALES {
        for size in [(640, 480), (320, 280), (240, 200)] {
            let mut view = open(locale, &[paragraphs(&["aaa"])]);
            press(&mut view, INPUT_KEY_TAB);
            let above = caret(&show(&mut view, size));
            press(&mut view, INPUT_KEY_TAB);
            let below = caret(&show(&mut view, size));
            assert!(
                below.0 < above.0 && below.1 > above.1,
                "{locale:?} {size:?}"
            );
            press(&mut view, KEY_A);
            let typed = caret(&show(&mut view, size));
            assert!(
                typed.0 > below.0 && typed.1 == below.1,
                "{locale:?} {size:?}"
            );
            // Up stays in the paragraph that is edited.
            press(&mut view, INPUT_KEY_UP);
            assert_eq!(caret(&show(&mut view, size)), below, "{locale:?} {size:?}");
        }
    }
}

#[test]
fn the_hint_shows_while_the_body_is_edited_and_costs_no_needed_line() {
    for locale in LOCALES {
        let mut view = open(locale, &[paragraphs(&["a"])]);
        let hint = view.localizer.text(HINT).to_owned();
        for character in hint.chars() {
            assert!(lookup_glyph(character).is_some(), "{character:?}");
        }
        assert!(!has_hint(&show(&mut view, (640, 480)), &hint));
        press(&mut view, INPUT_KEY_ENTER);
        assert!(!has_hint(&show(&mut view, (640, 480)), &hint));
        press_all(&mut view, &[INPUT_KEY_ESCAPE, INPUT_KEY_TAB]);
        for size in [(640, 480), (640, 320), (320, 480)] {
            assert!(
                has_hint(&show(&mut view, size), &hint),
                "{locale:?} {size:?}"
            );
        }
        for (width, height) in [(640, 200), (320, 200), (240, 200), (240, 280)] {
            show(&mut view, (width, height));
            let lines = view.body_extent.visible_lines;
            assert!(lines >= 3, "{lines} {locale:?} {width}x{height}");
        }
    }
}

#[test]
fn the_hint_takes_the_place_of_nothing_else() {
    for locale in LOCALES {
        for refusal in [None, Some(Refusal::Unconfirmed)] {
            let mut view = open(locale, &[paragraphs(&["a"])]);
            press(&mut view, INPUT_KEY_TAB);
            view.refusal = refusal;
            for width in [640i32, 480, 320, 240] {
                for height in 160..=480i32 {
                    let context = format!("{locale:?} {width}x{height} {refusal:?}");
                    let margin = (width.min(height) / 16).clamp(8, 24);
                    let text_width = width - (margin + CARD_PADDING) * 2;
                    let shown = NotesProductCanvas::arrange(&view, text_width, margin, height);
                    let without = NotesProductCanvas::arrange_with(
                        &view,
                        text_width,
                        margin,
                        height,
                        OptionalHints::default(),
                    );
                    assert_eq!(shown.parts, without.parts, "{context}");
                    let wanted = without.layout.body_lines.min(EDITED_BODY_LINES);
                    assert!(shown.layout.body_lines >= wanted, "{context}");
                }
            }
        }
    }
}
