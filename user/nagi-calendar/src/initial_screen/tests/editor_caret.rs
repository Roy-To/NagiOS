//! The caret of the editor: where it is drawn, and that it stays in view.

use super::*;
use crate::initial_screen::{text_width, EDITOR_VALUE_X, GLYPH_HEIGHT};

const LEFT: u16 = 105;
const RIGHT: u16 = 106;
const HOME: u16 = 102;
const END: u16 = 107;
const DELETE: u16 = 111;
const ENTER: u16 = 28;
const ESCAPE: u16 = 1;
const TAB: u16 = 15;
const BACKSPACE: u16 = 14;
const ONE: u16 = 2;
const E: u16 = 18;
const A: u16 = 30;
const N: u16 = 49;

fn with_title(title: &str, left: usize) -> CalendarEditor {
    let mut event = stored(1, "").1.remove(0);
    event.draft.title = title.to_owned();
    let mut editor = CalendarEditor::edit(event.draft).with_moving_caret();
    for _ in 0..left {
        editor.handle(CalendarKey::Navigation(KeyCode::ArrowLeft));
    }
    editor
}

fn draw(size: (u16, u16), editor: &CalendarEditor) -> InitialFrame {
    event_editor(ready(size.0, size.1), Locale::EnUs, editor, false, None)
}

/// The left edge and the top of the caret: the only upright line in its color.
fn caret(frame: &InitialFrame) -> Option<(i32, i32)> {
    let color = Some(rgba(ColorRole::Focus));
    let (width, height) = (i32::from(frame.width), i32::from(frame.height));
    let points: Vec<_> = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(frame, x, y) == color)
        .collect();
    let first = *points.first()?;
    assert!(points.iter().all(|point| point.0 == first.0), "{points:?}");
    assert_eq!(points.len() as i32, GLYPH_HEIGHT + 2);
    Some(first)
}

/// The text beside the caret, which stands in the space between two characters:
/// `caret` checks that nothing covers it, so it covers nothing either.
fn without_caret(mut frame: InitialFrame) -> InitialFrame {
    for point in frame.rgba8.chunks_exact_mut(4) {
        if *point == rgba(ColorRole::Focus) {
            point.copy_from_slice(&rgba(ColorRole::Surface));
        }
    }
    frame
}

fn shows(frame: InitialFrame, value: &str) -> bool {
    find(&without_caret(frame), value, ColorRole::TextPrimary).is_some()
}

#[test]
fn the_caret_is_between_the_characters_it_edits() {
    let title = "Plan 会議 A";
    let ends: Vec<_> = title
        .char_indices()
        .map(|(index, _)| index)
        .chain([title.len()])
        .collect();
    for (left, &end) in ends.iter().rev().enumerate() {
        let frame = draw((320, 200), &with_title(title, left));
        let (x, y) = caret(&frame).unwrap();
        let inside = i32::from(left > 0);
        let expected = EDITOR_VALUE_X + text_width(&title[..end]) - inside;
        assert_eq!(x, expected, "{left}");
        let frame = without_caret(frame);
        let (text_x, text_y) = find(&frame, title, ColorRole::TextPrimary).unwrap();
        assert_eq!((text_x, text_y), (EDITOR_VALUE_X, y + 1), "{left}");
    }
}

#[test]
fn an_editor_without_a_moving_caret_draws_none() {
    let frame = draw((320, 200), &editor("Plan1", 0));
    assert_eq!(caret(&frame), None);
}

#[test]
fn a_long_title_shows_both_sides_of_the_caret() {
    let title: String = ('a'..='z').chain('A'..='Z').chain('0'..='9').collect();
    for width in [200, 240, 320] {
        // Inside the frame around the field.
        let right = i32::from(width) - 9;
        for left in 0..=title.len() {
            let at = title.len() - left;
            let frame = draw((width, 200), &with_title(&title, left));
            let (x, _) = caret(&frame).unwrap();
            assert!(
                (EDITOR_VALUE_X - 1..right).contains(&x),
                "{width} {at}: {x}"
            );
            let middle = x + i32::from(left > 0);
            let frame = without_caret(frame);
            let before = &title[at.saturating_sub(2)..at];
            let after = &title[at..(at + 2).min(title.len())];
            for (text, start) in [(before, middle - text_width(before)), (after, middle)] {
                let (_, y) = find(&frame, "Title", ColorRole::TextSecondary).unwrap();
                assert!(
                    readable_at(&frame, text, rgba(ColorRole::TextPrimary), start, y),
                    "{width} {at} {text:?}"
                );
                assert!(
                    start + text_width(text) <= right + 1,
                    "{width} {at} {text:?}"
                );
            }
        }
    }
}

#[test]
fn every_assigned_size_draws_an_editor() {
    for left in [0, 5, 60] {
        let editor = with_title(&"会議".repeat(30), left);
        for width in [1, 8, 17, 60, 100, 128, 320] {
            for height in [1, 8, 17, 18, 45, 200] {
                let frame = draw((width, height), &editor);
                assert_eq!((frame.width, frame.height), (width, height));
            }
        }
    }
}

#[test]
fn a_title_and_a_date_are_corrected_in_the_middle_and_saved() {
    let owner = run_product(
        (320, 200),
        MemoryOwner::new(stored(1, "").0),
        |next_frame| {
            next_frame(&[]);
            next_frame(&[N]);
            let (x, y) = caret(&next_frame(&[A])).unwrap();
            next_frame(&[N]);
            assert_eq!(caret(&next_frame(&[HOME])).unwrap().0, EDITOR_VALUE_X - 1);
            assert_eq!(caret(&next_frame(&[RIGHT])), Some((x - 1, y)));
            assert!(shows(next_frame(&[E]), "aen"));
            assert!(shows(next_frame(&[DELETE]), "ae"));
            assert_eq!(caret(&next_frame(&[LEFT])), Some((x - 1, y)));
            next_frame(&[END]);
            // 0900 to 0910, without typing the rest again.
            next_frame(&[TAB]);
            next_frame(&[TAB]);
            next_frame(&[LEFT]);
            next_frame(&[BACKSPACE]);
            let frame = without_caret(next_frame(&[ONE]));
            for time in ["0910", "1010"] {
                assert!(
                    find(&frame, time, ColorRole::TextPrimary).is_some(),
                    "{time}"
                );
            }
            assert!(shows(next_frame(&[ENTER]), "ae"));
            // The same for an event that is there already.
            next_frame(&[E]);
            next_frame(&[HOME]);
            assert!(shows(next_frame(&[N]), "nae"));
            discard(next_frame);
            next_frame(&[ESCAPE]);
        },
    );
    assert_eq!(owner.writes, 1);
}

#[test]
fn a_narrow_field_keeps_the_character_before_an_unfittable_glyph() {
    let budget = text_width("b");
    assert!(text_width("検") > budget);
    let width = u16::try_from(EDITOR_VALUE_X + 12 + budget).unwrap();
    let frame = draw((width, 200), &with_title("ab検", 1));
    let (x, y) = caret(&frame).unwrap();
    assert_eq!(x, EDITOR_VALUE_X + budget);
    assert!(readable_at(
        &without_caret(frame),
        "b",
        rgba(ColorRole::TextPrimary),
        EDITOR_VALUE_X,
        y + 1,
    ));
}
