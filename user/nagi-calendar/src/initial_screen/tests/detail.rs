//! Drawn-pixel checks for the event detail and delete confirmation.

use super::*;
use crate::initial_screen::detail_screen;

const HINTS: [(bool, &str); 2] = [
    (false, "calendar.detail_hint"),
    (true, "calendar.delete_hint"),
];

fn event(title: &str, location: &str, description: &str) -> Event {
    let mut event = stored_events().1.remove(0);
    event.draft.title = title.to_owned();
    event.draft.location = location.to_owned();
    event.draft.description = description.to_owned();
    event
}

fn words(prefix: &str, count: usize) -> String {
    let words: Vec<_> = (10..10 + count).map(|n| format!("{prefix}{n}")).collect();
    words.join(" ")
}

fn draw(size: (u16, u16), locale: Locale, event: &Event, confirm: bool) -> InitialFrame {
    draw_named(size, locale, event, confirm).0
}

fn draw_named(
    size: (u16, u16),
    locale: Locale,
    event: &Event,
    confirm: bool,
) -> (InitialFrame, bool) {
    event_detail(
        ready(size.0, size.1),
        locale,
        event,
        Date::new(2026, 12, 8).unwrap(),
        &DisplayPolicy::tokyo().unwrap(),
        confirm,
    )
}

#[test]
fn long_text_wraps_between_words_and_stays_readable() {
    let title = words("Title", 9);
    let location = words("Place", 9);
    let description = words("Note", 18);
    let event = event(&title, &location, &description);
    for locale in LOCALES {
        for (confirm, hint) in HINTS {
            let context = format!("{locale:?} confirm={confirm}");
            let frame = draw((320, 200), locale, &event, confirm);
            for word in title.split(' ') {
                assert!(
                    find(&frame, word, ColorRole::TextPrimary).is_some(),
                    "{word}: {context}"
                );
            }
            for word in location.split(' ').chain(description.split(' ')) {
                assert!(
                    find(&frame, word, ColorRole::TextSecondary).is_some(),
                    "{word}: {context}"
                );
            }
            assert_hint_readable(&frame, locale, hint, &context);
        }
    }
}

#[test]
fn japanese_and_unbroken_text_wrap_inside_the_surface() {
    let japanese: String = "開始日終了日題名".repeat(10);
    let address = "abcdefghijklmnopqrstuvwxyz0123456789".repeat(2);
    let frame = draw(
        (320, 200),
        Locale::JaJp,
        &event(&japanese, &address, ""),
        false,
    );
    // 296 pixels hold 29 full-width or 42 half-width characters.
    let characters: Vec<char> = japanese.chars().collect();
    for line in characters.chunks(29) {
        let line: String = line.iter().collect();
        assert!(
            find(&frame, &line, ColorRole::TextPrimary).is_some(),
            "{line}"
        );
    }
    for line in [&address[..42], &address[42..]] {
        assert!(
            find(&frame, line, ColorRole::TextSecondary).is_some(),
            "{line}"
        );
    }
}

#[test]
fn line_breaks_in_the_description_start_new_lines() {
    let event = event("Plan", "", "first\nsecond\r\n\nthird\n");
    let frame = draw((320, 200), Locale::EnUs, &event, false);
    let at = |line| {
        find(&frame, line, ColorRole::TextSecondary).unwrap_or_else(|| panic!("{line} unreadable"))
    };
    let (x, first) = at("first");
    let (second_x, second) = at("second");
    let (third_x, third) = at("third");
    assert_eq!((second_x, third_x), (x, x));
    assert!(second >= first + 9);
    assert_eq!(third - second, 2 * (second - first));
    // The break itself leaves no mark after the text.
    let end = x + "second".len() as i32 * 7;
    for y in second..second + 9 {
        assert_eq!(pixel(&frame, end, y), Some(rgba(ColorRole::Canvas)));
        assert_eq!(pixel(&frame, end + 3, y), Some(rgba(ColorRole::Canvas)));
    }
}

