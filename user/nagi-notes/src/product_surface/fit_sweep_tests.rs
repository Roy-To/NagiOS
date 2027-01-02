//! M07.03 and M07.05 for Notes: in every state with buttons, in English and
//! Japanese, with long titles, on every width and height the Desktop can
//! assign, each drawn line and button name is whole, the buttons stay clear of
//! the text and of each other, and at the 320×200 the Desktop assigns none of
//! them is left out.

use super::layout_tests::{assert_inside_card, note, open, press, LOCALES};
use super::{
    color, fit_line, glyph, rgba, text_advance, ColorRole, NotesProductCanvas, NotesProductView,
    Part, CARD_PADDING, HINT_PITCH, LIGHT_THEME, LINE_HEIGHT, MIN_TEXT_WIDTH,
    POINTER_CONTROL_HEIGHT,
};
use crate::Locale;
use nagi_abi::{INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB};

const KEY_A: u16 = 30;
const KEY_T: u16 = 20;
const KEY_DELETE: u16 = 111;

const LONG_TITLES: [&str; 2] = [
    "Quarterly planning review with the design and engineering teams",
    "来年度の予算と採用計画についての部門横断の打ち合わせメモ",
];

/// The states of the screen that have buttons, each with long titles.
fn states(locale: Locale) -> Vec<(&'static str, NotesProductView)> {
    let notes: Vec<_> = LONG_TITLES
        .iter()
        .enumerate()
        .map(|(index, title)| {
            let mut note = note(index as u64 + 1, Some("body 本文"));
            note.title = (*title).to_owned();
            note
        })
        .collect();
    let opened = || open(locale, &notes);
    let after = |keys: &[u16]| {
        let mut view = opened();
        for &key in keys {
            press(&mut view, key);
        }
        view
    };
    let trashed: Vec<_> = notes
        .iter()
        .cloned()
        .map(|mut note| {
            note.deleted = true;
            note
        })
        .collect();
    let mut trash = open(locale, &trashed);
    press(&mut trash, KEY_T);
    vec![
        ("read", opened()),
        ("one note", open(locale, &notes[..1])),
        ("title", after(&[INPUT_KEY_ENTER])),
        ("body", after(&[INPUT_KEY_TAB])),
        ("discard", after(&[INPUT_KEY_TAB, KEY_A, INPUT_KEY_ESCAPE])),
        ("delete", after(&[KEY_DELETE])),
        ("trash", trash),
        ("empty", open(locale, &[])),
    ]
}

/// All widths at the Desktop's 200 and at a low 120, all heights at 320 and
/// at a narrow 240, and wider surfaces up to the 640×480 Notes draws.
fn sizes() -> impl Iterator<Item = (u16, u16)> {
    (1..=320)
        .flat_map(|width| [(width, 200), (width, 120)])
        .chain((1..=200).flat_map(|height| [(320, height), (240, height)]))
        .chain((320..=640).step_by(4).map(|width| (width, 480)))
        .chain((200..=480).step_by(4).map(|height| (640, height)))
}

fn pixel(canvas: &NotesProductCanvas, x: i32, y: i32) -> Option<[u8; 4]> {
    if x < 0 || y < 0 || x >= i32::from(canvas.width) || y >= i32::from(canvas.height) {
        return None;
    }
    let offset = (y as usize * usize::from(canvas.width) + x as usize) * 4;
    canvas.pixels[offset..offset + 4].try_into().ok()
}

fn ink(role: ColorRole) -> [u8; 4] {
    rgba(color(LIGHT_THEME, role))
}

/// Whether all of `text` is readable at this place on the card's surface:
/// every glyph is whole and nothing else is drawn between the glyphs.
fn whole_at(canvas: &NotesProductCanvas, text: &str, role: ColorRole, x: i32, y: i32) -> bool {
    let (ink, surface) = (ink(role), ink(ColorRole::Surface));
    let mut left = x;
    for character in text.chars() {
        let glyph = glyph(character);
        for row in 0..9 {
            for column in 0..i32::from(glyph.advance) {
                let set = row < i32::from(glyph.height)
                    && column < i32::from(glyph.width)
                    && glyph.rows[row as usize] & (1 << (i32::from(glyph.width) - 1 - column)) != 0;
                let expected = if set { ink } else { surface };
                if pixel(canvas, left + column, y + row) != Some(expected) {
                    return false;
                }
            }
        }
        left += i32::from(glyph.advance);
    }
    true
}

