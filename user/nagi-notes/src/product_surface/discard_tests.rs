//! Escape does not throw away typed text without asking.

use super::caret_tests::press_all;
use super::layout_tests::{discard, find, note, open, press, show, LOCALES};
use super::{
    lookup_glyph, wrap_lines, ColorRole, NotesProductCanvas, NotesProductView,
    ProductInputOutcome::{Close, Refresh, Unchanged},
    INPUT_KEY_BACKSPACE, INPUT_KEY_HOME, INPUT_KEY_LEFT_SHIFT, INPUT_KEY_SPACE,
};
use nagi_abi::{INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB};

const KEY_A: u16 = 30;
const KEY_N: u16 = 49;
const QUESTION: &str = "product.discard_confirm";
const SIZES: [(u16, u16); 3] = [(640, 480), (320, 200), (240, 200)];

/// The keys that open a title, a body, a new note and a new paragraph.
const FIELDS: [&[u16]; 4] = [
    &[INPUT_KEY_ENTER],
    &[INPUT_KEY_TAB],
    &[KEY_N],
    &[INPUT_KEY_TAB, INPUT_KEY_TAB],
];

fn asks(canvas: &NotesProductCanvas, view: &NotesProductView) -> bool {
    let width = i32::from(canvas.width);
    let margin = (width.min(i32::from(canvas.height)) / 16).clamp(8, 24);
    let text = view.localizer.text(QUESTION);
    wrap_lines(text, width - margin * 2 - 32)
        .into_iter()
        .all(|line| find(canvas, text[line].trim(), ColorRole::Danger).is_some())
}

fn draft(view: &NotesProductView) -> Option<&str> {
    let body = view.body_draft.as_ref().map(|(_, text)| text.as_str());
    view.title_draft.as_deref().or(body)
}

fn stored(view: &NotesProductView) -> Vec<(u64, String, String)> {
    let store = view.store.as_ref().unwrap();
    let load = |id| store.load(id).unwrap().unwrap();
    let notes = store.list(true).unwrap();
    notes
        .iter()
        .map(|summary| load(summary.id))
        .map(|note| (note.revision, note.title.clone(), note.search_text()))
        .collect()
}

#[test]
fn the_question_can_be_read_and_the_second_escape_discards() {
    for locale in LOCALES {
        for field in FIELDS {
            for size in SIZES {
                let context = format!("{locale:?} {field:?} {size:?}");
                let mut view = open(locale, &[note(1, Some("body"))]);
                let before = stored(&view);
                press_all(&mut view, field);
                press(&mut view, KEY_A);
                let typed = draft(&view).unwrap().to_owned();
                assert!(!asks(&show(&mut view, size), &view), "{context}");

                assert_eq!(press(&mut view, INPUT_KEY_ESCAPE), Refresh);
                assert_eq!(draft(&view), Some(typed.as_str()), "{context}");
                let asked = show(&mut view, size);
                assert!(asks(&asked, &view), "{context}");
                assert!(find(&asked, &typed, ColorRole::TextPrimary).is_some());

                assert_eq!(press(&mut view, INPUT_KEY_ESCAPE), Refresh);
                assert_eq!(draft(&view), None, "{context}");
                assert!(!asks(&show(&mut view, size), &view), "{context}");
                assert_eq!(stored(&view), before, "{context}");
                assert_eq!(press(&mut view, INPUT_KEY_ESCAPE), Close);
            }
        }
    }
}

#[test]
fn any_other_key_takes_the_question_back_and_keeps_the_text() {
    for field in FIELDS {
        // A key that types, one that only moves, and one that does nothing.
        for key in [KEY_A, INPUT_KEY_HOME, INPUT_KEY_LEFT_SHIFT] {
            let mut view = open(LOCALES[0], &[note(1, Some("body"))]);
            press_all(&mut view, field);
            press_all(&mut view, &[KEY_A, INPUT_KEY_ESCAPE]);
            let mut kept = draft(&view).unwrap().to_owned();
            assert_eq!(press(&mut view, key), Refresh, "{field:?} {key}");
            if key == KEY_A {
                kept.push('a');
            }
            assert_eq!(draft(&view), Some(kept.as_str()));
            assert!(!asks(&show(&mut view, SIZES[0]), &view));
            // Escape starts over, and the text can still be saved.
            press(&mut view, INPUT_KEY_ESCAPE);
            assert_eq!(draft(&view), Some(kept.as_str()));
            assert_eq!(press(&mut view, INPUT_KEY_ENTER), Refresh);
            let saved = stored(&view);
            let has = |(_, title, body): &(u64, String, String)| {
                *title == kept || body.split('\n').any(|line| line == kept)
            };
            assert!(saved.iter().any(has), "{kept}: {saved:?}");
        }
    }
}

