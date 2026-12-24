//! Capital letters and signs, typed with the keys the product receives.

use super::caret_tests::{draft, press_all};
use super::layout_tests::{find, has_hint, note, open, press, show, LOCALES};
use super::refusal_tests::through_owner;
use super::{lookup_glyph, typed_character, ColorRole, NotesProductView, ProductInputOutcome};
use crate::{Block, Locale, NoteStore, ObjectId};
use nagi_abi::{INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB};
use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind};
use std::collections::BTreeSet;

const KEY_A: u16 = 30;
const KEY_S: u16 = 31;
const KEY_N: u16 = 49;
const LEFT_SHIFT: u16 = 42;
const RIGHT_SHIFT: u16 = 54;

/// The keys with a sign, from the digits down, and what they type on the US
/// layout without and with Shift.
const SIGN_KEYS: [u16; 21] = [
    41, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 26, 27, 43, 39, 40, 51, 52, 53,
];
const PLAIN: &str = "`1234567890-=[]\\;',./";
const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";
/// The digits of the keypad, from 0 to 9.
const KEYPAD_DIGITS: [u16; 10] = [82, 79, 80, 81, 75, 76, 77, 71, 72, 73];

fn hold(view: &mut NotesProductView, code: u16, pressed: bool) -> ProductInputOutcome {
    view.apply_input(SurfaceInputEvent {
        surface_id: 1,
        surface_generation: 1,
        focus_generation: 1,
        sequence: 1,
        kind: SurfaceInputKind::Key { code, pressed },
    })
}

#[test]
fn every_sign_is_typed_saved_and_read_back() {
    for (shift, expected) in [(None, PLAIN), (Some(LEFT_SHIFT), SHIFTED)] {
        through_owner(Locale::JaJp, &[note(1, Some(""))], |view, store| {
            if let Some(shift) = shift {
                hold(view, shift, true);
            }
            // The title keeps what it had.
            let title = view.selected_document.as_ref().unwrap().title.clone();
            for (enter, before) in [(INPUT_KEY_ENTER, title.as_str()), (INPUT_KEY_TAB, "")] {
                press(view, enter);
                press_all(view, &SIGN_KEYS);
                assert_eq!(draft(view), format!("{before}{expected}"));
                assert_eq!(press(view, INPUT_KEY_ENTER), ProductInputOutcome::Refresh);
            }
            let saved = store.load(ObjectId(1)).unwrap().unwrap();
            assert_eq!(saved.title, format!("{title}{expected}"));
            assert_eq!(saved.blocks[0].search_text(), expected);
            assert_eq!(view.selected_document, Some(saved));
        });
    }
}

#[test]
fn the_keypad_types_digits_with_and_without_shift() {
    for shift in [false, true] {
        through_owner(Locale::JaJp, &[note(1, Some(""))], |view, store| {
            hold(view, LEFT_SHIFT, shift);
            let title = view.selected_document.as_ref().unwrap().title.clone();
            for (enter, before) in [(INPUT_KEY_ENTER, title.as_str()), (INPUT_KEY_TAB, "")] {
                press(view, enter);
                press_all(view, &KEYPAD_DIGITS);
                assert_eq!(draft(view), format!("{before}0123456789"));
                assert_eq!(press(view, INPUT_KEY_ENTER), ProductInputOutcome::Refresh);
            }
            let saved = store.load(ObjectId(1)).unwrap().unwrap();
            assert_eq!(saved.title, format!("{title}0123456789"));
            assert_eq!(saved.blocks[0].search_text(), "0123456789");
        });
    }
}

/// Without a lock state they are digits only: they never move the selection.
#[test]
fn the_keypad_does_nothing_outside_a_field() {
    let mut view = open(Locale::EnUs, &[note(1, Some("")), note(2, Some(""))]);
    for code in KEYPAD_DIGITS {
        assert_eq!(press(&mut view, code), ProductInputOutcome::Unchanged);
    }
}

#[test]
fn shift_counts_while_one_of_its_keys_is_down() {
    let mut view = open(Locale::EnUs, &[note(1, Some(""))]);
    press(&mut view, INPUT_KEY_TAB);
    let mut expect = |code, pressed, text: &str| {
        hold(&mut view, code, pressed);
        hold(&mut view, KEY_A, true);
        hold(&mut view, KEY_A, false);
        assert_eq!(draft(&view), text);
    };
    expect(LEFT_SHIFT, true, "A");
    expect(RIGHT_SHIFT, true, "AA");
    expect(LEFT_SHIFT, false, "AAA");
    expect(RIGHT_SHIFT, false, "AAAa");
    // The key itself types nothing, and is followed outside a field as well.
    assert_eq!(
        hold(&mut view, LEFT_SHIFT, true),
        ProductInputOutcome::Unchanged
    );
    press_all(&mut view, &[INPUT_KEY_ESCAPE, INPUT_KEY_TAB, KEY_S]);
    assert_eq!(draft(&view), "S");
    // Keys that are no text keep their meaning.
    press_all(&mut view, &[14, 14]);
    assert_eq!(draft(&view), "");
    press(&mut view, INPUT_KEY_ESCAPE);
    press(&mut view, KEY_N);
    assert!(view.new_note_draft);
}

