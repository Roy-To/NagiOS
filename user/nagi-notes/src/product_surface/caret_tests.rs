//! Changing the title or body anywhere, not only at its end, with the keys the
//! product receives, and what the screen shows of it.

use super::layout_tests::{discard, draw, find, note, open, press, show, LOCALES};
use super::{
    color, rgba, text_advance, wrap_lines, ColorRole, NotesProductCanvas, NotesProductView,
    ProductInputOutcome, LIGHT_THEME, LINE_HEIGHT, MAX_BODY_INPUT_BYTES, MAX_TITLE_INPUT_BYTES,
};
use crate::{Block, BlockKind, InMemoryNoteStore, Locale, NoteDocument, NoteStore, ObjectId};
use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB, INPUT_KEY_UP};
use std::sync::Arc;

const BACKSPACE: u16 = 14;
const KEY_A: u16 = 30;
const KEY_S: u16 = 31;
const KEY_N: u16 = 49;
const HOME: u16 = 102;
const LEFT: u16 = 105;
const RIGHT: u16 = 106;
const END: u16 = 107;
const DELETE: u16 = 111;
const SIZES: [(u16, u16); 3] = [(640, 480), (320, 200), (240, 200)];

use ProductInputOutcome::{Refresh, SaveRejected, Unchanged};

fn titled(title: &str, body: &str) -> NoteDocument {
    let mut note = note(1, Some(body));
    note.title = title.to_owned();
    note
}

pub(super) fn draft(view: &NotesProductView) -> &str {
    view.title_draft
        .as_deref()
        .or(view.body_draft.as_ref().map(|(_, text)| text.as_str()))
        .expect("a field is being edited")
}

pub(super) fn press_all(view: &mut NotesProductView, codes: &[u16]) {
    for &code in codes {
        press(view, code);
    }
}

/// Where the caret is drawn: the only line of its height and width in the
/// focus colour. The position is that of the text beside it.
pub(super) fn caret(canvas: &NotesProductCanvas) -> (i32, i32) {
    let focus = rgba(color(LIGHT_THEME, ColorRole::Focus));
    let (width, height) = (i32::from(canvas.width), i32::from(canvas.height));
    let is_focus = |x: i32, y: i32| {
        let offset = ((y * width + x) * 4) as usize;
        (0..width).contains(&x)
            && (0..height).contains(&y)
            && canvas.pixels[offset..offset + 4] == focus
    };
    let mut found = Vec::new();
    for y in 0..height {
        for x in 0..width {
            if (y..y + 11).all(|y| is_focus(x, y) && !is_focus(x - 1, y) && !is_focus(x + 1, y))
                && !is_focus(x, y - 1)
                && !is_focus(x, y + 11)
            {
                found.push((x, y + 1));
            }
        }
    }
    assert_eq!(found.len(), 1, "carets: {found:?}");
    found[0]
}

/// The body lines on the screen, from the top, for a body of unlike lines.
fn shown_lines(canvas: &NotesProductCanvas, lines: &[String]) -> Vec<usize> {
    let shown = |line: &String| find(canvas, &line[1..], ColorRole::TextPrimary).is_some();
    (0..lines.len()).filter(|&i| shown(&lines[i])).collect()
}

#[test]
fn a_letter_in_the_middle_is_changed_and_saved() {
    for (field, title, body) in [
        (INPUT_KEY_ENTER, "Nas", "body"),
        (INPUT_KEY_TAB, "Title", "Nas"),
    ] {
        let store = Arc::new(InMemoryNoteStore::new());
        store.commit(&titled(title, body), 0).unwrap();
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        // Take the wrong "a" out and put two letters in its place.
        press_all(&mut view, &[field, LEFT, BACKSPACE, KEY_S, KEY_N]);
        assert_eq!(draft(&view), "Nsns");
        assert_eq!(press(&mut view, INPUT_KEY_ENTER), Refresh);
        let saved = store.load(ObjectId(1)).unwrap().unwrap();
        assert_eq!(saved.revision, 2);
        let text = if field == INPUT_KEY_ENTER {
            saved.title
        } else {
            saved.blocks[0].search_text()
        };
        assert_eq!(text, "Nsns");
    }
}

