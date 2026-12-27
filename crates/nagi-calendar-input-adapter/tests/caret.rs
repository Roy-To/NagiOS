//! Editing in the middle of a field, on a screen that asks for it. On any other
//! the text is changed at its end only.

use nagi_calendar_core::model::{CalendarId, DurationMode, EventDraft, Schedule};
use nagi_calendar_core::time::{Date, LocalDateTime, ResolveChoice, ZoneId};
use nagi_calendar_input_adapter::CalendarKey::{Backspace, Delete, Navigation, Space, Text};
use nagi_calendar_input_adapter::{CalendarEditor, CalendarKey, EditorProblem};
use nagi_ui::interaction::KeyCode;

const LEFT: CalendarKey = Navigation(KeyCode::ArrowLeft);
const RIGHT: CalendarKey = Navigation(KeyCode::ArrowRight);
const HOME: CalendarKey = Navigation(KeyCode::Home);
const END: CalendarKey = Navigation(KeyCode::End);
const TAB: CalendarKey = Navigation(KeyCode::Tab);
const UP: CalendarKey = Navigation(KeyCode::ArrowUp);

/// 2026-12-08 09:00-10:00
fn plain(title: &str) -> CalendarEditor {
    let at = |hour| LocalDateTime::new(Date::new(2026, 12, 8).unwrap(), hour, 0, 0, 0).unwrap();
    let schedule = Schedule::Zoned {
        start: at(9),
        end: at(10),
        zone: ZoneId::new("Asia/Tokyo").unwrap(),
        start_choice: ResolveChoice::Earlier,
        end_choice: ResolveChoice::Earlier,
        duration_mode: DurationMode::Wall,
    };
    let calendar = CalendarId::new("cal_caret".to_owned()).unwrap();
    CalendarEditor::edit(EventDraft::new(calendar, title, schedule))
}

fn editor(title: &str) -> CalendarEditor {
    plain(title).with_moving_caret()
}

fn press(editor: &mut CalendarEditor, keys: &[CalendarKey]) {
    for key in keys {
        editor.handle(*key);
    }
}

#[test]
fn keys_work_where_the_caret_is() {
    for (keys, title, caret) in [
        (&[][..], "Plan", 4),
        (&[LEFT, LEFT, Text('x')], "Plxan", 3),
        (&[LEFT, LEFT, Space], "Pl an", 3),
        (&[LEFT, Backspace], "Pln", 2),
        (&[LEFT, LEFT, Delete], "Pln", 2),
        (&[HOME, Text('A')], "APlan", 1),
        (&[HOME, Delete, Delete], "an", 0),
        (&[HOME, RIGHT, END, Text('s')], "Plans", 5),
        // Nothing is before the start or after the end.
        (&[HOME, LEFT, Backspace], "Plan", 0),
        (&[RIGHT, Delete], "Plan", 4),
    ] {
        let mut event = editor("Plan");
        press(&mut event, keys);
        assert_eq!(event.fields()[0], title, "{keys:?}");
        assert_eq!(event.caret(), Some(caret), "{keys:?}");
    }
}

#[test]
fn the_caret_moves_over_whole_characters() {
    let mut event = editor("会議A");
    press(&mut event, &[LEFT, LEFT]);
    assert_eq!(event.caret(), Some("会".len()));
    press(&mut event, &[Text('1'), Delete]);
    assert_eq!(event.fields()[0], "会1A");
    press(&mut event, &[HOME, RIGHT, Backspace]);
    assert_eq!(event.fields()[0], "1A");
}

#[test]
fn a_field_is_entered_at_its_end() {
    let mut event = editor("Plan");
    press(&mut event, &[HOME, TAB]);
    assert_eq!((event.focused(), event.caret()), (1, Some(8)));
    press(&mut event, &[LEFT, UP]);
    assert_eq!((event.focused(), event.caret()), (0, Some(4)));
}

#[test]
fn one_digit_of_a_date_is_corrected_in_place() {
    let mut event = editor("Plan").with_end_following_start();
    // 1208 to 1108, and the end goes along.
    press(&mut event, &[TAB, LEFT, LEFT, Backspace]);
    assert_eq!(event.fields()[1], "2026108");
    assert_eq!(event.fields()[3], "20261208");
    press(&mut event, &[Text('1')]);
    assert_eq!(event.fields()[1], "20261108");
    assert_eq!(event.fields()[3], "20261108");
    // The field takes no more than it holds, wherever the caret is.
    press(&mut event, &[HOME, Text('5'), Text('x'), Space]);
    assert_eq!(event.fields()[1], "20261108");
    // Delete is an edit like the others.
    press(&mut event, &[TAB, HOME, Delete, Text('1')]);
    assert_eq!(event.fields()[2], "1900");
    assert_eq!(event.fields()[4], "2000");
}

#[test]
fn deleting_in_the_end_holds_it() {
    let mut event = editor("Plan").with_end_following_start();
    press(&mut event, &[UP, HOME, Delete, Text('1'), UP, UP]);
    press(&mut event, &[HOME, RIGHT, Delete, Text('8')]);
    assert_eq!(event.fields()[2], "0800");
    assert_eq!(event.fields()[4], "1000");
}

#[test]
fn a_refused_field_is_ready_for_typing() {
    let mut event = editor("Plan");
    press(&mut event, &[TAB, TAB, Backspace, TAB, TAB, HOME]);
    assert_eq!(event.submit(), Err(EditorProblem::InvalidDateTime));
    assert_eq!((event.focused(), event.caret()), (2, Some(3)));
    // Refused again in the same field, the caret stays where it is.
    press(&mut event, &[LEFT]);
    assert_eq!(event.submit(), Err(EditorProblem::InvalidDateTime));
    assert_eq!(event.caret(), Some(2));
    press(&mut event, &[Text('0')]);
    assert!(event.submit().is_ok());
}

#[test]
fn the_text_is_changed_at_its_end_unless_the_screen_asks_for_a_caret() {
    let mut event = plain("Plan");
    assert_eq!(event.caret(), None);
    for key in [LEFT, HOME, RIGHT, END, Delete] {
        press(&mut event, &[key, Text('x')]);
        assert_eq!(event.fields()[0], "Planx", "{key:?}");
        press(&mut event, &[key, Backspace]);
        assert_eq!(event.fields()[0], "Plan", "{key:?}");
    }
    press(&mut event, &[TAB, LEFT, Backspace, Text('9')]);
    assert_eq!(event.fields()[1], "20261209");
}
