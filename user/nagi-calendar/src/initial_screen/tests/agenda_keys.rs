//! The keys the agenda names, and what it is to assistive technology.

use super::*;
use crate::initial_screen::{agenda_with_selected_index, pointer_contains};
use nagi_ui::AccessibleRole;

const DAY: &str = "calendar.agenda_key.day";
const SELECT: &str = "calendar.agenda_key.select";
const OPEN: &str = "calendar.agenda_key.open";
const NEW: &str = "calendar.agenda_key.new";
const CLOSE: &str = "calendar.agenda_key.close";

fn draw(size: (u16, u16), locale: Locale, rows: &[Event]) -> AgendaView {
    agenda(
        ready(size.0, size.1),
        locale,
        Date::new(2026, 12, 8).unwrap(),
        false,
        rows,
        rows.first().map(|event| &event.id),
        &DisplayPolicy::tokyo().unwrap(),
    )
}

fn named_keys(frame: &InitialFrame, locale: Locale) -> Vec<&'static str> {
    [DAY, SELECT, OPEN, NEW, CLOSE]
        .into_iter()
        .filter(|key| find(frame, text(locale, key), ColorRole::TextSecondary).is_some())
        .collect()
}

#[test]
fn the_agenda_names_the_keys_that_work_and_no_others() {
    for locale in LOCALES {
        // Every entry fits these widths, so none is broken over two lines.
        for width in [320, 240, 160, 120] {
            for (count, expected) in [
                (0, vec![DAY, NEW, CLOSE]),
                (1, vec![DAY, OPEN, NEW, CLOSE]),
                (2, vec![DAY, SELECT, OPEN, NEW, CLOSE]),
            ] {
                let (_, events) = stored(count, "");
                let view = draw((width, 200), locale, &events);
                let named = named_keys(&view.frame, locale);
                assert_eq!(named, expected, "{locale:?} {width} {count}");
            }
        }
    }
}

#[test]
fn enter_is_not_named_where_it_cannot_open_the_event() {
    for locale in LOCALES {
        let (_, mut events) = stored(1, "");
        // Nothing of this title can be read.
        events[0].draft.title = "  ".to_owned();
        let view = draw((320, 200), locale, &events);
        assert!(!view.shows_selection);
        assert_eq!(named_keys(&view.frame, locale), [DAY, NEW, CLOSE]);
    }
}

/// The keys left out of the hint really do nothing in the product loop.
#[test]
fn product_ignores_the_keys_the_agenda_does_not_name() {
    const ESCAPE: u16 = 1;
    const ENTER: u16 = 28;
    const KEYPAD_ENTER: u16 = 96;
    const UP: u16 = 103;
    const DOWN: u16 = 108;
    for (count, unnamed) in [(0, &[UP, DOWN, ENTER, KEYPAD_ENTER][..]), (1, &[UP, DOWN])] {
        let (snapshot, _) = stored(count, "");
        let mut last = unnamed.to_vec();
        last.push(ESCAPE);
        let first_frame = |next_frame: &mut dyn FnMut(&[u16]) -> InitialFrame| {
            let frame = next_frame(&[]);
            let named = named_keys(&frame, Locale::EnUs);
            assert_eq!(named.contains(&OPEN), count > 0);
            assert!(!named.contains(&SELECT) && named.contains(&CLOSE));
        };
        // A key that did something would draw one more frame.
        let owner = run_product_until((320, 200), MemoryOwner::new(snapshot), first_frame, &last);
        assert_eq!(owner.writes, 0);
    }
}

#[test]
fn the_agenda_is_a_list_or_an_empty_state_with_the_drawn_texts() {
    for locale in LOCALES {
        for (count, role, keyboard) in [
            (0, AccessibleRole::Status, KeyboardOperation::None),
            (
                2,
                AccessibleRole::List,
                KeyboardOperation::NavigateAndActivate,
            ),
        ] {
            let (_, events) = stored(count, "");
            let view = draw((320, 200), locale, &events);
            assert_eq!((view.screen.role, view.screen.keyboard), (role, keyboard));
            assert_eq!(view.screen.focusable, count > 0);
            assert_eq!(view.screen.state.focused, count > 0);
            let name = format!("{} 2026-12-08", text(locale, view.screen.name.as_str()));
            assert!(find(&view.frame, &name, ColorRole::TextPrimary).is_some());
            assert_eq!(view.screen.description.is_some(), count == 0);
            if let Some(key) = view.screen.description {
                let message = text(locale, key.as_str());
                assert!(find(&view.frame, message, ColorRole::TextSecondary).is_some());
            }
        }
    }
}

#[test]
fn pointer_rows_match_the_visible_slice_and_exclude_the_list_border() {
    let (_, events) = stored(6, "");
    let day = Date::new(2026, 12, 8).unwrap();
    let policy = DisplayPolicy::tokyo().unwrap();
    for height in [200, 30] {
        let view = agenda_with_selected_index(
            ready(320, height),
            Locale::EnUs,
            day,
            false,
            &events,
            Some(5),
            &policy,
        );
        assert!(!view.pointer_rows.is_empty(), "height {height}");
        assert_eq!(view.pointer_rows.last().unwrap().0, 5);
        for (index, row) in &view.pointer_rows {
            assert!(pointer_contains(
                *row,
                (row.x + 1) as u16,
                (row.y + 1) as u16
            ));
            assert!(!pointer_contains(
                *row,
                (row.x - 1) as u16,
                (row.y + 1) as u16
            ));
            assert!(find(
                &view.frame,
                &events[*index].draft.title,
                ColorRole::TextPrimary
            )
            .is_some());
        }
    }
}

#[test]
fn primary_click_opens_the_event_whose_title_is_drawn() {
    let (snapshot, events) = stored(3, "");
    let (owner, ended) = run_product_with_inputs(
        (320, 200),
        MemoryOwner::new(snapshot),
        |next_frame| {
            let _ = next_frame(&[]);
            let agenda = next_frame(&[SurfaceInputKind::Key {
                code: 108,
                pressed: true,
            }]);
            let title = &events[1].draft.title;
            let (x, y) = find(&agenda, title, ColorRole::TextPrimary).unwrap();
            let click = |button, pressed| SurfaceInputKind::PointerButton {
                button,
                pressed,
                x: x as u16,
                y: y as u16,
            };
            let detail = next_frame(&[click(2, true), click(1, false), click(1, true)]);
            assert!(find(&detail, title, ColorRole::TextPrimary).is_some());
            assert!(find(&detail, &events[0].draft.title, ColorRole::TextPrimary).is_none());
            let _ = next_frame(&[SurfaceInputKind::Key {
                code: 1,
                pressed: true,
            }]);
        },
        &[SurfaceInputKind::Key {
            code: 1,
            pressed: true,
        }],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 0);
}
