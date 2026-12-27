//! Changing when an event starts keeps its length, until its end is edited, on
//! a screen that asks for it. On any other the end stays.

use nagi_calendar_core::model::{CalendarId, DurationMode, EventDraft, Schedule};
use nagi_calendar_core::time::{Date, LocalDateTime, ResolveChoice, ZoneId};
use nagi_calendar_input_adapter::{CalendarEditor, CalendarKey, EditorProblem};
use nagi_ui::interaction::KeyCode;

const START_DATE: usize = 1;
const START_TIME: usize = 2;
const END_DATE: usize = 3;
const END_TIME: usize = 4;

fn calendar() -> CalendarId {
    CalendarId::new("cal_end_follows".to_owned()).unwrap()
}

fn at(year: u16, month: u8, day: u8, hour: u8, minute: u8) -> LocalDateTime {
    LocalDateTime::new(Date::new(year, month, day).unwrap(), hour, minute, 0, 0).unwrap()
}

fn draft(start: LocalDateTime, end: LocalDateTime) -> EventDraft {
    let schedule = Schedule::Zoned {
        start,
        end,
        zone: ZoneId::new("Asia/Tokyo").unwrap(),
        start_choice: ResolveChoice::Earlier,
        end_choice: ResolveChoice::Earlier,
        duration_mode: DurationMode::Wall,
    };
    EventDraft::new(calendar(), "Plan", schedule)
}

fn editor(start: LocalDateTime, end: LocalDateTime) -> CalendarEditor {
    CalendarEditor::edit(draft(start, end)).with_end_following_start()
}

/// 2026-12-08 09:00-10:00
fn hour() -> CalendarEditor {
    editor(at(2026, 12, 8, 9, 0), at(2026, 12, 8, 10, 0))
}

/// Goes to a field, removes `remove` characters and types `text`.
fn change(editor: &mut CalendarEditor, field: usize, remove: usize, text: &str) {
    while editor.focused() != field {
        editor.handle(CalendarKey::Navigation(KeyCode::Tab));
    }
    for _ in 0..remove {
        editor.handle(CalendarKey::Backspace);
    }
    for character in text.chars() {
        editor.handle(CalendarKey::Text(character));
    }
}

fn end(editor: &CalendarEditor) -> [&str; 2] {
    [&editor.fields()[END_DATE], &editor.fields()[END_TIME]]
}

#[test]
fn the_end_keeps_its_distance_from_a_new_start() {
    let mut event = hour();
    change(&mut event, START_DATE, 2, "20");
    assert_eq!(end(&event), ["20261220", "1000"]);
    change(&mut event, START_TIME, 4, "2330");
    assert_eq!(end(&event), ["20261221", "0030"]);
    // Earlier works the same, over the end of a year too.
    change(&mut event, START_DATE, 8, "20251231");
    assert_eq!(end(&event), ["20260101", "0030"]);
    let Schedule::Zoned { start, end, .. } = event.submit().unwrap().schedule else {
        panic!("the schedule changed its kind");
    };
    assert_eq!(start, at(2025, 12, 31, 23, 30));
    assert_eq!(end, at(2026, 1, 1, 0, 30));
}

#[test]
fn a_new_event_and_one_over_several_days_keep_their_length() {
    let mut new = CalendarEditor::new(calendar(), Date::new(2026, 12, 8).unwrap())
        .unwrap()
        .with_end_following_start();
    change(&mut new, START_TIME, 4, "1415");
    assert_eq!(end(&new), ["20261208", "1515"]);

    let mut trip = editor(at(2028, 2, 26, 18, 0), at(2028, 2, 28, 9, 30));
    change(&mut trip, START_DATE, 2, "28");
    assert_eq!(end(&trip), ["20280301", "0930"]);
}

#[test]
fn the_end_stays_unless_the_screen_asks_for_it() {
    let (start, end_time) = (at(2026, 12, 8, 9, 0), at(2026, 12, 8, 10, 0));
    for mut event in [
        CalendarEditor::new(calendar(), start.date()).unwrap(),
        CalendarEditor::edit(draft(start, end_time)),
    ] {
        change(&mut event, 0, 0, "x");
        change(&mut event, START_TIME, 4, "0830");
        assert_eq!(end(&event), ["20261208", "1000"]);
        assert!(event.submit().is_ok());
        change(&mut event, START_DATE, 2, "20");
        assert_eq!(end(&event), ["20261208", "1000"]);
        assert_eq!(event.submit(), Err(EditorProblem::EndNotAfterStart));
    }
}

#[test]
fn an_edited_end_stays_where_the_user_put_it() {
    for (field, remove, text, expected) in [
        (END_TIME, 4, "1100", ["20261208", "1100"]),
        (END_DATE, 1, "9", ["20261209", "1000"]),
        // Typing the same end again is a decision as well.
        (END_TIME, 1, "0", ["20261208", "1000"]),
    ] {
        let mut event = hour();
        change(&mut event, field, remove, text);
        change(&mut event, START_DATE, 2, "20");
        assert_eq!(end(&event), expected);
        assert_eq!(event.submit(), Err(EditorProblem::EndNotAfterStart));
    }
}

#[test]
fn an_erased_end_is_not_filled_in_again() {
    let mut event = hour();
    change(&mut event, END_TIME, 2, "");
    change(&mut event, START_DATE, 2, "20");
    assert_eq!(end(&event), ["20261208", "10"]);
    assert_eq!(event.submit(), Err(EditorProblem::InvalidDateTime));
}

#[test]
fn keys_that_change_nothing_in_the_end_do_not_hold_it() {
    let mut event = hour();
    for field in [END_DATE, END_TIME] {
        // The fields are full, and take digits only.
        change(&mut event, field, 0, "5x");
        event.handle(CalendarKey::Space);
    }
    change(&mut event, START_DATE, 2, "20");
    assert_eq!(end(&event), ["20261220", "1000"]);
}

#[test]
fn a_start_that_is_not_a_time_leaves_the_end_alone() {
    let mut event = hour();
    for text in ["", "2", "25", "259", "2599"] {
        change(&mut event, START_TIME, 4, text);
        assert_eq!(end(&event), ["20261208", "1000"], "{text}");
    }
    assert_eq!(event.submit(), Err(EditorProblem::InvalidDateTime));
    // The length is still the first one once the start is a time again.
    change(&mut event, START_TIME, 4, "1200");
    assert_eq!(end(&event), ["20261208", "1300"]);
}

#[test]
fn an_end_past_the_last_day_is_not_made_up() {
    let mut event = hour();
    change(&mut event, START_DATE, 8, "99991231");
    assert_eq!(end(&event), ["99991231", "1000"]);
    change(&mut event, START_TIME, 4, "2330");
    assert_eq!(end(&event), ["99991231", "1000"]);
    assert_eq!(event.submit(), Err(EditorProblem::EndNotAfterStart));
}

#[test]
fn the_title_does_not_move_the_end() {
    let mut event = hour();
    let before = event.fields()[START_DATE..].to_vec();
    change(&mut event, 0, 4, "Lunch");
    assert_eq!(event.fields()[START_DATE..], before);
}
