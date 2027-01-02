//! M07.03 and M07.05 on every width and height the Desktop can assign, in
//! English and Japanese, with long titles: no text is cut at any edge of the
//! surface, a line that is left out is left out whole, the buttons under the
//! screen keep their whole names, and the selected row keeps its focus frame.

use super::*;
use crate::initial_screen::{
    event_editor_view, full_date, pointer_bar, text_width, whole_or_shortened, POINTER_FULL_WIDTH,
    POINTER_MIN_WIDTH,
};

const LONG_TITLES: [&str; 2] = [
    "Quarterly planning review with the design and engineering teams",
    "来年度の予算と採用計画についての部門横断の打ち合わせ",
];

fn day() -> Date {
    Date::new(2026, 12, 8).unwrap()
}

/// Five events with long English and Japanese titles, a place and a note.
fn long_events() -> Vec<Event> {
    let (_, events) = stored_events_with("Bring the signed forms 署名済みの書類を持参");
    events
        .into_iter()
        .enumerate()
        .map(|(index, mut event)| {
            event.draft.title = LONG_TITLES[index % 2].to_owned();
            event.draft.location = "Conference room 4B, north building 北棟".to_owned();
            event
        })
        .collect()
}

/// Every size up to the 320×200 the Calendar draws: all widths at a tall and
/// a low height, all heights at a wide and a narrow width.
fn sizes() -> impl Iterator<Item = (u16, u16)> {
    (1..=320)
        .flat_map(|width| [(width, 200), (width, 60)])
        .chain((1..=200).flat_map(|height| [(320, height), (140, height)]))
}

fn is_text(pixel: Option<[u8; 4]>) -> bool {
    [
        ColorRole::TextPrimary,
        ColorRole::TextSecondary,
        ColorRole::Danger,
    ]
    .into_iter()
    .any(|role| pixel == Some(rgba(role)))
}

/// No glyph pixel of any line fell outside the frame, at the top, bottom,
/// left or right: every drawn line is whole. Text is also kept 8 pixels from
/// the left and right edges, so a text pixel there is a line that ran past
/// where it should end. `skip` are columns of a scroll bar, which is not text.
fn assert_no_text_at_the_edges(frame: &InitialFrame, skip: &[i32], context: &str) {
    assert_eq!(
        take_text_off_canvas(),
        0,
        "glyph pixels cut at an edge: {context}"
    );
    let (width, height) = (i32::from(frame.width), i32::from(frame.height));
    for y in 0..height {
        for x in (0..8.min(width)).chain((width - 8).max(0)..width) {
            if !skip.contains(&x) {
                assert!(
                    !is_text(pixel(frame, x, y)),
                    "text cut at ({x}, {y}): {context}"
                );
            }
        }
    }
}

#[test]
fn agenda_lines_are_never_cut_at_the_edge() {
    let events = long_events();
    let policy = DisplayPolicy::tokyo().unwrap();
    for locale in LOCALES {
        for clock_missing in [false, true] {
            for rows in [&events[..], &[]] {
                for (width, height) in sizes() {
                    let selected = (!rows.is_empty()).then(|| &rows[0].id);
                    let view = agenda(
                        ready(width, height),
                        locale,
                        day(),
                        clock_missing,
                        rows,
                        selected,
                        &policy,
                    );
                    let context = format!(
                        "{locale:?} clock missing {clock_missing}, {} events, {width}x{height}",
                        rows.len()
                    );
                    assert_no_text_at_the_edges(&view.frame, &[], &context);
                }
            }
        }
    }
}

/// The heading is drawn whole, or the date alone, or the start of the date
/// before "...", or not at all where the list needs its line. It is never
/// cut, and from 160 pixels on it is always there whole.
#[test]
fn the_agenda_heading_names_the_day_as_far_as_it_fits() {
    let events = long_events();
    let policy = DisplayPolicy::tokyo().unwrap();
    for locale in LOCALES {
        let heading = format!("{} {}", text(locale, "calendar.title"), full_date(day()));
        let date = full_date(day());
        for rows in [&events[..], &[]] {
            for width in 1..=320u16 {
                let room = i32::from(width) - 16;
                let view = agenda(
                    ready(width, 200),
                    locale,
                    day(),
                    false,
                    rows,
                    rows.first().map(|event| &event.id),
                    &policy,
                );
                let context = format!("{locale:?}, {} events, width {width}", rows.len());
                let expected = if text_width(&heading) <= room {
                    Some(heading.clone())
                } else {
                    whole_or_shortened(&date, room)
                };
                // Without the heading the list starts at the top, where the
                // heading leaves the background.
                let drawn = pixel(&view.frame, 8, 0) == Some(rgba(ColorRole::Canvas))
                    && (8..17).any(|y| {
                        (0..i32::from(width))
                            .any(|x| pixel(&view.frame, x, y) == Some(rgba(ColorRole::TextPrimary)))
                    });
                if drawn || width >= 160 {
                    let expected = expected.unwrap_or_else(|| panic!("drawn: {context}"));
                    assert_eq!(
                        find(&view.frame, &expected, ColorRole::TextPrimary),
                        Some((8, 8)),
                        "{expected:?}: {context}"
                    );
                }
            }
        }
    }
}