#[test]
fn every_typed_character_can_be_read_on_the_screen() {
    for byte in b' '..=b'~' {
        assert!(lookup_glyph(byte.into()).is_some(), "{:?}", byte as char);
    }
    for locale in LOCALES {
        let mut view = open(locale, &[note(1, Some(""))]);
        hold(&mut view, LEFT_SHIFT, true);
        press(&mut view, INPUT_KEY_TAB);
        press_all(&mut view, &SIGN_KEYS);
        let drawn = show(&mut view, (640, 480));
        assert!(find(&drawn, SHIFTED, ColorRole::TextPrimary).is_some());
    }
}

/// The body is one line of a Markdown file. What would read back as something
/// else is refused with a reason, and stays in the field to be changed.
#[test]
fn text_that_would_not_read_back_is_kept_in_the_field() {
    const HASH: u16 = 4;
    const SPACE: u16 = 57;
    through_owner(Locale::EnUs, &[note(1, Some(""))], |view, store| {
        press(view, INPUT_KEY_TAB);
        hold(view, LEFT_SHIFT, true);
        press_all(view, &[HASH, SPACE, KEY_A]);
        assert_eq!(
            press(view, INPUT_KEY_ENTER),
            ProductInputOutcome::SaveRejected
        );
        assert_eq!(view.refusal, Some(super::Refusal::Unsupported));
        assert_eq!(draft(view), "# A");
        let text = |blocks: &[Block]| blocks[0].search_text();
        assert_eq!(text(&store.load(ObjectId(1)).unwrap().unwrap().blocks), "");
        // Not at the start of the line it is text like any other.
        press_all(view, &[102, KEY_S, INPUT_KEY_ENTER]);
        assert_eq!(
            text(&store.load(ObjectId(1)).unwrap().unwrap().blocks),
            "S# A"
        );
    });
}

/// The letters come from the shared map, which is only built for Linux.
#[cfg(target_os = "linux")]
#[test]
fn the_keys_type_every_printable_character_once() {
    let typed: Vec<_> = (0..256u16)
        .flat_map(|code| [false, true].map(|shift| (code, typed_character(code, shift))))
        .filter(|(code, _)| *code != 57 && !KEYPAD_DIGITS.contains(code))
        .filter_map(|(_, character)| character)
        .collect();
    let distinct: BTreeSet<_> = typed.iter().copied().collect();
    assert_eq!(distinct, ('!'..='~').collect());
    assert_eq!(typed.len(), distinct.len());
}

#[test]
fn keys_without_a_character_type_nothing() {
    let typed: BTreeSet<_> = SIGN_KEYS
        .iter()
        .flat_map(|&code| [false, true].map(|shift| typed_character(code, shift).unwrap()))
        .collect();
    assert_eq!(typed, PLAIN.chars().chain(SHIFTED.chars()).collect());
    for code in [
        0, 1, 14, 15, 28, 29, 42, 54, 55, 56, 58, 69, 74, 78, 83, 96, 98, 102, 105, 125, 700,
    ] {
        for shift in [false, true] {
            assert_eq!(typed_character(code, shift), None, "{code}");
        }
    }
}

/// Capital letters and signs can be typed, so the screen must not say that only
/// `a-z` and digits can.
#[test]
fn the_screen_names_every_kind_of_character_that_can_be_typed() {
    for (locale, kinds) in LOCALES
        .into_iter()
        .zip([["Letters", "digits", "symbols"], ["英", "数字", "!? など"]])
    {
        for field in [INPUT_KEY_ENTER, INPUT_KEY_TAB] {
            let mut view = open(locale, &[note(1, Some("body"))]);
            press(&mut view, field);
            hold(&mut view, LEFT_SHIFT, true);
            press_all(&mut view, &[KEY_A, SIGN_KEYS[1]]);
            assert!(draft(&view).ends_with("A!"));
            for size in [(640, 480), (320, 200), (240, 200)] {
                let canvas = show(&mut view, size);
                for key in ["product.editing_hint", "product.editing_detail"] {
                    let hint = view.localizer.text(key);
                    for kind in kinds {
                        assert!(hint.contains(kind), "{locale:?} {key}: {hint}");
                    }
                }
                let hint = view.localizer.text("product.editing_hint");
                assert!(has_hint(&canvas, hint), "{locale:?} {field} {size:?}");
            }
        }
        let hint = open(locale, &[])
            .localizer
            .text("product.empty_detail")
            .to_owned();
        for old in ["a-z", "alphanumeric"] {
            assert!(!hint.contains(old), "{locale:?}: {hint}");
        }
    }
}
