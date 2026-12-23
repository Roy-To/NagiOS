//! Which day an event is on must be readable wherever the event is shown.

use super::*;
use nagi_calendar_core::model::DurationMode;
use nagi_calendar_core::time::{LocalDateTime, ResolveChoice, ZoneId};

const SIZE: (u16, u16) = (320, 200);
const ESCAPE: u16 = 1;
const BACKSPACE: u16 = 14;
const TAB: u16 = 15;
const E: u16 = 18;
const ENTER: u16 = 28;
const A: u16 = 30;
const N: u16 = 49;

fn date(year: u16, month: u8, day: u8) -> Date {
    Date::new(year, month, day).unwrap()
}

fn timed(start: (Date, u8), end: (Date, u8)) -> Schedule {
    let at = |(date, hour)| LocalDateTime::new(date, hour, 0, 0, 0).unwrap();
    Schedule::Zoned {
        start: at(start),
        end: at(end),
        zone: ZoneId::new("Asia/Tokyo").unwrap(),
        start_choice: ResolveChoice::Earlier,
        end_choice: ResolveChoice::Earlier,
        duration_mode: DurationMode::Wall,
    }
}

fn all_day(start: Date, end_exclusive: Date) -> Schedule {
    Schedule::AllDay {
        start,
        end_exclusive,
    }
}

fn event(schedule: Schedule) -> Event {
    let mut event = stored(1, "").1.remove(0);
    event.draft.schedule = schedule;
    event
}

fn shows(frame: &InitialFrame, value: &str) -> bool {
    [ColorRole::TextPrimary, ColorRole::TextSecondary]
        .into_iter()
        .any(|role| find(frame, value, role).is_some())
}

#[test]
fn the_detail_and_the_delete_question_name_the_date() {
    let (eve, new_year) = (date(2026, 12, 31), date(2027, 1, 1));
    let whole_day = |locale, dates| format!("{} {dates}", text(locale, "calendar.all_day"));
    for locale in LOCALES {
        for (schedule, expected) in [
            (
                timed((eve, 9), (eve, 10)),
                "2026-12-31 09:00-10:00".to_owned(),
            ),
            (
                timed((date(2062, 12, 8), 9), (date(2062, 12, 8), 10)),
                "2062-12-08 09:00-10:00".to_owned(),
            ),
            (
                timed((date(2026, 12, 8), 23), (date(2026, 12, 9), 1)),
                "2026-12-08 23:00-12-09 01:00".to_owned(),
            ),
            (
                timed((eve, 23), (new_year, 1)),
                "2026-12-31 23:00-2027-01-01 01:00".to_owned(),
            ),
            (all_day(eve, new_year), whole_day(locale, "2026-12-31")),
            (
                all_day(date(2026, 12, 8), date(2026, 12, 11)),
                whole_day(locale, "2026-12-08 - 12-10"),
            ),
            (
                all_day(eve, date(2027, 1, 3)),
                whole_day(locale, "2026-12-31 - 2027-01-02"),
            ),
        ] {
            let event = event(schedule);
            for mode in [DetailMode::Read, DetailMode::ConfirmDelete] {
                let view = event_detail(
                    ready(SIZE.0, SIZE.1),
                    locale,
                    &event,
                    &DisplayPolicy::tokyo().unwrap(),
                    mode,
                    0,
                );
                assert!(
                    shows(&view.frame, &expected),
                    "{expected}: {locale:?} {mode:?}"
                );
                assert!(
                    !shows(&view.frame, &format!("{expected} -")),
                    "more than {expected}: {locale:?} {mode:?}"
                );
            }
        }
    }
}

#[test]
fn a_small_delete_question_keeps_the_whole_time() {
    let day = date(2026, 12, 8);
    let event = event(timed((day, 9), (day, 10)));
    for locale in LOCALES {
        for height in 100..=130 {
            let view = event_detail(
                ready(120, height),
                locale,
                &event,
                &DisplayPolicy::tokyo().unwrap(),
                DetailMode::ConfirmDelete,
                0,
            );
            assert!(view.names_event, "{locale:?} {height}");
            assert!(
                shows(&view.frame, "10:00"),
                "the end is cut off: {locale:?} {height}"
            );
        }
    }
}