/// The note about the clock and the message of an empty day are whole, or
/// their start before "...", wherever they are drawn.
#[test]
fn the_clock_note_and_the_empty_day_message_are_whole_or_marked() {
    let policy = DisplayPolicy::tokyo().unwrap();
    for locale in LOCALES {
        for width in 1..=320u16 {
            let view = agenda(ready(width, 200), locale, day(), true, &[], None, &policy);
            let context = format!("{locale:?}, width {width}");
            let room = i32::from(width);
            let note = whole_or_shortened(text(locale, "calendar.clock_unavailable"), room - 16);
            let message = whole_or_shortened(text(locale, "calendar.empty"), room - 20);
            // Each line is whole or shortened where it is drawn at all.
            let drawn = |x, top: i32| {
                (top..top + 9).any(|y| {
                    (x..i32::from(width))
                        .any(|x| pixel(&view.frame, x, y) == Some(rgba(ColorRole::TextSecondary)))
                })
            };
            if drawn(8, 21) {
                let note = note.unwrap_or_else(|| panic!("clock note drawn: {context}"));
                assert_eq!(
                    find(&view.frame, &note, ColorRole::TextSecondary),
                    Some((8, 21)),
                    "{note:?}: {context}"
                );
            }
            if let Some(message) = message.filter(|_| drawn(12, 48)) {
                assert_eq!(
                    find(&view.frame, &message, ColorRole::TextSecondary).map(|(x, _)| x),
                    Some(12),
                    "{message:?}: {context}"
                );
            }
            // Wide enough for all of both, both are whole.
            if width >= 160 {
                for key in ["calendar.clock_unavailable", "calendar.empty"] {
                    assert!(
                        find(&view.frame, text(locale, key), ColorRole::TextSecondary).is_some(),
                        "{key}: {context}"
                    );
                }
            }
        }
    }
}

#[test]
fn detail_editor_and_unavailable_screens_are_never_cut_at_the_edge() {
    let events = long_events();
    let policy = DisplayPolicy::tokyo().unwrap();
    for locale in LOCALES {
        for (width, height) in sizes() {
            let size = format!("{locale:?} {width}x{height}");
            for event in &events[..2] {
                for mode in [
                    DetailMode::Read,
                    DetailMode::ConfirmDelete,
                    DetailMode::DeleteFailed,
                ] {
                    for scroll in [0, 99] {
                        let view = event_detail(
                            ready(width, height),
                            locale,
                            event,
                            &policy,
                            mode,
                            scroll,
                        );
                        // A detail that scrolls marks its place 7 pixels from the right.
                        let right = i32::from(width) - 7;
                        let bar = if view.max_scroll > 0 {
                            vec![right, right + 1, right + 2]
                        } else {
                            Vec::new()
                        };
                        let context = format!("detail {mode:?} scroll {scroll} {size}");
                        assert_no_text_at_the_edges(&view.frame, &bar, &context);
                    }
                }
            }
            for title in LONG_TITLES {
                for focused in [0, 4] {
                    for error in [
                        None,
                        Some(EditorError::TitleRequired),
                        Some(EditorError::EventChanged),
                        Some(EditorError::DiscardAsked),
                    ] {
                        let frame = event_editor(
                            ready(width, height),
                            locale,
                            &editor(title, focused),
                            focused == 0,
                            error,
                        );
                        let context = format!("editor {error:?} field {focused} {size}");
                        assert_no_text_at_the_edges(&frame, &[], &context);
                    }
                }
            }
            let frame = unavailable(ready(width, height), locale);
            assert_no_text_at_the_edges(&frame, &[], &format!("unavailable {size}"));
        }
    }
}