#[test]
fn escape_leaves_at_once_where_nothing_would_be_lost() {
    for field in FIELDS {
        // Nothing typed, the caret moved, and typed text removed again.
        for keys in [
            &[][..],
            &[INPUT_KEY_HOME],
            &[KEY_A, INPUT_KEY_BACKSPACE],
            &[KEY_A, INPUT_KEY_ESCAPE, INPUT_KEY_BACKSPACE],
        ] {
            let mut view = open(LOCALES[0], &[note(1, Some("body"))]);
            press_all(&mut view, field);
            press_all(&mut view, keys);
            assert_eq!(press(&mut view, INPUT_KEY_ESCAPE), Refresh);
            assert_eq!(draft(&view), None, "{field:?} {keys:?}");
        }
    }
    // Spaces alone are no title and no paragraph, but they change saved text.
    for (field, asked) in FIELDS.into_iter().zip([true, true, false, false]) {
        let mut view = open(LOCALES[0], &[note(1, Some("body"))]);
        press_all(&mut view, field);
        press_all(&mut view, &[INPUT_KEY_SPACE, INPUT_KEY_ESCAPE]);
        assert_eq!(draft(&view).is_some(), asked, "{field:?}");
    }
}

#[test]
fn the_question_replaces_a_refusal_which_returns_with_the_next_key() {
    let mut view = open(LOCALES[0], &[note(1, Some("body"))]);
    press(&mut view, INPUT_KEY_ENTER);
    press_all(&mut view, &[INPUT_KEY_BACKSPACE; 5]);
    press(&mut view, INPUT_KEY_ENTER);
    let refused = show(&mut view, SIZES[0]);
    let reason = view.localizer.text("error.title_required").to_owned();
    assert!(find(&refused, &reason, ColorRole::Danger).is_some());

    press(&mut view, INPUT_KEY_ESCAPE);
    let asked = show(&mut view, SIZES[0]);
    assert!(asks(&asked, &view) && find(&asked, &reason, ColorRole::Danger).is_none());
    assert_eq!(press(&mut view, INPUT_KEY_LEFT_SHIFT), Refresh);
    assert!(show(&mut view, SIZES[0]).pixels == refused.pixels);
    assert_eq!(press(&mut view, INPUT_KEY_LEFT_SHIFT), Unchanged);
    discard(&mut view);
    assert_eq!(draft(&view), None);
}

#[test]
fn the_question_has_a_glyph_for_every_character() {
    for locale in LOCALES {
        let view = open(locale, &[]);
        for character in view.localizer.text(QUESTION).chars() {
            assert!(lookup_glyph(character).is_some(), "{character:?}");
        }
    }
}

/// Where the edited field leaves no room for the question, the question takes
/// its place.
#[test]
fn the_question_goes_before_the_field_on_a_low_surface() {
    for locale in LOCALES {
        for field in FIELDS {
            let context = format!("{locale:?} {field:?}");
            let size = (320, 60);
            let mut view = open(locale, &[note(1, Some("body"))]);
            press_all(&mut view, field);
            press(&mut view, KEY_A);
            let typed = draft(&view).unwrap().to_owned();
            let before = show(&mut view, size);
            assert!(find(&before, &typed, ColorRole::TextPrimary).is_some());
            let extent = view.body_extent;

            press(&mut view, INPUT_KEY_ESCAPE);
            assert!(asks(&show(&mut view, size), &view), "{context}");
            assert_eq!(view.body_extent, extent, "{context}");
            // Another key brings the field back as it was.
            assert_eq!(press(&mut view, INPUT_KEY_LEFT_SHIFT), Refresh);
            assert!(show(&mut view, size).pixels == before.pixels, "{context}");

            press(&mut view, INPUT_KEY_ESCAPE);
            assert!(asks(&show(&mut view, size), &view), "{context}");
            assert_eq!(draft(&view), Some(typed.as_str()), "{context}");
            press(&mut view, INPUT_KEY_ESCAPE);
            assert_eq!(draft(&view), None, "{context}");
        }
    }
}

#[test]
fn a_surface_too_small_for_the_question_never_discards() {
    for locale in LOCALES {
        for field in FIELDS {
            let heights = (1..=200).step_by(3).map(|height| (320, height));
            let widths = (1..=320).step_by(11).map(|width| (width, 200));
            let mut results = [0, 0];
            for size in heights.chain(widths) {
                let context = format!("{locale:?} {field:?} {size:?}");
                let mut view = open(locale, &[note(1, Some("body"))]);
                press_all(&mut view, field);
                press(&mut view, KEY_A);
                let typed = draft(&view).unwrap().to_owned();
                let before = show(&mut view, size);
                press(&mut view, INPUT_KEY_ESCAPE);
                let after = show(&mut view, size);
                let margin = (i32::from(size.0.min(size.1)) / 16).clamp(8, 24);
                let room = i32::from(size.0) - 2 * (margin + super::CARD_PADDING);
                let asked = room >= super::MIN_TEXT_WIDTH && asks(&after, &view);
                if !asked {
                    assert!(after.pixels == before.pixels, "{context}");
                }
                for _ in 0..3 {
                    press(&mut view, INPUT_KEY_ESCAPE);
                    show(&mut view, size);
                    let kept = (!asked).then_some(typed.as_str());
                    assert_eq!(draft(&view), kept, "{context}");
                    if asked {
                        break;
                    }
                }
                if !asked {
                    // The text can still be saved.
                    press(&mut view, INPUT_KEY_ENTER);
                    assert_eq!(draft(&view), None, "{context}");
                }
                results[usize::from(asked)] += 1;
            }
            assert!(results.iter().all(|&count| count > 0), "{results:?}");
        }
    }
}