#[test]
fn the_agenda_names_the_year_of_a_time_in_another_year() {
    let (eve, new_year) = (date(2026, 12, 31), date(2027, 1, 1));
    let over_new_year = [event(timed((eve, 23), (new_year, 1)))];
    let over_midnight = [event(timed(
        (date(2026, 12, 8), 23),
        (date(2026, 12, 9), 1),
    ))];
    for (rows, day, expected) in [
        (&over_new_year, eve, "23:00-2027-01-01 01:00"),
        (&over_new_year, new_year, "2026-12-31 23:00-01:00"),
        (&over_midnight, date(2026, 12, 8), "23:00-12-09 01:00"),
        (&over_midnight, date(2026, 12, 9), "12-08 23:00-01:00"),
    ] {
        let view = agenda(
            ready(SIZE.0, SIZE.1),
            Locale::EnUs,
            day,
            false,
            rows,
            Some(&rows[0].id),
            &DisplayPolicy::tokyo().unwrap(),
        );
        assert!(shows(&view.frame, expected), "{expected}");
    }
}

/// Press keys that each change the screen.
fn press(next_frame: &mut dyn FnMut(&[u16]) -> InitialFrame, keys: &[u16]) -> InitialFrame {
    let mut frame = None;
    for &key in keys {
        frame = Some(next_frame(&[key]));
    }
    frame.unwrap()
}

/// Keys that replace the eight digits of a date field.
fn replace_date(digits: &str) -> Vec<u16> {
    let digit = |digit: u8| match digit {
        b'0' => 11,
        digit => u16::from(digit - b'0') + 1,
    };
    let mut keys = vec![BACKSPACE; 8];
    keys.extend(digits.bytes().map(digit));
    keys
}

/// From the title field: put the start and the end on other dates.
fn move_to(start: &str, end: &str) -> Vec<u16> {
    let mut keys = vec![TAB];
    keys.extend(replace_date(start));
    keys.extend([TAB, TAB]);
    keys.extend(replace_date(end));
    keys
}

#[test]
fn an_event_saved_on_another_day_is_selected_in_the_agenda_of_that_day() {
    let (snapshot, events) = stored(1, "");
    let owner = run_product(SIZE, MemoryOwner::new(snapshot), |next_frame| {
        next_frame(&[]);
        press(next_frame, &[N, A, A, A]);
        press(next_frame, &move_to("20620101", "20620101"));
        let saved = press(next_frame, &[ENTER]);
        assert!(shows(&saved, "2062-01-01 09:00-10:00"));
        let agenda = press(next_frame, &[ESCAPE]);
        assert!(shows(&agenda, "Calendar 2062-01-01"));
        let mut created = events[0].clone();
        created.draft.title = "aaa".to_owned();
        assert_selected_row_visible(&agenda, &created, "created");

        // The same when an edit moves the event, here over a midnight.
        press(next_frame, &[ENTER, E]);
        press(next_frame, &move_to("20620203", "20620204"));
        let moved = press(next_frame, &[ENTER]);
        assert!(shows(&moved, "2062-02-03 09:00-02-04 10:00"));
        let agenda = press(next_frame, &[ESCAPE]);
        assert!(shows(&agenda, "Calendar 2062-02-03"));
        assert_selected_row_visible(&agenda, &created, "moved");
    });
    assert_eq!(owner.writes, 2);
}

#[test]
fn an_event_that_is_still_on_the_shown_day_keeps_that_day() {
    // The stored event covers a century; its first day is not the shown one.
    let owner = MemoryOwner::new(stored(1, "").0);
    let owner = run_product(SIZE, owner, |next_frame| {
        let heading = |frame: &InitialFrame| frame.rgba8[..320 * 20 * 4].to_vec();
        let before = next_frame(&[]);
        press(next_frame, &[ENTER, E, A, ENTER]);
        let after = press(next_frame, &[ESCAPE]);
        assert!(shows(&after, "Synthetic 1a"));
        assert!(heading(&after) == heading(&before));
    });
    assert_eq!(owner.writes, 1);
}