/// The question whether to discard the input is drawn whole, beside the field
/// or on a screen of its own, wherever Escape asks it. It is never cut.
#[test]
fn the_discard_question_is_whole_wherever_it_is_asked() {
    for locale in LOCALES {
        let question = text(locale, EditorError::DiscardAsked.message().as_str());
        for (width, height) in sizes() {
            let ready = ready(width, height);
            if !crate::initial_screen::can_ask_to_discard(ready, locale) {
                continue;
            }
            let view = event_editor_view(
                ready,
                locale,
                &editor(LONG_TITLES[0], 0),
                true,
                Some(EditorError::DiscardAsked),
            );
            let room = i32::from(width.min(320)) - 16;
            let whole = find(&view.frame, question, ColorRole::TextSecondary).is_some()
                || wrap_text(question, room)
                    .iter()
                    .all(|line| find(&view.frame, line, ColorRole::TextSecondary).is_some());
            assert!(
                whole,
                "the question is not whole: {locale:?} {width}x{height}"
            );
        }
    }
}

/// The row of buttons under the screen: every name is whole inside its
/// button, the buttons stay clear of each other and of the edges, and none is
/// left out: all of them where the row is wide, the way out where it is not.
#[test]
fn pointer_buttons_keep_their_whole_names() {
    let sets: [[(u16, &str); 4]; 5] = [
        [
            (105, "calendar.pointer.previous_day"),
            (106, "calendar.pointer.next_day"),
            (49, "calendar.pointer.new"),
            (1, "calendar.pointer.close"),
        ],
        [
            (1, "calendar.pointer.cancel"),
            (108, "calendar.pointer.next_field"),
            (103, "calendar.pointer.previous_field"),
            (28, "calendar.pointer.save"),
        ],
        [
            (0, "calendar.pointer.keep"),
            (0, ""),
            (0, ""),
            (1, "calendar.pointer.discard"),
        ],
        [
            (1, "calendar.pointer.back"),
            (18, "calendar.pointer.edit"),
            (32, "calendar.pointer.delete"),
            (0, ""),
        ],
        [
            (1, "calendar.pointer.cancel"),
            (0, ""),
            (0, ""),
            (28, "calendar.pointer.confirm_delete"),
        ],
    ];
    for locale in LOCALES {
        for labels in &sets {
            let names: Vec<_> = labels
                .iter()
                .filter(|(_, key)| !key.is_empty())
                .map(|(_, key)| text(locale, key))
                .collect();
            for width in POINTER_MIN_WIDTH..=320 {
                let context = format!("{locale:?} {names:?} width {width}");
                let mut frame = InitialFrame {
                    width,
                    height: 180,
                    rgba8: vec![0; usize::from(width) * 180 * 4],
                };
                let targets = pointer_bar(&mut frame, locale, labels);
                assert_eq!(take_text_off_canvas(), 0, "a cut button name: {context}");
                let wanted = if width >= POINTER_FULL_WIDTH {
                    names.len()
                } else {
                    1
                };
                assert_eq!(targets.len(), wanted, "a button is missing: {context}");
                for (index, (_, rect)) in targets.iter().enumerate() {
                    assert!(
                        rect.x >= 8 && rect.x + rect.width <= i32::from(width) - 8,
                        "a button past the margin: {context}"
                    );
                    if let Some((_, next)) = targets.get(index + 1) {
                        assert!(rect.x + rect.width < next.x, "buttons touch: {context}");
                    }
                    let readable = names.iter().any(|name| {
                        find(&frame, name, ColorRole::TextSecondary).is_some_and(|(x, y)| {
                            x >= rect.x + 2
                                && x + text_width(name) <= rect.x + rect.width - 2
                                && y > rect.y
                                && y + 9 < rect.y + rect.height
                        })
                    });
                    assert!(readable, "a button name is cut: {context}");
                }
            }
        }
    }
}

/// M07.05: wherever the agenda says the selected event is on screen, its row
/// has the focus frame.
#[test]
fn the_selected_row_keeps_its_focus_frame_at_every_size() {
    let events = long_events();
    let policy = DisplayPolicy::tokyo().unwrap();
    let focus = rgba(ColorRole::Focus);
    for locale in LOCALES {
        for clock_missing in [false, true] {
            for selected in [0, 4] {
                for (width, height) in sizes() {
                    let view = agenda(
                        ready(width, height),
                        locale,
                        day(),
                        clock_missing,
                        &events,
                        Some(&events[selected].id),
                        &policy,
                    );
                    take_text_off_canvas();
                    if view.shows_selection {
                        let framed = view
                            .frame
                            .rgba8
                            .chunks_exact(4)
                            .filter(|pixel| *pixel == focus)
                            .count();
                        assert!(
                            framed >= 4,
                            "no focus frame on the selected row: {locale:?} \
                             clock missing {clock_missing} row {selected} {width}x{height}"
                        );
                    }
                }
            }
        }
    }
}