/// Draws `view` as the product does and checks every line it places and
/// every button it offers.
fn assert_fits(view: &NotesProductView, width: u16, height: u16, context: &str) {
    let mut canvas = NotesProductCanvas::for_assignment(width, height).unwrap();
    let shown = canvas.render(view);
    assert_inside_card(&canvas, context);

    let (width, height) = (i32::from(canvas.width), i32::from(canvas.height));
    let margin = (width.min(height) / 16).clamp(8, 24);
    let text_width = width - 2 * margin - 2 * CARD_PADDING;
    let arranged = NotesProductCanvas::arrange(view, text_width, margin, height);
    let line_x = margin + CARD_PADDING;
    // The rows of text on the card, as (top, bottom).
    let mut rows = Vec::new();
    if arranged.layout.fits && text_width >= MIN_TEXT_WIDTH {
        let content = &arranged.content;
        for &(part, y) in &arranged.layout.rows {
            let (lines, pitch, role): (Vec<String>, i32, ColorRole) = match part {
                Part::Detail => (
                    content.detail.clone(),
                    LINE_HEIGHT,
                    ColorRole::TextSecondary,
                ),
                Part::Error => (content.error.clone(), LINE_HEIGHT, ColorRole::Danger),
                Part::LeadHint => (
                    content.lead_hint.clone(),
                    HINT_PITCH,
                    ColorRole::TextDisabled,
                ),
                Part::KeyHints | Part::CancelHint => (
                    content.hint(part).to_vec(),
                    HINT_PITCH,
                    ColorRole::TextSecondary,
                ),
                Part::Notice => {
                    let (start, mark) = fit_line(content.notice, text_width);
                    (vec![format!("{start}{mark}")], 0, ColorRole::Warning)
                }
                Part::Title if content.focused != Some(Part::Title) => {
                    let (start, mark) = fit_line(content.title, text_width);
                    let role = if content.untitled {
                        ColorRole::TextSecondary
                    } else {
                        ColorRole::TextPrimary
                    };
                    (vec![format!("{start}{mark}")], 0, role)
                }
                Part::Position => {
                    let (start, mark) = fit_line(&content.position, text_width);
                    (vec![format!("{start}{mark}")], 0, ColorRole::TextSecondary)
                }
                _ => continue,
            };
            for (index, line) in lines.iter().enumerate() {
                let top = y + index as i32 * pitch;
                assert!(
                    text_advance(line) <= text_width + text_advance(" "),
                    "{part:?} line {line:?} is wider than the card: {context}"
                );
                assert!(
                    whole_at(&canvas, line.trim_end(), role, line_x, top),
                    "{part:?} line {line:?} is not whole: {context}"
                );
                rows.push((top, top + 9));
            }
        }
    }

    // Each button is inside the card's text column, clear of the text, of
    // the card's edge and of the other buttons, and shows all of its name.
    let names: Vec<_> = view
        .control_labels()
        .into_iter()
        .map(|(_, key)| view.localizer.text(key))
        .collect();
    let mut previous_right = i32::MIN;
    for control in &shown.pointer_controls {
        let target = control.target;
        assert_eq!(target.height, POINTER_CONTROL_HEIGHT, "{context}");
        assert!(
            target.x >= line_x && target.x + target.width <= line_x + text_width,
            "a button leaves the text column: {context}"
        );
        assert!(
            target.y >= 0 && target.y + target.height <= height,
            "{context}"
        );
        assert!(target.x > previous_right, "buttons overlap: {context}");
        previous_right = target.x + target.width;
        for &(top, bottom) in &rows {
            assert!(
                bottom <= target.y || top >= target.y + target.height,
                "a button covers text: {context}"
            );
        }
        let readable = names.iter().any(|name| {
            text_advance(name) + 6 <= target.width
                && whole_at(
                    &canvas,
                    name,
                    ColorRole::TextSecondary,
                    target.x + 3,
                    target.y + 1,
                )
        });
        assert!(readable, "a button name is cut: {context}");
    }
}

#[test]
fn every_line_and_button_is_whole_in_every_state_and_size() {
    for locale in LOCALES {
        for (name, view) in states(locale) {
            for (width, height) in sizes() {
                assert_fits(
                    &view,
                    width,
                    height,
                    &format!("{locale:?} {name} {width}x{height}"),
                );
            }
        }
    }
}

/// At the 320×200 the Desktop assigns and on larger surfaces, no button of a
/// state is left out, in either language.
#[test]
fn no_button_is_left_out_at_the_desktop_size() {
    for locale in LOCALES {
        for (name, view) in states(locale) {
            for (width, height) in [(320, 200), (400, 300), (640, 480)] {
                let mut canvas = NotesProductCanvas::for_assignment(width, height).unwrap();
                let shown = canvas.render(&view);
                assert_eq!(
                    shown.pointer_controls.len(),
                    view.control_labels().len(),
                    "{locale:?} {name} {width}x{height}"
                );
            }
        }
    }
}

/// While a field is edited, its focus frame is on the screen at the Desktop
/// size with the longest titles.
#[test]
fn the_edited_field_keeps_its_focus_frame() {
    let focus = ink(ColorRole::Focus);
    for locale in LOCALES {
        for (name, view) in states(locale) {
            if !matches!(name, "title" | "body") {
                continue;
            }
            for (width, height) in [(320, 200), (240, 200), (320, 120), (640, 480)] {
                let mut canvas = NotesProductCanvas::for_assignment(width, height).unwrap();
                canvas.render(&view);
                let framed = canvas
                    .pixels
                    .chunks_exact(4)
                    .filter(|p| *p == focus)
                    .count();
                assert!(framed > 80, "{locale:?} {name} {width}x{height}: {framed}");
            }
        }
    }
}
