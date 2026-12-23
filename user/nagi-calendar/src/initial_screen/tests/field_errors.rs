//! What the editor says about input it cannot save, and where the focus goes.

use super::*;

const ESCAPE: u16 = 1;
const ONE: u16 = 2;
const ZERO: u16 = 11;
const BACKSPACE: u16 = 14;
const TAB: u16 = 15;
const ENTER: u16 = 28;
const E: u16 = 18;
const A: u16 = 30;
const N: u16 = 49;
const SPACE: u16 = 57;

const SIZE: (u16, u16) = (320, 200);
const MESSAGES: [&str; 7] = [
    "calendar.invalid_edit",
    "calendar.title_required",
    "calendar.invalid_date_time",
    "calendar.end_not_after_start",
    "calendar.save_failed",
    "calendar.event_changed",
    "calendar.event_deleted",
];

/// The messages on screen and the fields drawn with the focus frame.
fn shown(frame: &InitialFrame) -> (Vec<&'static str>, Vec<usize>) {
    let place = |key| find(frame, text(Locale::EnUs, key), ColorRole::TextSecondary);
    let messages = MESSAGES
        .into_iter()
        .filter(|key| place(key).is_some())
        .collect();
    let focused = (0..LABELS.len())
        .filter(|&index| {
            let (_, y) = place(LABELS[index]).unwrap();
            pixel(frame, 8, y) == Some(rgba(ColorRole::Border))
        })
        .collect();
    (messages, focused)
}

/// Types into a new event from its title field, presses Enter, and returns
/// what is shown.
fn refused(keys: &[u16]) -> (Vec<&'static str>, Vec<usize>) {
    let mut result = None;
    let owner = run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
        next_frame(&[]);
        next_frame(&[N]);
        // A space at the end of a title draws nothing, so send it with the
        // next key.
        for keys in keys.split_inclusive(|&key| key != SPACE) {
            next_frame(keys);
        }
        result = Some(shown(&next_frame(&[ENTER])));
        next_frame(&[ESCAPE]);
    });
    assert_eq!(owner.writes, 0, "{keys:?}");
    result.unwrap()
}

/// Tabs from the title to a date or time field, clears it and types `digits`.
fn retype(field: usize, digits: &[u16]) -> Vec<u16> {
    let mut keys = vec![TAB; field];
    // A key that changes nothing does not draw a frame.
    let length = if field % 2 == 1 { 8 } else { 4 };
    keys.extend(vec![BACKSPACE; length]);
    keys.extend(digits);
    keys
}

#[test]
fn a_missing_title_is_named_and_focused() {
    for title in [&[][..], &[SPACE, SPACE]] {
        // Leave the title, so that the focus has to come back to it.
        let keys = [title, &[TAB, TAB, TAB]].concat();
        let expected = (vec!["calendar.title_required"], vec![0]);
        assert_eq!(refused(&keys), expected, "{title:?}");
    }
}

#[test]
fn each_unusable_date_or_time_is_focused() {
    for field in 1..5 {
        // Too short, then the right length but not a date or a time.
        let impossible: &[u16] = if field % 2 == 1 {
            &[ONE, ONE, ONE, ONE, ZERO, ZERO, ZERO, ZERO]
        } else {
            &[ONE, ONE, ONE, ONE, BACKSPACE, BACKSPACE]
        };
        for digits in [&[][..], &[ONE], impossible] {
            // Leave the field, so that the focus has to come back to it.
            let keys = [vec![A], retype(field, digits), vec![TAB]].concat();
            let expected = (vec!["calendar.invalid_date_time"], vec![field]);
            assert_eq!(refused(&keys), expected, "field {field} {digits:?}");
        }
    }
}

#[test]
fn an_end_that_is_not_after_the_start_is_named_and_focused() {
    let message = vec!["calendar.end_not_after_start"];
    // A new event runs from 0900 to 1000. The end no longer follows the start
    // once it is typed, even if it is the same.
    for start in [[ONE, ZERO, ZERO, ZERO], [ONE, ONE, ZERO, ZERO]] {
        let end = retype(4, &[ONE, ZERO, ZERO, ZERO]);
        let back_to_start = [[TAB; 3].as_slice(), &[BACKSPACE; 4], &start].concat();
        let keys = [vec![A], end, back_to_start].concat();
        assert_eq!(refused(&keys), (message.clone(), vec![4]), "{start:?}");
    }
    // The date is what is wrong when the event ends on an earlier day.
    let year_1111 = [ONE, ONE, ONE, ONE, ONE, ZERO, ONE, ZERO];
    let keys = [vec![A], retype(3, &year_1111)].concat();
    assert_eq!(refused(&keys), (message, vec![3]));
}