#[test]
fn the_caret_moves_by_whole_characters_and_stops_at_the_ends() {
    for field in [INPUT_KEY_ENTER, INPUT_KEY_TAB] {
        let mut view = open(Locale::JaJp, &[titled("a日b", "a日b")]);
        press(&mut view, field);
        assert_eq!(press(&mut view, RIGHT), Unchanged);
        assert_eq!(press(&mut view, END), Unchanged);
        assert_eq!(press(&mut view, DELETE), Unchanged);
        press_all(&mut view, &[LEFT, LEFT]);
        press(&mut view, KEY_A);
        assert_eq!(draft(&view), "aa日b");
        assert_eq!(press(&mut view, DELETE), Refresh);
        assert_eq!(draft(&view), "aab");
        assert_eq!(press(&mut view, HOME), Refresh);
        assert_eq!(press(&mut view, HOME), Unchanged);
        assert_eq!(press(&mut view, LEFT), Unchanged);
        assert_eq!(press(&mut view, BACKSPACE), Unchanged);
        press(&mut view, KEY_S);
        assert_eq!(draft(&view), "saab");
        press_all(&mut view, &[RIGHT, BACKSPACE, END, KEY_N]);
        assert_eq!(draft(&view), "sabn");
    }
}

#[test]
fn every_edit_starts_at_the_end_of_its_own_text() {
    let mut view = open(Locale::EnUs, &[titled("Long title", "ab")]);
    // Leave the caret early in one field, and open the other or the same one.
    press_all(&mut view, &[INPUT_KEY_TAB, HOME, INPUT_KEY_ESCAPE]);
    press_all(&mut view, &[INPUT_KEY_ENTER, KEY_A]);
    assert_eq!(draft(&view), "Long titlea");
    discard(&mut view);
    press_all(&mut view, &[INPUT_KEY_TAB, KEY_S]);
    assert_eq!(draft(&view), "abs");
    discard(&mut view);
    press_all(&mut view, &[KEY_N, KEY_S, HOME, KEY_A]);
    assert_eq!(draft(&view), "as");
    press_all(&mut view, &[INPUT_KEY_ENTER, INPUT_KEY_TAB, KEY_N]);
    assert_eq!(draft(&view), "n");
}

#[test]
fn a_refused_edit_keeps_the_caret_and_its_reason() {
    for (field, limit) in [
        (INPUT_KEY_ENTER, MAX_TITLE_INPUT_BYTES),
        (INPUT_KEY_TAB, MAX_BODY_INPUT_BYTES),
    ] {
        let full = "b".repeat(limit);
        let mut view = open(Locale::EnUs, &[titled(&full, &full)]);
        press_all(&mut view, &[field, HOME]);
        assert_eq!(press(&mut view, KEY_A), SaveRejected);
        // Moving does not answer the reason, making room does.
        press(&mut view, RIGHT);
        assert!(view.refusal.is_some());
        assert_eq!(press(&mut view, DELETE), Refresh);
        assert!(view.refusal.is_none());
        press(&mut view, KEY_A);
        assert_eq!(draft(&view), format!("ba{}", &full[2..]));
        assert_eq!(press(&mut view, KEY_A), SaveRejected);
        press_all(&mut view, &[BACKSPACE, KEY_S]);
        assert_eq!(draft(&view), format!("bs{}", &full[2..]));
    }

    let mut view = open(Locale::EnUs, &[titled("  ", "body")]);
    press_all(&mut view, &[INPUT_KEY_ENTER, LEFT]);
    assert_eq!(press(&mut view, INPUT_KEY_ENTER), SaveRejected);
    press(&mut view, KEY_A);
    assert_eq!(draft(&view), " a ");
}

#[test]
fn a_long_title_shows_the_text_on_both_sides_of_the_caret() {
    // Unlike neighbours, so that a wrong part of the title cannot pass.
    let title: String = ('a'..='z').chain('A'..='Z').chain('0'..='9').collect();
    for size in SIZES {
        let mut view = open(Locale::EnUs, &[titled(&title, "body")]);
        press(&mut view, INPUT_KEY_ENTER);
        for at in (0..=title.len()).rev() {
            let canvas = show(&mut view, size);
            let (x, y) = caret(&canvas);
            let before = &title[at.saturating_sub(5)..at];
            // The caret covers the edge of the letter right after it.
            let after = &title[(at + 1).min(title.len())..(at + 5).min(title.len())];
            let context = format!("{size:?} {at}");
            for (text, left) in [(before, x - text_advance(before)), (after, x + 7)] {
                if !text.is_empty() {
                    let place = find(&canvas, text, ColorRole::TextPrimary);
                    assert_eq!(place, Some((left, y)), "{text} {context}");
                }
            }
            press(&mut view, LEFT);
        }
    }
}

/// Sixteen unlike lines, each short enough for every size.
fn lines() -> Vec<String> {
    ('a'..='p').map(|c| format!("{c}{c}{c}")).collect()
}

