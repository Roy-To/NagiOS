//! Escape does not throw away what was typed into the editor without asking.

use super::super::can_ask_to_discard;
use super::*;

const ESCAPE: u16 = 1;
const BACKSPACE: u16 = 14;
const TAB: u16 = 15;
const E: u16 = 18;
const ENTER: u16 = 28;
const A: u16 = 30;
const N: u16 = 49;
const HOME: u16 = 102;

const SIZE: (u16, u16) = (320, 200);
const QUESTION: &str = "calendar.discard_confirm";

/// The keys that open a new event and the stored one.
const EDITORS: [&[u16]; 2] = [&[N], &[ENTER, E]];

fn asks(frame: &InitialFrame) -> bool {
    find(
        frame,
        text(Locale::EnUs, QUESTION),
        ColorRole::TextSecondary,
    )
    .is_some()
}

/// Presses the keys one by one and returns the last frame.
fn press(next_frame: &mut dyn FnMut(&[u16]) -> InitialFrame, keys: &[u16]) -> InitialFrame {
    let mut last = None;
    for &key in keys {
        last = Some(next_frame(&[key]));
    }
    last.unwrap()
}

#[test]
fn escape_asks_before_it_discards_and_another_key_keeps_the_input() {
    for editor in EDITORS {
        let owner = run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
            let mut before = next_frame(&[]);
            for &key in &editor[..editor.len() - 1] {
                before = next_frame(&[key]);
            }
            press(next_frame, &editor[editor.len() - 1..]);
            let typed = press(next_frame, &[A]);
            assert!(!asks(&typed));

            let asked = next_frame(&[ESCAPE]);
            assert!(asks(&asked));
            // Everything above the message stays as it was.
            let (_, message_y) = find(
                &asked,
                text(Locale::EnUs, QUESTION),
                ColorRole::TextSecondary,
            )
            .unwrap();
            let fields = usize::from(asked.width) * 4 * message_y as usize;
            assert!(asked.rgba8[..fields] == typed.rgba8[..fields]);

            // Typing goes on, and Escape asks again.
            let more = next_frame(&[A]);
            assert!(!asks(&more));
            assert!(next_frame(&[BACKSPACE]).rgba8 == typed.rgba8);
            assert!(next_frame(&[ESCAPE]).rgba8 == asked.rgba8);
            assert!(next_frame(&[ESCAPE]).rgba8 == before.rgba8);
            if editor.len() > 1 {
                next_frame(&[ESCAPE]);
            }
        });
        assert_eq!(owner.writes, 0);
    }
}

#[test]
fn the_input_can_be_saved_after_the_question() {
    for (editor, title) in EDITORS.into_iter().zip(["a", "Synthetic 1a"]) {
        let owner = run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
            next_frame(&[]);
            press(next_frame, editor);
            press(next_frame, &[A, ESCAPE]);
            let saved = next_frame(&[ENTER]);
            assert!(find(&saved, title, ColorRole::TextPrimary).is_some());
            assert!(!asks(&saved));
            next_frame(&[ESCAPE]);
        });
        assert_eq!(owner.writes, 1);
    }
}

#[test]
fn a_changed_time_counts_and_input_put_back_does_not() {
    run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
        let agenda = next_frame(&[]);
        // Nothing typed.
        press(next_frame, &[N, TAB]);
        assert!(next_frame(&[ESCAPE]).rgba8 == agenda.rgba8);
        // Typed and removed again, with the caret elsewhere.
        press(next_frame, &[N, A, BACKSPACE, TAB, HOME]);
        assert!(next_frame(&[ESCAPE]).rgba8 == agenda.rgba8);
        // A digit less in the start time.
        press(next_frame, &[N, TAB, TAB, BACKSPACE]);
        assert!(discard(next_frame).rgba8 == agenda.rgba8);
    });
}

#[test]
fn the_question_is_readable_in_both_languages() {
    let missing = glyph('\u{e000}').rows;
    let editor = editor("Plan", 0);
    for locale in LOCALES {
        let question = text(locale, QUESTION);
        for character in question.chars() {
            assert_ne!(glyph(character).rows, missing, "{character}");
        }
        for height in [200, 164, 112] {
            let asked = Some(EditorError::DiscardAsked);
            let frame = event_editor(ready(320, height), locale, &editor, true, asked);
            assert!(
                find(&frame, question, ColorRole::TextSecondary).is_some(),
                "{locale:?} {height}"
            );
        }
    }
}

/// The whole question, on one line below the field or wrapped without it.
fn whole_question(frame: &InitialFrame, locale: Locale) -> bool {
    let question = text(locale, QUESTION);
    let shows = |line: &str| find(frame, line, ColorRole::TextSecondary).is_some();
    shows(question)
        || wrap_text(question, i32::from(frame.width) - 16)
            .iter()
            .all(|line| shows(line))
}

#[test]
fn the_question_is_shown_whole_wherever_escape_may_discard() {
    let editor = editor("Plan", 0);
    for locale in LOCALES {
        let mut results = [0, 0];
        let heights = (1..=200).map(|height| (320, height));
        let widths = (1..=320).step_by(7).map(|width| (width, 200));
        for size in heights.chain(widths) {
            let ready = ready(size.0, size.1);
            let asked = Some(EditorError::DiscardAsked);
            let frame = event_editor(ready, locale, &editor, true, asked);
            assert_eq!((frame.width, frame.height), size);
            let allowed = can_ask_to_discard(ready, locale);
            if allowed {
                assert!(whole_question(&frame, locale), "{locale:?} {size:?}");
            }
            // The field stays wherever the question fits below it.
            let label = text(locale, "calendar.field.title");
            if size.0 == 320 && size.1 >= 34 {
                assert!(find(&frame, label, ColorRole::TextSecondary).is_some());
            }
            results[usize::from(allowed)] += 1;
        }
        assert!(results.iter().all(|&count| count > 0), "{results:?}");
        assert!(can_ask_to_discard(ready(320, 9), locale));
        assert!(!can_ask_to_discard(ready(320, 8), locale));
    }
}

#[test]
fn a_low_surface_asks_before_it_discards() {
    for height in [18, 32, 33] {
        let owner = run_product(
            (320, height),
            MemoryOwner::new(stored(1, "").0),
            |next_frame| {
                let agenda = next_frame(&[]);
                next_frame(&[N]);
                let typed = next_frame(&[A]);
                assert!(!asks(&typed));
                assert!(asks(&next_frame(&[ESCAPE])), "{height}");
                // Another key brings the field back with its input.
                assert!(!asks(&next_frame(&[A])));
                assert!(next_frame(&[BACKSPACE]).rgba8 == typed.rgba8);
                assert!(asks(&next_frame(&[ESCAPE])), "{height}");
                assert!(next_frame(&[ESCAPE]).rgba8 == agenda.rgba8, "{height}");
            },
        );
        assert_eq!(owner.writes, 0);
    }
}

/// Without room for the question, Escape keeps the input, which can be saved.
#[test]
fn a_surface_too_small_for_the_question_keeps_the_input() {
    let size = (60, 40);
    assert!(!can_ask_to_discard(ready(size.0, size.1), Locale::EnUs));
    let owner = run_product(size, MemoryOwner::new(stored(1, "").0), |next_frame| {
        next_frame(&[]);
        next_frame(&[N]);
        // Three times Escape, which changes nothing, then the event is saved.
        next_frame(&[A, ESCAPE, ESCAPE, ESCAPE, ENTER]);
        next_frame(&[ESCAPE]);
    });
    assert_eq!(owner.writes, 1);
}
