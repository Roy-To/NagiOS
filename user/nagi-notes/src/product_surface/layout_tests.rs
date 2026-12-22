//! Layout of the product screen on small surfaces, and the key hints per state.

use super::{
    color, glyph, rgba, wrap_lines, ColorRole, NotesProductCanvas, NotesProductView,
    ProductInputOutcome, LIGHT_THEME,
};
use crate::{
    Block, BlockKind, InMemoryNoteStore, Locale, NoteDocument, NoteStore, ObjectId, Timestamp,
};
use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB};
use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind};
use std::sync::Arc;

const LOCALES: [Locale; 2] = [Locale::EnUs, Locale::JaJp];
const KEY_A: u16 = 30;
const KEY_S: u16 = 31;

fn press(view: &mut NotesProductView, code: u16) -> ProductInputOutcome {
    view.apply_input(SurfaceInputEvent {
        surface_id: 1,
        surface_generation: 1,
        focus_generation: 1,
        sequence: 1,
        kind: SurfaceInputKind::Key {
            code,
            pressed: true,
        },
    })
}

fn note(id: u64, body: Option<&str>) -> NoteDocument {
    let mut note = NoteDocument::new(ObjectId(id), "Title", Timestamp(id));
    note.blocks.extend(
        body.map(|text| Block::new(ObjectId(id + 0x1000), BlockKind::Paragraph(text.to_owned()))),
    );
    note
}

fn open(locale: Locale, notes: &[NoteDocument]) -> NotesProductView {
    let store = InMemoryNoteStore::new();
    for note in notes {
        store.commit(note, 0).unwrap();
    }
    NotesProductView::with_store(locale, Arc::new(store))
}

fn draw(view: &NotesProductView, width: u16, height: u16) -> NotesProductCanvas {
    let mut canvas = NotesProductCanvas::for_assignment(width, height).unwrap();
    canvas.render(view);
    canvas
}

fn pixel(canvas: &NotesProductCanvas, x: i32, y: i32) -> Option<[u8; 4]> {
    if x < 0 || y < 0 || x >= i32::from(canvas.width) || y >= i32::from(canvas.height) {
        return None;
    }
    let offset = (y as usize * usize::from(canvas.width) + x as usize) * 4;
    canvas.pixels[offset..offset + 4].try_into().ok()
}

fn role(role: ColorRole) -> [u8; 4] {
    rgba(color(LIGHT_THEME, role))
}

/// Whether all of `text` can be read at this position: its glyphs are complete
/// and nothing else is drawn between them.
fn readable_at(canvas: &NotesProductCanvas, text: &str, ink: [u8; 4], x: i32, y: i32) -> bool {
    let mut left = x;
    for character in text.chars() {
        let glyph = glyph(character);
        for row in 0..9 {
            for column in 0..i32::from(glyph.advance) {
                let set = row < i32::from(glyph.height)
                    && column < i32::from(glyph.width)
                    && glyph.rows[row as usize] & (1 << (i32::from(glyph.width) - 1 - column)) != 0;
                let expected = if set { ink } else { role(ColorRole::Surface) };
                if pixel(canvas, left + column, y + row) != Some(expected) {
                    return false;
                }
            }
        }
        left += i32::from(glyph.advance);
    }
    true
}

fn find(canvas: &NotesProductCanvas, text: &str, ink: ColorRole) -> Option<(i32, i32)> {
    let ink = role(ink);
    let first = glyph(text.chars().next()?);
    let row = first.rows.iter().position(|&bits| bits != 0)?;
    let column = i32::from(first.width) - 1 - first.rows[row].ilog2() as i32;
    let width = usize::from(canvas.width);
    canvas
        .pixels
        .chunks_exact(4)
        .enumerate()
        .filter(|(_, actual)| *actual == ink)
        .map(|(index, _)| {
            (
                (index % width) as i32 - column,
                (index / width) as i32 - row as i32,
            )
        })
        .find(|&(x, y)| readable_at(canvas, text, ink, x, y))
}

fn has_hint(canvas: &NotesProductCanvas, text: &str) -> bool {
    [ColorRole::TextSecondary, ColorRole::TextDisabled]
        .into_iter()
        .any(|ink| find(canvas, text, ink).is_some())
}

fn margin(width: u16, height: u16) -> i32 {
    (i32::from(width.min(height)) / 16).clamp(8, 24)
}

