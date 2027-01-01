//! Drawn-pixel checks for the event detail and delete confirmation.

use super::*;
use crate::initial_screen::{detail_screen, detail_screen_for_event, DetailView};
use nagi_calendar_core::recurrence::{Frequency, Recurrence, RecurrenceBound};
use std::time::{SystemTime, UNIX_EPOCH};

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

fn repeated_event(title: &str, location: &str, description: &str) -> Event {
    let mut event = event(title, location, description);
    event.draft.recurrence = Some(Recurrence {
        frequency: Frequency::Daily,
        interval: 1,
        bound: RecurrenceBound::Count(3),
    });
    event
}

fn repeated_snapshot() -> Snapshot {
    let mut store = InMemoryStore::new(FixedClock(1_000_000), SequentialIds::new(), 16).unwrap();
    let calendar = store.create_calendar("Synthetic", None).unwrap();
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let tokyo_day = i64::try_from((seconds + 9 * 3_600) / 86_400).unwrap();
    let yesterday = Date::from_epoch_days(tokyo_day)
        .unwrap()
        .add_days(-1)
        .unwrap();
    let mut draft = EventDraft::new(
        calendar.id,
        "Repeated plan",
        Schedule::AllDay {
            start: yesterday,
            end_exclusive: yesterday.add_days(1).unwrap(),
        },
    );
    draft.recurrence = Some(Recurrence {
        frequency: Frequency::Daily,
        interval: 1,
        bound: RecurrenceBound::Count(65_536),
    });
    store.create(draft).unwrap();
    Snapshot::new(
        Revision::new(1).unwrap(),
        store.snapshot().to_bytes().unwrap(),
    )
}

fn words(prefix: &str, count: usize) -> String {
    let words: Vec<_> = (10..10 + count).map(|n| format!("{prefix}{n}")).collect();
    words.join(" ")
}

fn draw(size: (u16, u16), locale: Locale, event: &Event, confirm: bool) -> InitialFrame {
    draw_at(size, locale, event, confirm, 0).frame
}

fn draw_named(
    size: (u16, u16),
    locale: Locale,
    event: &Event,
    confirm: bool,
) -> (InitialFrame, bool) {
    let view = draw_at(size, locale, event, confirm, 0);
    (view.frame, view.names_event)
}

fn draw_at(
    size: (u16, u16),
    locale: Locale,
    event: &Event,
    confirm: bool,
    scroll: usize,
) -> DetailView {
    event_detail(
        ready(size.0, size.1),
        locale,
        event,
        &DisplayPolicy::tokyo().unwrap(),
        mode(confirm),
        scroll,
    )
}

