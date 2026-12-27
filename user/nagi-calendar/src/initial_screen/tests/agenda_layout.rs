//! The agenda on low and narrow surfaces.

use super::*;
use crate::initial_screen::{agenda_hint, agenda_row_height, text_width, COMPACT_ROW_HEIGHT};
use nagi_ui::{spacing, SpacingRole};

#[allow(dead_code)]
mod focus_outline {
    include!("../../../../../tests/fixtures/focus_outline.rs");
}

fn draw(
    size: (u16, u16),
    locale: Locale,
    clock_missing: bool,
    rows: &[Event],
    selected: Option<usize>,
) -> AgendaView {
    agenda(
        ready(size.0, size.1),
        locale,
        Date::new(2026, 12, 8).unwrap(),
        clock_missing,
        rows,
        selected.map(|index| &rows[index].id),
        &DisplayPolicy::tokyo().unwrap(),
    )
}

/// The lines of key names under a list of `events` with readable titles.
fn hint_lines(locale: Locale, width: u16, events: usize) -> Vec<String> {
    let width = i32::from(width) - 16;
    wrap_hint(&agenda_hint(locale, events, events > 0), width)
        .iter()
        .flat_map(|line| wrap_text(line, width))
        .collect()
}

/// The hint is either completely readable or not drawn at all.
fn assert_hint_whole(frame: &InitialFrame, locale: Locale, events: usize, context: &str) -> bool {
    let lines = hint_lines(locale, frame.width, events);
    let readable = lines
        .iter()
        .filter(|line| find(frame, line, ColorRole::TextSecondary).is_some())
        .count();
    assert!(
        readable == 0 || readable == lines.len(),
        "{readable} of {} hint lines: {context}",
        lines.len()
    );
    readable > 0
}

#[test]
fn the_selected_row_is_visible_on_every_surface_with_room_for_one() {
    let (_, events) = stored_events();
    for locale in LOCALES {
        for clock_missing in [false, true] {
            for width in [320, 160] {
                let mut lowest = None;
                for height in (1..90).chain((90..=200).step_by(11)) {
                    let context = format!("{locale:?} {width}x{height} {clock_missing}");
                    let size = (width, height);
                    let view = draw(size, locale, clock_missing, &events, Some(3));
                    let hint = assert_hint_whole(&view.frame, locale, 5, &context);
                    if view.shows_selection {
                        lowest.get_or_insert(height);
                        assert_selected_row_visible(&view.frame, &events[3], &context);
                    } else {
                        assert_eq!(lowest, None, "{context}");
                        let title = &events[3].draft.title;
                        assert!(find(&view.frame, title, ColorRole::TextPrimary).is_none());
                    }
                    assert!(
                        hint || height < if width == 320 { 45 } else { 67 },
                        "{context}"
                    );
                }
                // One line of text in its focus frame.
                assert_eq!(lowest, Some(17));
            }
        }
    }
}

#[test]
fn the_focus_outline_follows_only_the_selected_agenda_row() {
    let (_, events) = stored_events();
    let row_padding = i32::from(spacing(SpacingRole::Small));
    for locale in LOCALES {
        for (height, inset, row_height) in [
            (200, row_padding, agenda_row_height()),
            (20, 4, COMPACT_ROW_HEIGHT),
        ] {
            for selection in [Some(0), Some(events.len() - 1), None] {
                let view = draw((320, height), locale, false, &events, selection);
                let bounds = if let Some(index) = selection {
                    assert!(view.shows_selection);
                    let title = &events[index].draft.title;
                    let (_, y) = find(&view.frame, title, ColorRole::TextPrimary)
                        .expect("the selected event title must be on screen");
                    (8, y - inset, 304, row_height)
                } else {
                    (0, 0, 0, 0)
                };
                let actual = view
                    .frame
                    .rgba8
                    .chunks_exact(4)
                    .map(|pixel| pixel == rgba(ColorRole::Focus));
                let expected = focus_outline::mask(320, i32::from(height), bounds);
                assert!(actual.eq(expected), "{locale:?} {height}px, {selection:?}");
            }
        }
    }
}

#[test]
fn an_empty_day_keeps_its_message_clear_of_the_keys() {
    for locale in LOCALES {
        for clock_missing in [false, true] {
            for width in [320, 160] {
                for height in (9..90).chain((90..=200).step_by(11)) {
                    let context = format!("{locale:?} {width}x{height} {clock_missing}");
                    let view = draw((width, height), locale, clock_missing, &[], None);
                    let message = text(locale, "calendar.empty");
                    assert!(
                        find(&view.frame, message, ColorRole::TextSecondary).is_some(),
                        "{context}"
                    );
                    let hint = assert_hint_whole(&view.frame, locale, 0, &context);
                    assert!(
                        hint || height < if width == 320 { 26 } else { 37 },
                        "{context}"
                    );
                    assert!(!view.shows_selection);
                }
            }
        }
    }
}

#[test]
fn a_full_size_agenda_keeps_its_positions() {
    let (_, events) = stored_events();
    for locale in LOCALES {
        let frame = draw((320, 200), locale, true, &events, Some(0)).frame;
        let clock = text(locale, "calendar.clock_unavailable");
        let at = |value: &str, role| find(&frame, value, role);
        assert_eq!(at(clock, ColorRole::TextSecondary), Some((8, 21)));
        // The last line of keys keeps its place; English has one more above.
        let hint = hint_lines(locale, 320, events.len());
        assert_eq!(hint.len(), if locale == Locale::EnUs { 2 } else { 1 });
        for (line, y) in hint.iter().rev().zip([186, 175]) {
            assert_eq!(at(line, ColorRole::TextSecondary), Some((8, y)));
        }
        assert_eq!(pixel(&frame, 8, 32), Some(rgba(ColorRole::Focus)));
        let empty = draw((320, 200), locale, true, &[], None).frame;
        let message = text(locale, "calendar.empty");
        let found = find(&empty, message, ColorRole::TextSecondary);
        assert_eq!(found, Some((12, 48)));
    }
}