#[test]
fn short_events_keep_their_positions() {
    let frame = draw(
        (320, 200),
        Locale::EnUs,
        &event("Plan", "Room", "Bring notes"),
        false,
    );
    let at = |value, role| find(&frame, value, role);
    assert_eq!(at("Calendar", ColorRole::TextPrimary), Some((8, 8)));
    assert_eq!(at("Plan", ColorRole::TextPrimary), Some((12, 34)));
    assert_eq!(at("All day", ColorRole::TextSecondary), Some((12, 58)));
    assert_eq!(at("Room", ColorRole::TextSecondary), Some((12, 82)));
    assert_eq!(at("Bring notes", ColorRole::TextSecondary), Some((12, 106)));
    assert_eq!(
        at("Esc back  e edit  d delete", ColorRole::TextSecondary),
        Some((8, 182))
    );
}

#[test]
fn low_surfaces_leave_out_lines_instead_of_covering_the_keys() {
    let event = event("Plan", "Room", "Bring notes");
    for locale in LOCALES {
        for (confirm, hint) in HINTS {
            for height in 30..=200 {
                let context = format!("{locale:?} {height} confirm={confirm}");
                let frame = draw((320, height), locale, &event, confirm);
                assert!(
                    find(&frame, "Plan", ColorRole::TextPrimary).is_some(),
                    "title: {context}"
                );
                assert_hint_readable(&frame, locale, hint, &context);
                let shown = |value| find(&frame, value, ColorRole::TextSecondary).is_some();
                let rows = [
                    shown(text(locale, "calendar.all_day")),
                    shown("Room"),
                    shown("Bring notes"),
                ];
                // A row appears only once everything above it is shown.
                assert!(
                    rows.is_sorted_by(|above, below| above >= below),
                    "{context}"
                );
                assert!(rows[2] || height < 100, "{rows:?}: {context}");
                // Nothing else is drawn just above the keys.
                let (_, hint_y) = text(locale, hint)
                    .split("  ")
                    .find_map(|part| find(&frame, part, ColorRole::TextSecondary))
                    .unwrap();
                for x in 0..320 {
                    assert_eq!(
                        pixel(&frame, x, hint_y - 2),
                        Some(rgba(ColorRole::Canvas)),
                        "{x}: {context}"
                    );
                }
            }
        }
    }
}

#[test]
fn text_that_does_not_fit_is_marked_and_the_other_fields_stay() {
    let title = words("Title", 60);
    let event = event(&title, "Room", &words("Note", 80));
    for locale in LOCALES {
        for (confirm, hint) in HINTS {
            for height in [200, 164, 100] {
                let context = format!("{locale:?} {height} confirm={confirm}");
                let frame = draw((320, height), locale, &event, confirm);
                assert!(
                    find(&frame, "Title10", ColorRole::TextPrimary).is_some(),
                    "{context}"
                );
                assert!(
                    find(&frame, "...", ColorRole::TextPrimary).is_some(),
                    "{context}"
                );
                for value in [text(locale, "calendar.all_day"), "Room", "Note10", "..."] {
                    assert!(
                        find(&frame, value, ColorRole::TextSecondary).is_some(),
                        "{value}: {context}"
                    );
                }
                assert_hint_readable(&frame, locale, hint, &context);
            }
        }
    }
}

#[test]
fn keys_wrap_on_a_narrow_surface() {
    let event = event("Plan", "Room", "");
    for locale in LOCALES {
        for confirm in [false, true] {
            let frame = draw((160, 200), locale, &event, confirm);
            // The delete question is a sentence, so look for its parts.
            let parts: &[&str] = match (confirm, locale) {
                (false, Locale::EnUs) => &["Esc back", "e edit", "d delete"],
                (false, Locale::JaJp) => &["Esc 戻る", "e 編集", "d 削除"],
                (true, Locale::EnUs) => &["Delete?", "y/Enter", "confirm,", "Esc", "cancel"],
                (true, Locale::JaJp) => &["削除しますか", "y/Enter", "Esc"],
            };
            for part in parts {
                assert!(
                    find(&frame, part, ColorRole::TextSecondary).is_some(),
                    "{part}: {locale:?} confirm={confirm}"
                );
            }
        }
    }
}