fn mode(confirm: bool) -> DetailMode {
    if confirm {
        DetailMode::ConfirmDelete
    } else {
        DetailMode::Read
    }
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
    let (x, first) = at("Description: first");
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
    let location = at("Location: Room", ColorRole::TextSecondary);
    assert_eq!(location, Some((12, 82)));
    let description = at("Description: Bring notes", ColorRole::TextSecondary);
    assert_eq!(description, Some((12, 106)));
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

/// The delete question does not scroll, so it keeps a line of every field where
/// the time is whole beside them.
#[test]
fn a_pending_delete_marks_text_that_does_not_fit_and_keeps_the_other_fields() {
    let title = words("Title", 60);
    let event = event(&title, "Room", &words("Note", 80));
    for locale in LOCALES {
        for height in [200, 164, 100] {
            let context = format!("{locale:?} {height}");
            let view = draw_at((320, height), locale, &event, true, 0);
            for value in ["Title10", "..."] {
                assert!(
                    find(&view.frame, value, ColorRole::TextPrimary).is_some(),
                    "{value}: {context}"
                );
            }
            for value in [text(locale, "calendar.all_day"), "Room", "Note10", "..."] {
                assert!(
                    find(&view.frame, value, ColorRole::TextSecondary).is_some(),
                    "{value}: {context}"
                );
            }
            assert_hint_readable(&view.frame, locale, "calendar.delete_hint", &context);
            assert_eq!(view.max_scroll, 0);
            let scrolled = draw_at((320, height), locale, &event, true, 7);
            assert!(scrolled.frame.rgba8 == view.frame.rgba8, "{context}");
        }
    }
}

#[test]
fn a_pending_delete_never_shows_a_field_name_without_its_text() {
    let role = ColorRole::TextSecondary;
    for locale in LOCALES {
        for title in ["Title", &words("Title", 40)] {
            let event = event(title, "Room", "Note10 Note11");
            for width in [100, 128, 160, 200, 320] {
                for height in (40..=200).step_by(8) {
                    let frame = draw((width, height), locale, &event, true);
                    let shows = |value: &str| find(&frame, value, role).is_some();
                    for (label, start) in [
                        ("calendar.field.location", "Room"),
                        ("calendar.field.description", "Note10"),
                    ] {
                        let label = format!("{}:", text(locale, label));
                        // The text may be cut after its first character.
                        let labeled = format!("{label} {}", &start[..1]);
                        assert!(
                            !shows(&label) || shows(&labeled) || shows(start),
                            "{label} {locale:?} {width}x{height}"
                        );
                    }
                }
            }
            // Where the English name would take a line of its own, the text goes
            // without. The Japanese one is short enough to stay.
            let label = format!("{}:", text(locale, "calendar.field.description"));
            let named: Vec<bool> = (40..=200)
                .step_by(8)
                .map(|height| draw((128, height), locale, &event, true))
                .filter(|frame| find(frame, "Note10", role).is_some())
                .map(|frame| find(&frame, &label, role).is_some())
                .collect();
            assert!(!named.is_empty(), "{locale:?} {title}");
            if locale == Locale::EnUs {
                assert!(named.contains(&false), "{title}");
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
fn repeated_delete_confirmation_warns_that_all_occurrences_disappear() {
    for (locale, warning) in [
        (Locale::EnUs, "Delete all occurrences? y/Enter; Esc cancel"),
        (
            Locale::JaJp,
            "すべての回を削除しますか？ y/Enterで確定、Escで取消",
        ),
    ] {
        let event = repeated_event("Plan", "Room", "Bring notes");
        let frame = draw((320, 200), locale, &event, true);
        let screen = detail_screen_for_event(mode(true), false, true);
        assert!(
            find(&frame, warning, ColorRole::TextSecondary).is_some(),
            "{locale:?} repeated delete warning is not fully readable"
        );
        assert_eq!(text(locale, screen.description.unwrap().as_str()), warning);
    }
}

#[test]
fn repeated_delete_warning_uses_only_available_japanese_glyphs() {
    let warning = text(Locale::JaJp, "calendar.repeat_delete_hint");
    let missing = glyph('\u{e000}').rows;
    for character in warning.chars().filter(|character| !character.is_ascii()) {
        assert_ne!(
            glyph(character).rows,
            missing,
            "missing product glyph U+{:04X} in {character:?}",
            character as u32
        );
    }
}

#[test]
fn product_repeated_row_uses_the_repeat_delete_warning() {
    const D: u16 = 32;
    const ENTER: u16 = 28;
    const ESCAPE: u16 = 1;

    let owner = run_product(
        (320, 200),
        MemoryOwner::new(repeated_snapshot()),
        |next_frame| {
            let agenda = next_frame(&[]);
            assert!(find(&agenda, "Repeated plan", ColorRole::TextPrimary).is_some());
            next_frame(&[ENTER]);
            let confirmation = next_frame(&[D]);
            assert!(
                find(
                    &confirmation,
                    "Delete all occurrences? y/Enter; Esc cancel",
                    ColorRole::TextSecondary
                )
                .is_some(),
                "a projected repeated row used the ordinary delete warning"
            );
            next_frame(&[ESCAPE]);
            next_frame(&[ESCAPE]);
        },
    );
    assert_eq!(
        owner.writes, 0,
        "cancelling a repeated delete must not write"
    );
}

#[test]
fn ordinary_delete_confirmation_keeps_the_existing_wording() {
    let event = event("Plan", "Room", "Bring notes");
    for locale in LOCALES {
        let frame = draw((320, 200), locale, &event, true);
        let warning = text(locale, "calendar.delete_hint");
        assert!(
            find(&frame, warning, ColorRole::TextSecondary).is_some(),
            "{locale:?} ordinary delete warning changed"
        );
    }
}

#[test]
fn a_repeated_delete_question_fits_a_one_line_surface() {
    let event = repeated_event("Plan", "Room", "");
    for locale in LOCALES {
        let (frame, named) = draw_named((320, 20), locale, &event, true);
        assert!(
            named,
            "{locale:?} repeated event cannot be confirmed on one line"
        );
        let warning = match locale {
            Locale::EnUs => "Delete all occurrences? y/Enter; Esc cancel",
            Locale::JaJp => "すべての回を削除しますか？ y/Enterで確定、Escで取消",
        };
        assert!(
            find(&frame, warning, ColorRole::TextSecondary).is_some(),
            "{locale:?} one-line repeated warning is clipped"
        );
    }
}

#[test]
fn every_assigned_size_draws_a_frame() {
    let event = event(&words("Title", 40), "開始日", "a\n\n\nb\t\u{7}");
    for locale in LOCALES {
        for confirm in [false, true] {
            for width in [1, 7, 16, 17, 24, 25, 34, 60, 128, 320] {
                for height in [1, 8, 17, 18, 19, 29, 30, 45, 200] {
                    for scroll in [0, 1, usize::MAX] {
                        let view = draw_at((width, height), locale, &event, confirm, scroll);
                        assert_eq!((view.frame.width, view.frame.height), (width, height));
                    }
                }
            }
        }
    }
}

#[test]
fn narrow_details_keep_whole_glyphs_out_of_the_right_gutter() {
    let event = event("会議 Topic", "Room", &words("Description", 26));
    for locale in LOCALES {
        for confirm in [false, true] {
            for width in [20, 28, 34, 52] {
                for height in [45, 200] {
                    for scroll in [0, usize::MAX] {
                        let view = draw_at((width, height), locale, &event, confirm, scroll);
                        let frame = view.frame;
                        let background = Some(rgba(ColorRole::Canvas));
                        // The scroll bar stops four pixels short of the right edge.
                        for x in i32::from(width) - 4..i32::from(width) {
                            for y in 0..i32::from(height) {
                                assert_eq!(
                                    pixel(&frame, x, y),
                                    background,
                                    "{locale:?} confirm={confirm} {width}x{height} scroll={scroll}: right gutter at ({x}, {y})"
                                );
                            }
                        }
                    }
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
            let screen = detail_screen(mode(confirm), false);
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
        let assignment = ready(size.0, size.1);
        let content = pointer_content(assignment).unwrap_or(assignment);
        let screen = |confirm| {
            draw(
                (content.max_width, content.max_height),
                Locale::EnUs,
                &rows[0],
                confirm,
            )
        };
        let owner = run_product(size, MemoryOwner::new(snapshot), |next_frame| {
            next_frame(&[]);
            assert!(
                product_content_matches(&next_frame(&[ENTER]), &screen(false)),
                "{size:?}"
            );
            assert!(
                product_content_matches(&next_frame(&[D]), &screen(true)),
                "{size:?}"
            );
            if confirmable {
                // The next frame is the agenda without the event.
                next_frame(&[Y]);
            } else {
                // Refused keys present nothing, so Escape has the next frame.
                let frame = next_frame(&[Y, ENTER, KEYPAD_ENTER, ESCAPE]);
                assert!(product_content_matches(&frame, &screen(false)), "{size:?}");
                next_frame(&[ESCAPE]);
            }
        });
        assert_eq!(owner.writes, usize::from(confirmable), "{size:?}");
    }
}

const SCROLL_HINT: &str = "calendar.detail_scroll_hint";

/// Every text position from the first to the last one.
fn scrolled(size: (u16, u16), locale: Locale, event: &Event) -> Vec<InitialFrame> {
    let max_scroll = draw_at(size, locale, event, false, 0).max_scroll;
    (0..=max_scroll)
        .map(|scroll| {
            let view = draw_at(size, locale, event, false, scroll);
            assert_eq!(view.max_scroll, max_scroll);
            view.frame
        })
        .collect()
}

#[test]
fn scrolling_reaches_every_word_and_keeps_the_keys() {
    let title = words("Title", 30);
    let location = words("Place", 12);
    let description = words("Note", 60);
    let event = event(&title, &location, &description);
    for locale in LOCALES {
        for size in [(320, 200), (320, 164), (320, 60), (320, 30), (160, 200)] {
            let context = format!("{locale:?} {size:?}");
            let frames = scrolled(size, locale, &event);
            assert!(frames.len() > 1, "{context}");
            for (words, role) in [
                (&title, ColorRole::TextPrimary),
                (&location, ColorRole::TextSecondary),
                (&description, ColorRole::TextSecondary),
            ] {
                let mut unread: Vec<_> = words.split(' ').collect();
                for frame in &frames {
                    unread.retain(|word| find(frame, word, role).is_none());
                }
                assert!(unread.is_empty(), "{unread:?}: {context}");
            }
            for frame in &frames {
                assert_hint_readable(frame, locale, SCROLL_HINT, &context);
            }
            // The first position starts the title and the last one ends the
            // description. Asking for more stays there.
            assert!(find(&frames[0], "Title10", ColorRole::TextPrimary).is_some());
            let last = frames.last().unwrap();
            assert!(find(last, "Note69", ColorRole::TextSecondary).is_some());
            let beyond = draw_at(size, locale, &event, false, usize::MAX);
            assert!(beyond.frame.rgba8 == last.rgba8, "{context}");
        }
    }
}

#[test]
fn one_step_moves_the_first_line_by_one_and_skips_nothing() {
    let lines: Vec<_> = (10..50).map(|n| format!("Line{n}")).collect();
    let event = event("Plan", "", &lines.join("\n"));
    let frames = scrolled((320, 200), Locale::EnUs, &event);
    let lines_in = |frame: &InitialFrame| -> Vec<usize> {
        (10..50)
            .filter(|n| find(frame, &format!("Line{n}"), ColorRole::TextSecondary).is_some())
            .collect()
    };
    let mut previous = lines_in(&frames[0]);
    assert_eq!(previous[0], 10);
    for frame in &frames[1..] {
        let current = lines_in(frame);
        // At most one line leaves at the top. Two can enter at the bottom when
        // the space between two fields leaves with it.
        assert!(current.windows(2).all(|pair| pair[1] == pair[0] + 1));
        assert!(current[0] - previous[0] <= 1);
        let ends = (previous.last().unwrap(), current.last().unwrap());
        assert!((*ends.0..=ends.0 + 2).contains(ends.1), "{ends:?}");
        previous = current;
    }
    assert_eq!(previous.last(), Some(&49));
}

#[test]
fn an_event_that_fits_offers_no_scrolling() {
    let event = event("Plan", "Room", "Bring notes");
    for locale in LOCALES {
        for height in 100..=200 {
            let view = draw_at((320, height), locale, &event, false, 3);
            assert_eq!(view.max_scroll, 0, "{locale:?} {height}");
            let start = draw((320, height), locale, &event, false);
            assert!(view.frame.rgba8 == start.rgba8, "{locale:?} {height}");
            let scroll_key = text(locale, SCROLL_HINT).split("  ").last().unwrap();
            assert!(find(&view.frame, scroll_key, ColorRole::TextSecondary).is_none());
            assert_eq!(thumb(&view.frame), None);
        }
    }
}

/// The rows of the position marker at the right edge.
fn thumb(frame: &InitialFrame) -> Option<(i32, i32)> {
    let x = i32::from(frame.width) - 6;
    let marked: Vec<i32> = (0..i32::from(frame.height))
        .filter(|&y| pixel(frame, x, y) == Some(rgba(ColorRole::TextSecondary)))
        .collect();
    Some((*marked.first()?, *marked.last()?))
}

#[test]
fn the_position_marker_follows_the_text() {
    let event = event("Plan", "Room", &words("Note", 80));
    for height in [200, 100, 45] {
        let frames = scrolled((320, height), Locale::EnUs, &event);
        let marks: Vec<_> = frames.iter().map(|frame| thumb(frame).unwrap()).collect();
        assert!(marks.is_sorted(), "{height}: {marks:?}");
        assert!(marks[0].0 < marks.last().unwrap().0, "{height}: {marks:?}");
        let length = marks[0].1 - marks[0].0;
        assert!(marks.iter().all(|mark| mark.1 - mark.0 == length));
    }
}

#[test]
fn labels_name_the_location_and_description() {
    let both = event("Plan", "Room", "Bring notes");
    let title_only = event("Plan", " ", "");
    for locale in LOCALES {
        for confirm in [false, true] {
            let frame = draw((320, 200), locale, &both, confirm);
            let without = draw((320, 200), locale, &title_only, confirm);
            for (key, value) in [
                ("calendar.field.location", "Room"),
                ("calendar.field.description", "Bring notes"),
            ] {
                let label = text(locale, key);
                assert_ne!(label, "Text unavailable.");
                let line = format!("{label}: {value}");
                assert!(find(&frame, &line, ColorRole::TextSecondary).is_some());
                assert!(find(&without, label, ColorRole::TextSecondary).is_none());
            }
        }
    }
}

#[test]
fn new_texts_have_a_glyph_for_every_character() {
    let missing = glyph('\u{e000}').rows;
    for locale in LOCALES {
        for key in [
            "calendar.field.location",
            "calendar.field.description",
            SCROLL_HINT,
        ] {
            for character in text(locale, key).chars() {
                assert_ne!(glyph(character).rows, missing, "{character}: {key}");
            }
        }
    }
}

#[test]
fn scrolling_metadata_matches_the_drawn_keys() {
    let screen = detail_screen(DetailMode::Read, true);
    assert_eq!(screen.role, AccessibleRole::ScrollArea);
    let hint = screen.description.unwrap().as_str();
    let event = event("Plan", "Room", &words("Note", 80));
    for locale in LOCALES {
        assert_eq!(text(locale, hint), text(locale, SCROLL_HINT));
        let frame = draw((320, 164), locale, &event, false);
        assert_hint_readable(&frame, locale, hint, "metadata");
    }
}

/// Presses the keys in the real product loop.
#[test]
fn product_scrolls_the_detail_and_keeps_the_place_around_a_delete_question() {
    const UP: u16 = 103;
    const DOWN: u16 = 108;
    const D: u16 = 32;
    const ENTER: u16 = 28;
    const ESCAPE: u16 = 1;

    let size = (320, 164);
    let (snapshot, events) = stored_events_with(&words("Note", 140));
    let policy = DisplayPolicy::tokyo().unwrap();
    let day = Date::new(2026, 12, 8).unwrap();
    let rows = list_day(&events, day, &policy, 16).unwrap();
    let assignment = ready(size.0, size.1);
    let content = pointer_content(assignment).unwrap_or(assignment);
    let screen = |confirm, scroll| {
        draw_at(
            (content.max_width, content.max_height),
            Locale::EnUs,
            &rows[0],
            confirm,
            scroll,
        )
    };
    let last = screen(false, 0).max_scroll;
    assert!(last > 3);
    let owner = run_product(size, MemoryOwner::new(snapshot), |next_frame| {
        let agenda = next_frame(&[]);
        let mut expect = |keys: &[u16], confirm, scroll| {
            let frame = next_frame(keys);
            let expected = screen(confirm, scroll).frame;
            assert!(
                product_content_matches(&frame, &expected),
                "{keys:?} {scroll}"
            );
        };
        // Up at the start presents nothing, so Down has the next frame.
        expect(&[ENTER], false, 0);
        expect(&[UP, DOWN], false, 1);
        for scroll in 2..=last {
            expect(&[DOWN], false, scroll);
        }
        // Presses past the end are not kept for the way back.
        expect(&[DOWN, DOWN, UP], false, last - 1);
        // The question ignores the arrows and returns to the same place.
        expect(&[D], true, 0);
        expect(&[DOWN, UP, UP, ESCAPE], false, last - 1);
        assert!(next_frame(&[ESCAPE]).rgba8 == agenda.rgba8);
        // Opening an event starts at its top.
        let reopened = next_frame(&[ENTER]);
        assert!(product_content_matches(&reopened, &screen(false, 0).frame));
        next_frame(&[ESCAPE]);
    });
    assert_eq!(owner.writes, 0, "scrolling must not write a snapshot");
}