#[test]
fn a_title_that_does_not_fit_is_marked() {
    let (_, mut events) = stored_events();
    events[0].draft.title = "abcdefghij".repeat(8);
    let frame = draw((320, 200), Locale::EnUs, false, &events, Some(0)).frame;
    let shown = format!("{}...", &events[0].draft.title[..38]);
    assert!(find(&frame, &shown, ColorRole::TextPrimary).is_some());
    let short = &events[1].draft.title;
    assert!(find(&frame, short, ColorRole::TextPrimary).is_some());
}

#[test]
fn a_row_is_selectable_only_while_part_of_its_title_can_be_read() {
    let (_, mut events) = stored_events();
    for locale in LOCALES {
        for title in ["Weekly plan", "旅行の予定と持ち物"] {
            events[0].draft.title = title.to_owned();
            // A whole row, and a row without its time.
            for height in [200, 20] {
                let mut shown = Vec::new();
                for width in 1..=130 {
                    let view = draw((width, height), locale, false, &events, Some(0));
                    let reads =
                        |value: &str| find(&view.frame, value, ColorRole::TextPrimary).is_some();
                    let readable = reads(title)
                        || title
                            .char_indices()
                            .skip(1)
                            .any(|(end, _)| reads(&format!("{}...", &title[..end])));
                    let context = format!("{locale:?} {title} {width}x{height}");
                    assert_eq!(view.shows_selection, readable, "{context}");
                    if view.shows_selection {
                        shown.push(width);
                    }
                }
                // 32 pixels around the text, then the first letter and "...".
                let first = &title[..title.chars().next().unwrap().len_utf8()];
                let lowest = (32 + text_width(first) + text_width("...")) as u16;
                assert_eq!(shown, (lowest..=130).collect::<Vec<_>>());
            }
        }
    }
}

#[test]
fn every_assigned_size_draws_an_agenda() {
    let (_, events) = stored_events();
    for locale in LOCALES {
        for rows in [&events[..], &[]] {
            for width in [1, 7, 16, 17, 30, 60] {
                for height in [1, 8, 40, 200] {
                    let selected = (!rows.is_empty()).then_some(0);
                    let frame = draw((width, height), locale, true, rows, selected).frame;
                    assert_eq!((frame.width, frame.height), (width, height));
                }
            }
        }
    }
}

/// Presses Enter in the real product loop.
#[test]
fn product_opens_only_an_event_that_is_on_screen() {
    const ENTER: u16 = 28;
    const KEYPAD_ENTER: u16 = 96;
    const ESCAPE: u16 = 1;
    for (width, height, opens) in [
        (320, 100, true),
        (320, 40, true),
        (320, 16, false),
        (54, 200, false),
    ] {
        let (snapshot, events) = stored_events();
        let size = (width, height);
        let rows = list_day(
            &events,
            Date::new(2026, 12, 8).unwrap(),
            &DisplayPolicy::tokyo().unwrap(),
            16,
        )
        .unwrap();
        let shown = draw(size, Locale::EnUs, false, &rows, Some(0)).shows_selection;
        assert_eq!(shown, opens);
        let owner = MemoryOwner::new(snapshot);
        let owner = if opens {
            run_product(size, owner, |next_frame| {
                let agenda = next_frame(&[]);
                let detail = next_frame(&[ENTER]);
                assert!(find(&detail, &rows[0].draft.title, ColorRole::TextPrimary).is_some());
                assert!(next_frame(&[ESCAPE]).rgba8 == agenda.rgba8);
            })
        } else {
            // An opened event would draw a frame and need a second Escape.
            let last = [ENTER, KEYPAD_ENTER, ESCAPE];
            let first_frame = |next_frame: &mut dyn FnMut(&[u16]) -> InitialFrame| {
                next_frame(&[]);
            };
            run_product_until(size, owner, first_frame, &last)
        };
        assert_eq!(owner.writes, 0);
    }
}

#[test]
fn the_calendar_does_not_draw_a_focus_color_if_the_agenda_row_has_no_room() {
    let (_, events) = stored_events();
    for locale in LOCALES {
        let compact = draw((320, 16), locale, false, &events, Some(3));
        assert!(!compact.shows_selection);
        assert!(compact
            .frame
            .rgba8
            .chunks_exact(4)
            .all(|pixel| pixel != rgba(ColorRole::Focus)));

        let visible = draw((320, 20), locale, false, &events, Some(3));
        assert!(visible.shows_selection);
        let (_, y) = find(
            &visible.frame,
            &events[3].draft.title,
            ColorRole::TextPrimary,
        )
        .expect("selected Calendar title is readable");
        let bounds = (8, y - 4, 304, COMPACT_ROW_HEIGHT);
        let actual = visible
            .frame
            .rgba8
            .chunks_exact(4)
            .map(|pixel| pixel == rgba(ColorRole::Focus));
        assert!(actual.eq(focus_outline::mask(320, 20, bounds)));
    }
}
