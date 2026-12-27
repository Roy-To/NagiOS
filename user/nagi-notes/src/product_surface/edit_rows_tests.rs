//! How much of the body is on a low screen while it is edited, and what gives
//! way for it.

use super::layout_tests::{find, has_hint, note, open, press, show, LOCALES};
use super::{
    ColorRole, NotesProductCanvas, NotesProductView, Part, Refusal, CARD_PADDING, EDITED_BODY_LINES,
};
use nagi_abi::{INPUT_KEY_ENTER, INPUT_KEY_TAB, INPUT_KEY_UP};

const LINES: [&str; 8] = ["aaa", "bbb", "ccc", "ddd", "eee", "fff", "ggg", "hhh"];

fn long_note(locale: super::Locale) -> NotesProductView {
    open(locale, &[note(1, Some(&LINES.join("\n")))])
}

/// The parts on the screen, and how many body lines there is room for.
fn arranged(view: &NotesProductView, width: i32, height: i32) -> (Vec<Part>, usize) {
    let margin = (width.min(height) / 16).clamp(8, 24);
    let text_width = width - (margin + CARD_PADDING) * 2;
    let shown = NotesProductCanvas::arrange(view, text_width, margin, height);
    assert!(shown.layout.fits, "{width}x{height}");
    (shown.parts, shown.layout.body_lines)
}

fn on_screen(canvas: &NotesProductCanvas) -> Vec<&'static str> {
    let shown = |line: &&str| find(canvas, line, ColorRole::TextPrimary).is_some();
    LINES.into_iter().filter(shown).collect()
}

#[test]
fn the_lines_around_the_caret_are_on_a_low_screen() {
    for locale in LOCALES {
        for width in [640u16, 320, 240] {
            for height in 200..=480u16 {
                let mut view = long_note(locale);
                press(&mut view, INPUT_KEY_TAB);
                let (_, lines) = arranged(&view, i32::from(width), i32::from(height));
                assert!(lines >= 3, "{lines} {locale:?} {width}x{height}");
            }
            // The same on the drawn screen, which takes longer to read.
            for height in [200, 220, 280, 340] {
                let context = format!("{locale:?} {width}x{height}");
                let mut view = long_note(locale);
                press(&mut view, INPUT_KEY_TAB);
                show(&mut view, (width, height));
                // To the first line and back down, so that lines follow it.
                for _ in 1..LINES.len() {
                    press(&mut view, INPUT_KEY_UP);
                    show(&mut view, (width, height));
                }
                let canvas = show(&mut view, (width, height));
                let lines = on_screen(&canvas);
                assert!(lines.len() >= 3, "{lines:?} {context}");
                assert_eq!(lines, LINES[..lines.len()], "{context}");
                // Which note it is and how to save or cancel stay with it.
                assert!(
                    find(&canvas, "Title", ColorRole::TextPrimary).is_some(),
                    "{context}"
                );
                for hint in view.localizer.text("product.editing_save_hint").split("  ") {
                    assert!(has_hint(&canvas, hint), "{hint:?} {context}");
                }
            }
        }
    }
}

#[test]
fn a_refusal_stays_on_the_screen_with_the_edited_lines() {
    for locale in LOCALES {
        for width in [640, 320, 240] {
            for height in (200..=480).step_by(4) {
                let context = format!("{locale:?} {width}x{height}");
                let mut view = long_note(locale);
                press(&mut view, INPUT_KEY_TAB);
                view.refusal = Some(Refusal::Unconfirmed);
                let (parts, lines) = arranged(&view, width, height);
                assert!(lines >= 2, "{lines} {context}");
                for part in [Part::Title, Part::Body, Part::Error, Part::KeyHints] {
                    assert!(parts.contains(&part), "{part:?} {context}");
                }
            }
        }
    }
}

#[test]
fn only_as_much_gives_way_as_the_lines_need() {
    let gives_way = [
        Part::CancelHint,
        Part::Detail,
        Part::Position,
        Part::Heading,
    ];
    for locale in LOCALES {
        for width in [640, 320, 240] {
            let mut counts = Vec::new();
            for height in (200..=480).step_by(4) {
                let context = format!("{locale:?} {width}x{height}");
                let mut view = long_note(locale);
                press(&mut view, INPUT_KEY_TAB);
                let (parts, lines) = arranged(&view, width, height);
                let missing: Vec<_> = gives_way
                    .into_iter()
                    .filter(|part| !parts.contains(part))
                    .collect();
                // The most useful of them are the last to go.
                assert_eq!(missing, gives_way[..missing.len()], "{context}");
                for part in [Part::Notice, Part::Title, Part::LeadHint, Part::KeyHints] {
                    assert!(parts.contains(&part), "{part:?} {context}");
                }
                // The last one to go left room for fewer lines than wanted.
                if !missing.is_empty() {
                    let gained = lines - EDITED_BODY_LINES;
                    assert!(gained <= 3, "{missing:?} for {lines} {context}");
                }
                counts.push(missing.len());
            }
            // A higher screen never shows less beside the body.
            assert!(counts.is_sorted_by(|a, b| a >= b), "{counts:?}");
            assert_eq!(counts.last(), Some(&0));
        }
    }
}

#[test]
fn reading_and_editing_the_title_keep_what_is_beside_the_body() {
    for locale in LOCALES {
        let mut view = long_note(locale);
        let beside = [Part::Heading, Part::Notice, Part::Title, Part::Position];
        for key in [None, Some(INPUT_KEY_ENTER)] {
            if let Some(key) = key {
                press(&mut view, key);
            }
            let (parts, _) = arranged(&view, 320, 280);
            for part in beside {
                assert!(parts.contains(&part), "{part:?} {key:?} {locale:?}");
            }
            assert_eq!(
                parts.contains(&Part::Detail),
                key.is_some(),
                "{key:?} {locale:?}"
            );
        }
    }
}

#[test]
fn typing_a_new_line_does_not_move_the_screen() {
    for locale in LOCALES {
        for height in (200..=480).step_by(20) {
            let mut short = open(locale, &[note(1, Some("aaa"))]);
            let mut long = long_note(locale);
            press(&mut short, INPUT_KEY_TAB);
            press(&mut long, INPUT_KEY_TAB);
            assert_eq!(arranged(&short, 320, height), arranged(&long, 320, height));
        }
    }
}
