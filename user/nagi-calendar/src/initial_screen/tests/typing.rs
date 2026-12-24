//! Capital letters and signs, typed through the product's own loop.

use super::*;

const SIZE: (u16, u16) = (640, 200);
const ESCAPE: u16 = 1;
const BACKSPACE: u16 = 14;
const TAB: u16 = 15;
const E: u16 = 18;
const ENTER: u16 = 28;
const A: u16 = 30;
const LEFT_SHIFT: u16 = 42;
const N: u16 = 49;
const RIGHT_SHIFT: u16 = 54;
const SPACE: u16 = 57;

/// The keys with a sign, from the digits down, and what they type on the US
/// layout without and with Shift.
const SIGN_KEYS: [u16; 21] = [
    41, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 26, 27, 43, 39, 40, 51, 52, 53,
];
const PLAIN: &str = "`1234567890-=[]\\;',./";
const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";
/// The digits of the keypad, from 0 to 9.
const KEYPAD_DIGITS: [u16; 10] = [82, 79, 80, 81, 75, 76, 77, 71, 72, 73];

/// Whether the title field, or the heading of a saved event, shows this.
fn shows(frame: &InitialFrame, value: &str) -> bool {
    find(frame, value, ColorRole::TextPrimary).is_some()
}

/// Types keys that each change the screen, and returns the last frame.
fn type_keys(
    next_frame: &mut dyn FnMut(&[u16]) -> InitialFrame,
    keys: &[u16],
) -> Option<InitialFrame> {
    keys.iter().map(|&key| next_frame(&[key])).last()
}

#[test]
fn every_sign_is_typed_into_a_title_and_saved() {
    for (shift, signs) in [(None, PLAIN), (Some(RIGHT_SHIFT), SHIFTED)] {
        let owner = run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
            next_frame(&[]);
            next_frame(&[N]);
            let first = [shift.unwrap_or(A | RELEASED), SIGN_KEYS[0]];
            next_frame(&first);
            type_keys(next_frame, &SIGN_KEYS[1..]);
            type_keys(next_frame, &[SPACE, A]);
            let letter = if shift.is_some() { 'A' } else { 'a' };
            let title = format!("{signs} {letter}");
            // The saved event, read back from the owner.
            assert!(shows(&next_frame(&[ENTER]), &title), "{title}");
            // The same in the editor of an event that is there already.
            next_frame(&[E]);
            let sign = if shift.is_some() { '_' } else { '-' };
            // The start of the title is out of the field by now.
            let end = format!("{}{sign}", &title[8..]);
            assert!(shows(&next_frame(&[12]), &end), "{end}");
            discard(next_frame);
            next_frame(&[ESCAPE]);
        });
        assert_eq!(owner.writes, 1);
    }
}

#[test]
fn shift_makes_letters_capital_and_leaves_the_other_keys_alone() {
    run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
        next_frame(&[]);
        // N and E start their screens with Shift as well.
        let empty = next_frame(&[LEFT_SHIFT, N]);
        next_frame(&[A]);
        next_frame(&[RIGHT_SHIFT, LEFT_SHIFT | RELEASED, A]);
        next_frame(&[RIGHT_SHIFT | RELEASED, A]);
        assert!(shows(&next_frame(&[E]), "AAae"));
        for _ in 0..3 {
            next_frame(&[14]);
        }
        assert!(next_frame(&[LEFT_SHIFT, 14]).rgba8 == empty.rgba8);
        // Shift+Tab goes to the last field, which takes digits but no signs.
        let time = next_frame(&[TAB]);
        assert!(shows(&time, "1000"));
        next_frame(&[14]);
        let typed = next_frame(&[SIGN_KEYS[1], LEFT_SHIFT | RELEASED, 11]);
        assert!(shows(&typed, "1000"));
        next_frame(&[ESCAPE]);
    });
}

#[test]
fn the_keypad_types_digits_into_a_title_and_a_time() {
    for shift in [LEFT_SHIFT | RELEASED, LEFT_SHIFT] {
        let owner = run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
            next_frame(&[]);
            next_frame(&[N]);
            next_frame(&[shift, KEYPAD_DIGITS[0]]);
            let title = type_keys(next_frame, &KEYPAD_DIGITS[1..]).unwrap();
            assert!(shows(&title, "0123456789"));
            // Up from the title is the last field, the end time.
            assert!(shows(&next_frame(&[103]), "1000"));
            type_keys(next_frame, &[BACKSPACE; 4]);
            // 23:45, typed as 2, 3, 4, 5.
            let time = type_keys(next_frame, &KEYPAD_DIGITS[2..6]).unwrap();
            assert!(shows(&time, "2345"));
            assert!(shows(&next_frame(&[ENTER]), "0123456789"));
            next_frame(&[ESCAPE]);
        });
        assert_eq!(owner.writes, 1);
    }
}

#[test]
fn every_typed_character_is_drawn_as_itself() {
    let missing = super::super::glyph('\u{e000}').rows;
    for character in ('!'..='~').filter(|character| *character != '?') {
        assert_ne!(super::super::glyph(character).rows, missing, "{character}");
    }
}

/// The product types signs, so its editor must not say that only letters and
/// digits can be typed.
#[test]
fn the_editor_names_every_kind_of_character_that_can_be_typed() {
    for (locale, kinds) in LOCALES
        .into_iter()
        .zip([["Letters", "digits", "symbols"], ["英", "数字", "!? など"]])
    {
        let hint = text(locale, "calendar.edit_text_hint");
        for kind in kinds {
            assert!(hint.contains(kind), "{locale:?}: {hint}");
        }
        for (width, height) in [(640, 480), (320, 200), (240, 200)] {
            let frame = event_editor(ready(width, height), locale, &editor("A", 0), true, None);
            let context = format!("{locale:?} {width}x{height}");
            assert_hint_readable(&frame, locale, "calendar.edit_text_hint", &context);
        }
    }
    run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
        next_frame(&[]);
        next_frame(&[N]);
        next_frame(&[LEFT_SHIFT, A]);
        let frame = next_frame(&[SIGN_KEYS[1]]);
        assert!(shows(&frame, "A!"));
        assert_hint_readable(&frame, Locale::EnUs, "calendar.edit_text_hint", "product");
        discard(next_frame);
    });
}