#[test]
fn a_later_start_takes_the_end_along_on_screen_and_saves() {
    let owner = run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
        next_frame(&[]);
        next_frame(&[N]);
        let mut frame = next_frame(&[A]);
        for key in retype(2, &[ONE, ONE, ZERO, ZERO]) {
            frame = next_frame(&[key]);
        }
        let shows = |time| find(&frame, time, ColorRole::TextPrimary).is_some();
        assert!(shows("1100") && shows("1200") && !shows("1000"));
        let saved = next_frame(&[ENTER]);
        assert_hint_readable(&saved, Locale::EnUs, "calendar.detail_hint", "saved");
        // The same for an event that is there already.
        frame = next_frame(&[E]);
        for key in retype(2, &[ONE, ZERO, ZERO, ZERO]) {
            frame = next_frame(&[key]);
        }
        let shows = |time| find(&frame, time, ColorRole::TextPrimary).is_some();
        assert!(shows("1000") && shows("1100") && !shows("1200"));
        let saved = next_frame(&[ENTER]);
        assert_hint_readable(&saved, Locale::EnUs, "calendar.detail_hint", "saved");
        next_frame(&[ESCAPE]);
    });
    assert_eq!(owner.writes, 2);
}

#[test]
fn the_first_problem_is_shown_first_and_correcting_each_one_saves() {
    let owner = run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
        next_frame(&[]);
        next_frame(&[N]);
        // No title, and a start time of "090".
        for key in [TAB, TAB, BACKSPACE] {
            next_frame(&[key]);
        }
        let expected = (vec!["calendar.title_required"], vec![0]);
        assert_eq!(shown(&next_frame(&[ENTER])), expected);

        // Typing goes into the focused field and takes the message away.
        assert_eq!(shown(&next_frame(&[A])), (vec![], vec![0]));
        let expected = (vec!["calendar.invalid_date_time"], vec![2]);
        assert_eq!(shown(&next_frame(&[ENTER])), expected);

        assert_eq!(shown(&next_frame(&[ZERO])), (vec![], vec![2]));
        let saved = next_frame(&[ENTER]);
        assert_hint_readable(&saved, Locale::EnUs, "calendar.detail_hint", "saved");
        next_frame(&[ESCAPE]);
    });
    assert_eq!(owner.writes, 1);
}

#[test]
fn an_event_whose_times_are_not_editable_still_names_a_missing_title() {
    let (snapshot, events) = stored(1, "");
    assert_eq!(
        CalendarEditor::edit(events[0].draft.clone()).field_count(),
        1
    );
    let owner = run_product(SIZE, MemoryOwner::new(snapshot), |next_frame| {
        next_frame(&[]);
        next_frame(&[ENTER]);
        next_frame(&[E]);
        // Deleting the space draws nothing, so do it with the "1" after it.
        assert_eq!(events[0].draft.title, "Synthetic 1");
        next_frame(&[BACKSPACE, BACKSPACE]);
        for _ in 0.."Synthetic".len() {
            next_frame(&[BACKSPACE]);
        }
        let frame = next_frame(&[ENTER]);
        let message = text(Locale::EnUs, "calendar.title_required");
        assert!(find(&frame, message, ColorRole::TextSecondary).is_some());
        next_frame(&[ESCAPE]);
        next_frame(&[ESCAPE]);
    });
    assert_eq!(owner.writes, 0);
}

#[test]
fn each_field_error_marks_the_focused_field_and_is_drawn_like_the_form_error() {
    let errors = [
        (EditorError::TitleRequired, "calendar.title_required"),
        (EditorError::InvalidDateTime, "calendar.invalid_date_time"),
        (
            EditorError::EndNotAfterStart,
            "calendar.end_not_after_start",
        ),
    ];
    for locale in LOCALES {
        for focused in 0..5 {
            let editor = editor("Plan", focused);
            for height in [200, 164, 112] {
                let at = |error, key| {
                    let frame =
                        event_editor(ready(320, height), locale, &editor, true, Some(error));
                    find(&frame, text(locale, key), ColorRole::TextSecondary)
                        .unwrap_or_else(|| panic!("{key}: {locale:?} {height}"))
                };
                let place = at(EditorError::InvalidInput, "calendar.invalid_edit");
                for (error, key) in errors {
                    assert_eq!(at(error, key), place, "{key}: {locale:?} {height}");
                }
            }
            for (error, key) in errors {
                let form = editor_form(&editor, Some(error));
                assert_eq!(form.error.unwrap().name.as_str(), key);
                for (index, field) in form.fields.iter().enumerate() {
                    AccessibleField::new(field.control, field.error_message).unwrap();
                    assert_eq!(field.control.state.invalid, index == focused);
                    let message = field.error_message.map(|message| message.as_str());
                    assert_eq!(message, (index == focused).then_some(key));
                }
            }
        }
    }
}