/// Text stays inside the card's padding and nothing is drawn beside the card.
fn assert_inside_card(canvas: &NotesProductCanvas, context: &str) {
    let margin = margin(canvas.width, canvas.height);
    let (width, height) = (i32::from(canvas.width), i32::from(canvas.height));
    let background = Some(role(ColorRole::Canvas));
    let right = width - margin;
    // The screen heading above the card may use the card's full width.
    let card_top = (0..height)
        .find(|&y| pixel(canvas, margin, y) == Some(role(ColorRole::Border)))
        .unwrap_or(height);
    for y in 0..height {
        for x in (0..margin.min(width)).chain(right.max(0)..width) {
            assert_eq!(pixel(canvas, x, y), background, "({x}, {y}) {context}");
        }
        if y < card_top {
            continue;
        }
        // Focus frames may use some of the padding, but text may not.
        for x in (right - 11).max(0)..right - 1 {
            let actual = pixel(canvas, x, y);
            assert!(
                actual == background
                    || actual == Some(role(ColorRole::Surface))
                    || actual == Some(role(ColorRole::Border)),
                "({x}, {y}) {context}"
            );
        }
    }
    for y in (height - margin).max(0)..height {
        for x in 0..width {
            assert_eq!(pixel(canvas, x, y), background, "({x}, {y}) {context}");
        }
    }
}

/// The focused field shows `text` with the caret right after it, in its frame.
fn assert_field_visible(canvas: &NotesProductCanvas, text: &str, context: &str) {
    let (x, y) = find(canvas, text, ColorRole::TextPrimary)
        .unwrap_or_else(|| panic!("typed text is not readable: {context}"));
    let focus = Some(role(ColorRole::Focus));
    let caret = x + text
        .chars()
        .map(|character| i32::from(glyph(character).advance))
        .sum::<i32>();
    for row in y - 1..y + 10 {
        assert_eq!(pixel(canvas, caret, row), focus, "caret: {context}");
    }
    let framed = |row| (x..x + 40).all(|x| pixel(canvas, x, row) == focus);
    assert!(framed(y - 4), "top of the focus frame: {context}");
    // The body frame may enclose more lines than the one being typed.
    assert!(
        (y + 12..i32::from(canvas.height)).any(framed),
        "bottom of the focus frame: {context}"
    );
}

#[test]
fn typed_text_caret_and_focus_stay_visible_on_a_low_surface() {
    for locale in LOCALES {
        for (width, height) in [(320, 200), (320, 164), (240, 200), (320, 60), (240, 44)] {
            for field in [INPUT_KEY_TAB, INPUT_KEY_ENTER] {
                for rejected in [false, true] {
                    let context = format!("{locale:?} {width}x{height} {field} {rejected}");
                    let mut view = open(locale, &[note(1, Some(""))]);
                    press(&mut view, field);
                    press(&mut view, KEY_A);
                    let before = draw(&view, width, height);
                    assert_field_visible(&before, "a", &context);
                    press(&mut view, KEY_S);
                    view.save_rejected = rejected;
                    let after = draw(&view, width, height);
                    assert_field_visible(&after, "as", &context);
                    assert_inside_card(&after, &context);

                    let error = view.localizer.text("product.save_rejected");
                    let text_width = i32::from(width) - margin(width, height) * 2 - 32;
                    let readable = wrap_lines(error, text_width)
                        .into_iter()
                        .all(|line| find(&after, &error[line], ColorRole::Danger).is_some());
                    if rejected && height >= 164 {
                        assert!(readable, "save error: {context}");
                    }
                    assert!(rejected || !readable, "no save error: {context}");

                    press(&mut view, INPUT_KEY_ESCAPE);
                    assert!(view.title_draft.is_none() && view.body_draft.is_none());
                    let closed = draw(&view, width, height);
                    let focus = role(ColorRole::Focus);
                    assert!(closed.pixels.chunks_exact(4).all(|pixel| pixel != focus));
                }
            }
        }
    }
}

