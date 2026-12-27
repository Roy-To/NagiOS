//! When the event is, in the question whether to delete it, for events with more
//! text than the surface has room for.

use super::*;
use crate::initial_screen::{detail_hint_lines, detail_screen, wrap_text, DETAIL_LINE_PITCH};
use nagi_calendar_core::model::DurationMode;
use nagi_calendar_core::time::{LocalDateTime, ResolveChoice, ZoneId};

const TIME: &str = "2026-12-31 23:00-2027-01-01 01:00";
const MODES: [DetailMode; 2] = [DetailMode::ConfirmDelete, DetailMode::DeleteFailed];
const WIDTHS: [u16; 3] = [120, 200, 320];

fn event(title: &str, location: &str, description: &str) -> Event {
    let at = |(year, month, day), hour| {
        LocalDateTime::new(Date::new(year, month, day).unwrap(), hour, 0, 0, 0).unwrap()
    };
    let mut event = stored(1, "").1.remove(0);
    event.draft.schedule = Schedule::Zoned {
        start: at((2026, 12, 31), 23),
        end: at((2027, 1, 1), 1),
        zone: ZoneId::new("Asia/Tokyo").unwrap(),
        start_choice: ResolveChoice::Earlier,
        end_choice: ResolveChoice::Earlier,
        duration_mode: DurationMode::Wall,
    };
    event.draft.title = title.to_owned();
    event.draft.location = location.to_owned();
    event.draft.description = description.to_owned();
    event
}

fn draw(size: (u16, u16), locale: Locale, event: &Event, mode: DetailMode) -> (InitialFrame, bool) {
    let policy = DisplayPolicy::tokyo().unwrap();
    let view = event_detail(ready(size.0, size.1), locale, event, &policy, mode, 0);
    (view.frame, view.names_event)
}

fn shows_time(frame: &InitialFrame, width: u16) -> bool {
    wrap_text(TIME, i32::from(width) - 24)
        .iter()
        .all(|line| find(frame, line, ColorRole::TextSecondary).is_some())
}

#[test]
fn a_long_title_never_hides_the_time() {
    let title = "planning ".repeat(40);
    let place = "building ".repeat(10);
    for (location, description) in [("", ""), (place.as_str(), ""), (&place, &place)] {
        let short = event("planning", location, description);
        let long = event(&title, location, description);
        for locale in LOCALES {
            for mode in MODES {
                for width in WIDTHS {
                    let mut possible = 0;
                    for height in (20..=240).step_by(7) {
                        let size = (width, height);
                        // Wherever the time has room below a title of one line.
                        let (frame, named) = draw(size, locale, &short, mode);
                        if !shows_time(&frame, width) {
                            continue;
                        }
                        possible += 1;
                        let context = format!("{locale:?} {mode:?} {size:?} {description:?}");
                        let (frame, still_named) = draw(size, locale, &long, mode);
                        assert!(shows_time(&frame, width), "{context}");
                        assert!(
                            find(&frame, "planning", ColorRole::TextPrimary).is_some(),
                            "{context}"
                        );
                        assert_eq!(still_named, named, "{context}");
                    }
                    assert!(possible > 10, "{possible} {width}");
                }
            }
        }
    }
}

#[test]
fn the_room_beside_the_time_goes_to_the_title() {
    // 200 pixels wide: a title of three lines and a time of two.
    let title = "one two three four five six seven eight nine ten eleven twelve thirteen";
    let lines = wrap_text(title, 176);
    assert_eq!(lines.len(), 3);
    let event = event(title, "", "");
    // How many title lines are whole.
    let shown_at = |height| {
        let (frame, _) = draw(
            (200, height),
            Locale::EnUs,
            &event,
            DetailMode::ConfirmDelete,
        );
        let shown = |line: &&String| find(&frame, line, ColorRole::TextPrimary).is_some();
        (shows_time(&frame, 200), lines.iter().filter(shown).count())
    };
    let first = (40..=200).find(|&height| shown_at(height).0).unwrap();
    assert!(first <= 100, "{first}");
    let seen: Vec<_> = (first..=200).map(shown_at).collect();
    assert!(seen.iter().all(|&(time, _)| time), "{seen:?}");
    assert_eq!(seen[0].1, 0, "the title is cut where the time just fits");
    assert!(seen.contains(&(true, 1)), "{seen:?}");
    assert_eq!(seen.last(), Some(&(true, 3)));
    // The heading gives way to the whole title too.
    let headless = |height| {
        let (frame, _) = draw(
            (200, height),
            Locale::EnUs,
            &event,
            DetailMode::ConfirmDelete,
        );
        let heading = text(Locale::EnUs, "calendar.title");
        find(&frame, heading, ColorRole::TextPrimary).is_none()
    };
    assert!((first..=200).any(|height| shown_at(height).1 == 3 && headless(height)));
}

#[test]
fn the_description_and_then_the_place_give_way_to_the_time() {
    let role = ColorRole::TextSecondary;
    let bare = event("planning", "", "");
    for title in ["planning", &"planning ".repeat(40)] {
        let full = event(title, "Room", "Note");
        for locale in LOCALES {
            for mode in MODES {
                for width in WIDTHS {
                    // Which of the two are shown, from the lowest surface up.
                    let mut seen = Vec::new();
                    for height in (20..=240).step_by(3) {
                        let size = (width, height);
                        if !shows_time(&draw(size, locale, &bare, mode).0, width) {
                            continue;
                        }
                        let context = format!("{locale:?} {mode:?} {size:?} {title:.10}");
                        let (frame, _) = draw(size, locale, &full, mode);
                        assert!(shows_time(&frame, width), "{context}");
                        let shows = |value| find(&frame, value, role).is_some();
                        let now = (shows("Room"), shows("Note"));
                        if now == (true, true) && seen.last() != Some(&now) {
                            // No line is left free where the last one is back.
                            let screen = detail_screen(mode, false);
                            let hint =
                                detail_hint_lines(&screen, locale, i32::from(width) - 16).remove(0);
                            let (_, hint_y) = find(&frame, &hint, role).unwrap();
                            let (_, note_y) = find(&frame, "Note", role).unwrap();
                            assert!(hint_y - note_y < 2 * DETAIL_LINE_PITCH, "{context}");
                        }
                        seen.push(now);
                    }
                    seen.dedup();
                    // Each comes back once, as soon as there is room for it.
                    assert_eq!(
                        seen,
                        [(false, false), (true, false), (true, true)],
                        "{locale:?} {mode:?} {width}"
                    );
                }
            }
        }
    }
}