#[test]
fn the_caret_stays_on_the_screen_of_a_long_body() {
    for locale in LOCALES {
        for size in [(640, 320), (320, 320), (240, 360), (240, 200)] {
            let lines = lines();
            let mut view = open(locale, &[note(1, Some(&lines.join("\n")))]);
            press(&mut view, INPUT_KEY_TAB);
            let first = show(&mut view, size);
            let mut window = shown_lines(&first, &lines);
            // The lowest one has room for a single line.
            let several = window.len() > 1 || size.1 == 200;
            assert!(several && window.len() < lines.len(), "{size:?} {window:?}");
            assert_eq!(window.last(), Some(&15));
            for (key, targets) in [
                (INPUT_KEY_UP, (0..15).rev().collect::<Vec<_>>()),
                (INPUT_KEY_DOWN, (1..16).collect()),
            ] {
                for line in targets {
                    assert_eq!(press(&mut view, key), Refresh);
                    let canvas = show(&mut view, size);
                    let context = format!("{locale:?} {size:?} {key} {line}");
                    let (x, y) = caret(&canvas);
                    let place = find(&canvas, &lines[line], ColorRole::TextPrimary);
                    assert_eq!(place, Some((x - 21, y)), "{context}");
                    // The text only moves when the caret would leave it.
                    let now = shown_lines(&canvas, &lines);
                    if window.contains(&line) {
                        assert_eq!(now, window, "{context}");
                    }
                    window = now;
                }
            }
            // Drawing again without a key changes nothing.
            let again = show(&mut view, size);
            assert_eq!(again.pixels, show(&mut view, size).pixels);
            // Editing again starts at the end, wherever the last edit was left.
            press_all(&mut view, &[HOME]);
            show(&mut view, size);
            press(&mut view, INPUT_KEY_ESCAPE);
            show(&mut view, size);
            press(&mut view, INPUT_KEY_TAB);
            assert_eq!(show(&mut view, size).pixels, first.pixels);
        }
    }
}

#[test]
fn up_and_down_keep_the_column_across_short_and_wrapped_lines() {
    let size = (240, 480);
    let width = 240 - 15 * 2 - 32;
    let wrapped = "abcdefghij".repeat(6);
    let body = format!("0123456789\nab\n{wrapped}\nxyzxyzxyzx");
    let rows = wrap_lines(&body, width);
    assert!(rows.len() > 5, "the long line takes several rows");
    let mut view = open(Locale::EnUs, &[note(1, Some(&body))]);
    press_all(&mut view, &[INPUT_KEY_TAB, HOME]);
    press_all(&mut view, &[RIGHT; 7]);
    let (left, top) = caret(&show(&mut view, size));
    let mut places = vec![(left, top)];
    for _ in 1..rows.len() {
        assert_eq!(press(&mut view, INPUT_KEY_DOWN), Refresh);
        places.push(caret(&show(&mut view, size)));
    }
    for (row, place) in places.iter().enumerate() {
        let short = i32::from(row == 1) * 5 * 7;
        let expected = (left - short, top + row as i32 * LINE_HEIGHT);
        assert_eq!(*place, expected, "row {row}");
    }
    // Below the last row is the end; the way back is the same.
    assert_eq!(press(&mut view, INPUT_KEY_DOWN), Refresh);
    assert_eq!(press(&mut view, INPUT_KEY_DOWN), Unchanged);
    press_all(&mut view, &[HOME, RIGHT, RIGHT]);
    press_all(&mut view, &[INPUT_KEY_UP]);
    press(&mut view, KEY_S);
    assert_eq!(draft(&view), format!("s{body}"));
}

#[test]
fn moving_or_typing_in_a_line_sets_a_new_column() {
    let body = "abcdefgh\nab\nabcdefgh";
    for (keys, typed) in [
        // Without another key, the last line is reached where the first was left.
        (&[][..], "abcdefgh\nab\nabcdefsgh"),
        (&[LEFT], "abcdefgh\nab\nasbcdefgh"),
        (&[LEFT, RIGHT], "abcdefgh\nab\nabscdefgh"),
        (&[KEY_A], "abcdefgh\naba\nabcsdefgh"),
        (&[BACKSPACE], "abcdefgh\na\nasbcdefgh"),
    ] {
        let mut view = open(Locale::EnUs, &[note(1, Some(body))]);
        press_all(&mut view, &[INPUT_KEY_TAB, HOME]);
        press_all(&mut view, &[RIGHT; 6]);
        show(&mut view, (640, 480));
        press(&mut view, INPUT_KEY_DOWN);
        press_all(&mut view, keys);
        press_all(&mut view, &[INPUT_KEY_DOWN, KEY_S]);
        assert_eq!(draft(&view), typed, "{keys:?}");
    }
}