#[test]
fn every_assigned_size_draws_inside_the_card() {
    for locale in LOCALES {
        let mut title = open(locale, &[note(1, Some("body"))]);
        press(&mut title, INPUT_KEY_ENTER);
        let mut body = open(locale, &[note(1, Some("body"))]);
        press(&mut body, INPUT_KEY_TAB);
        body.save_rejected = true;
        let views = [
            NotesProductView::new(locale),
            open(locale, &[]),
            open(locale, &[note(1, Some("body")), note(2, Some("body"))]),
            title,
            body,
        ];
        for (index, view) in views.iter().enumerate() {
            for (width, height) in (1..=240)
                .step_by(13)
                .map(|height| (320, height))
                .chain((1..=240).step_by(13).map(|width| (width, 200)))
                .chain([(1, 1), (240, 44), (240, 43), (640, 480)])
            {
                let context = format!("{locale:?} view {index} {width}x{height}");
                assert_inside_card(&draw(view, width, height), &context);
            }
        }
    }
}

#[test]
fn key_hints_are_readable_on_a_narrow_surface() {
    for locale in LOCALES {
        for height in [200, 320] {
            for field in [INPUT_KEY_TAB, INPUT_KEY_ENTER] {
                let context = format!("{locale:?} {height} {field}");
                let mut view = open(locale, &[note(1, Some("body"))]);
                press(&mut view, field);
                let canvas = draw(&view, 240, height);
                let hint = view.localizer.text("product.editing_save_hint");
                assert_eq!(hint.split("  ").count(), 3, "{context}");
                for entry in hint.split("  ") {
                    assert!(has_hint(&canvas, entry), "{entry:?}: {context}");
                }
                assert_inside_card(&canvas, &context);

                // Enter saves and Escape cancels, as the hint says.
                press(&mut view, KEY_A);
                assert_eq!(
                    press(&mut view, INPUT_KEY_ENTER),
                    ProductInputOutcome::Refresh
                );
                assert_eq!(view.selected_document.as_ref().unwrap().revision, 2);
                press(&mut view, field);
                assert_eq!(
                    press(&mut view, INPUT_KEY_ESCAPE),
                    ProductInputOutcome::Refresh
                );
                assert!(view.title_draft.is_none() && view.body_draft.is_none());
            }
        }
    }
}

type OpenState = Box<dyn Fn() -> NotesProductView>;

#[test]
fn each_state_offers_exactly_the_keys_that_work() {
    // Key, and the catalog entry that offers it outside of editing.
    let keys = |view: &NotesProductView| {
        let edit: Vec<_> = view
            .localizer
            .text("product.save_hint")
            .split("  ")
            .map(str::to_owned)
            .collect();
        let text = |key| view.localizer.text(key).to_owned();
        [
            ("new", INPUT_KEY_ENTER, text("product.empty_hint")),
            ("title", INPUT_KEY_ENTER, edit[0].clone()),
            ("body", INPUT_KEY_TAB, edit[1].clone()),
            ("select", INPUT_KEY_DOWN, text("product.selection_hint")),
            ("close", INPUT_KEY_ESCAPE, text("product.close_hint")),
        ]
    };
    for locale in LOCALES {
        let states: [(&str, OpenState, &[&str]); 5] = [
            (
                "unavailable",
                Box::new(move || NotesProductView::new(locale)),
                &["close"],
            ),
            (
                "empty",
                Box::new(move || open(locale, &[])),
                &["new", "close"],
            ),
            (
                "one note",
                Box::new(move || open(locale, &[note(1, Some("body"))])),
                &["title", "body", "close"],
            ),
            (
                "two notes",
                Box::new(move || open(locale, &[note(1, Some("body")), note(2, Some("body"))])),
                &["title", "body", "select", "close"],
            ),
            (
                "note without a paragraph",
                Box::new(move || open(locale, &[note(1, None)])),
                &["title", "close"],
            ),
        ];
        for (state, open_state, offered) in states {
            for (width, height) in [(640, 480), (320, 200), (240, 200)] {
                let view = open_state();
                let canvas = draw(&view, width, height);
                for (action, code, hint) in keys(&view) {
                    let context = format!("{locale:?} {state} {width}x{height} {action}");
                    let expected = offered.contains(&action);
                    assert_eq!(has_hint(&canvas, &hint), expected, "{context}");

                    let mut view = open_state();
                    let selected = view.selected_index;
                    let outcome = press(&mut view, code);
                    let works = match action {
                        "new" => view.new_note_draft,
                        "title" => view.title_draft.is_some() && !view.new_note_draft,
                        "body" => view.body_draft.is_some(),
                        "select" => view.selected_index != selected,
                        _ => outcome == ProductInputOutcome::Close,
                    };
                    assert_eq!(works, expected, "handler: {context}");
                }
            }
        }
    }
}