#[test]
fn every_assigned_size_draws_a_frame() {
    let event = event(&words("Title", 40), "開始日", "a\n\n\nb\t\u{7}");
    for locale in LOCALES {
        for confirm in [false, true] {
            for width in [1, 7, 16, 17, 24, 25, 34, 60, 128, 320] {
                for height in [1, 8, 17, 18, 19, 29, 30, 45, 200] {
                    let frame = draw((width, height), locale, &event, confirm);
                    assert_eq!((frame.width, frame.height), (width, height));
                }
            }
        }
    }
}

#[test]
fn screen_metadata_matches_the_drawn_heading_and_keys() {
    let event = event("Plan", "Room", "");
    for locale in LOCALES {
        for (confirm, hint) in HINTS {
            let screen = detail_screen(confirm);
            let role = if confirm {
                AccessibleRole::Dialog
            } else {
                AccessibleRole::Group
            };
            assert_eq!(screen.role, role);
            let description = screen.description.unwrap().as_str();
            assert_eq!(text(locale, description), text(locale, hint));
            let frame = draw((320, 164), locale, &event, confirm);
            let name = text(locale, screen.name.as_str());
            assert!(find(&frame, name, ColorRole::TextPrimary).is_some());
            assert_hint_readable(&frame, locale, description, "metadata");
        }
    }
}

/// The parts of the delete question that a 128 pixel wide surface keeps whole.
fn question_parts(locale: Locale) -> &'static [&'static str] {
    match locale {
        Locale::EnUs => &["Delete? y/Enter", "confirm, Esc", "cancel"],
        Locale::JaJp => &["削除しますか", "y/Enter", "確定", "Esc", "取消"],
    }
}

#[test]
fn a_pending_delete_names_its_event_or_cannot_be_confirmed() {
    let short = event("Plan", "Room", "Bring notes");
    let long = event(&words("Title", 40), "Room", "Bring notes");
    for locale in LOCALES {
        for (event, name) in [(&short, "Plan"), (&long, "Title10")] {
            for height in 1..=200 {
                let context = format!("{locale:?} {name} {height}");
                let (frame, named) = draw_named((128, height), locale, event, true);
                let readable = find(&frame, name, ColorRole::TextPrimary).is_some()
                    && question_parts(locale)
                        .iter()
                        .all(|part| find(&frame, part, ColorRole::TextSecondary).is_some());
                assert_eq!(named, readable, "{context}");
                assert!(named || height < 45, "{context}");
            }
            // One line holds the question here, or not even that.
            assert!(draw_named((320, 20), locale, event, true).1);
            assert!(!draw_named((320, 19), locale, event, true).1);
            assert!(!draw_named((24, 200), locale, event, true).1);
        }
    }
}

/// Presses the keys in the real product loop.
#[test]
fn product_deletes_only_an_event_the_confirmation_names() {
    const D: u16 = 32;
    const Y: u16 = 21;
    const ENTER: u16 = 28;
    const KEYPAD_ENTER: u16 = 96;
    const ESCAPE: u16 = 1;

    for (size, confirmable) in [
        ((320, 200), true),
        ((128, 45), true),
        ((128, 40), false),
        ((320, 19), false),
    ] {
        let (snapshot, events) = stored_events();
        let policy = DisplayPolicy::tokyo().unwrap();
        let day = Date::new(2026, 12, 8).unwrap();
        let rows = list_day(&events, day, &policy, 16).unwrap();
        let screen = |confirm| draw(size, Locale::EnUs, &rows[0], confirm).rgba8;
        let owner = run_product(size, MemoryOwner::new(snapshot), |next_frame| {
            next_frame(&[]);
            assert!(next_frame(&[ENTER]).rgba8 == screen(false), "{size:?}");
            assert!(next_frame(&[D]).rgba8 == screen(true), "{size:?}");
            if confirmable {
                // The next frame is the agenda without the event.
                next_frame(&[Y]);
            } else {
                // Refused keys present nothing, so Escape has the next frame.
                let frame = next_frame(&[Y, ENTER, KEYPAD_ENTER, ESCAPE]);
                assert!(frame.rgba8 == screen(false), "{size:?}");
                next_frame(&[ESCAPE]);
            }
        });
        assert_eq!(owner.writes, usize::from(confirmable), "{size:?}");
    }
}