#[test]
fn a_full_row_ends_before_the_start_of_the_next_one() {
    let size = (240, 480);
    let width = 240 - 15 * 2 - 32;
    let row = (width / 7) as usize;
    let body = "a".repeat(row) + &"b".repeat(row) + "\n" + &"c".repeat(row);
    let mut view = open(Locale::EnUs, &[note(1, Some(&body))]);
    press(&mut view, INPUT_KEY_TAB);
    let (_, bottom) = caret(&show(&mut view, size));
    // From the end of the last row, up twice: into the first row, not past it.
    for up in 1..=2 {
        press(&mut view, INPUT_KEY_UP);
        let (_, y) = caret(&show(&mut view, size));
        assert_eq!(y, bottom - up * LINE_HEIGHT);
    }
    press(&mut view, KEY_S);
    let typed = draft(&view).find('s').unwrap();
    assert_eq!(typed, row - 1);
    // The start of a wrapped row is drawn there, where the letter will go.
    let mut other = open(Locale::EnUs, &[note(1, Some(&body))]);
    press_all(&mut other, &[INPUT_KEY_TAB, HOME]);
    let (left, top) = caret(&show(&mut other, size));
    press_all(&mut other, &vec![RIGHT; row]);
    assert_eq!(caret(&show(&mut other, size)), (left, top + LINE_HEIGHT));
}

#[test]
fn only_the_edited_paragraph_changes_between_other_blocks() {
    let mut mixed = note(1, Some("ab\nba"));
    let block = |id, text: &str| {
        let text = text.to_owned();
        Block::new(ObjectId(id), BlockKind::Heading { level: 2, text })
    };
    mixed.blocks.insert(0, block(0x2000, "Above"));
    mixed.blocks.push(block(0x2001, "Below"));
    let mut view = open(Locale::EnUs, &[mixed]);
    press(&mut view, INPUT_KEY_TAB);
    let canvas = show(&mut view, (640, 480));
    let above = find(&canvas, "Above", ColorRole::TextPrimary).unwrap();
    assert_eq!(caret(&canvas), (above.0 + 14, above.1 + 2 * LINE_HEIGHT));
    press(&mut view, INPUT_KEY_UP);
    let place = caret(&show(&mut view, (640, 480)));
    assert_eq!(place, (above.0 + 14, above.1 + LINE_HEIGHT));
    // Up again goes to the start of the paragraph and never above it.
    assert_eq!(press(&mut view, INPUT_KEY_UP), Refresh);
    assert_eq!(press(&mut view, INPUT_KEY_UP), Unchanged);
    let place = caret(&show(&mut view, (640, 480)));
    assert_eq!(place, (above.0, above.1 + LINE_HEIGHT));
    press_all(&mut view, &[DELETE, INPUT_KEY_ENTER]);
    let saved = view.selected_document.as_ref().unwrap();
    let texts: Vec<_> = saved.blocks.iter().map(Block::search_text).collect();
    assert_eq!(texts, ["Above", "b\nba", "Below"]);
}

#[test]
fn delete_and_arrows_keep_their_meaning_while_reading() {
    let mut view = open(Locale::EnUs, &[titled("One", "a"), note(2, Some("b"))]);
    for key in [LEFT, RIGHT, HOME, END] {
        assert_eq!(press(&mut view, key), Unchanged);
    }
    press(&mut view, INPUT_KEY_DOWN);
    assert_eq!(view.selected_index, 1);
    // In a field, Delete never asks to delete the note.
    press_all(&mut view, &[INPUT_KEY_TAB, HOME, DELETE, DELETE, DELETE]);
    assert_eq!(draft(&view), "");
    let canvas = draw(&view, 640, 480);
    let question = view.localizer.text("product.delete_confirm");
    assert!(find(&canvas, question, ColorRole::Danger).is_none());
    discard(&mut view);
    assert_eq!(view.notes.len(), 2);
    show(&mut view, (640, 480));
    press(&mut view, DELETE);
    show(&mut view, (640, 480));
    press(&mut view, DELETE);
    assert_eq!(view.notes.len(), 1);
}

#[test]
fn a_wide_title_character_remains_visible_after_the_caret() {
    let title = "ab検";
    let budget = text_advance("bbb");
    let (caret, visible) = super::window_around(title, 2, budget);
    assert_eq!(caret, 2);
    assert_eq!(&title[visible], "b検");
}
