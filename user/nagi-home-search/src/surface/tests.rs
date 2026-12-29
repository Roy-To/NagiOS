use super::*;
use crate::actions::{ActionAvailability, CapabilityContext, CapabilityId, TypedAction};
use crate::localization::{Locale, LocalizationCatalog};
use crate::screen::{SearchKey, SearchKeyAction, SearchScreen};
use crate::search::{
    MatchReason, ProviderError, ProviderId, ProviderIssue, ProviderIssueKind, SearchCategory,
    SearchContext, SearchError, SearchIdentity, SearchRequestId, SearchResponse, SearchResult,
};
use nagi_model::{AppId, ObjectId};
use nagi_ui::interaction::KeyCode;
use nagi_ui::AccessibleRole;

pub(super) const LOCALES: [Locale; 2] = [Locale::EnUs, Locale::JaJp];
pub(super) const DOWN: SearchKey = SearchKey::Navigation(KeyCode::ArrowDown);

pub(super) fn text(locale: Locale, key: &str) -> String {
    LocalizationCatalog.resolve(key, locale)
}

pub(super) fn pixel(image: &SearchImage, x: i32, y: i32) -> Option<[u8; 4]> {
    let (width, height) = (i32::from(image.width), i32::from(image.height));
    if !(0..width).contains(&x) || !(0..height).contains(&y) {
        return None;
    }
    let offset = (y * width + x) as usize * 4;
    image.rgba8[offset..offset + 4].try_into().ok()
}

/// Whether every glyph pixel has the text color and everything around the
/// glyphs is one background. Overlap and clipping both fail this.
pub(super) fn readable_at(
    image: &SearchImage,
    value: &str,
    color: [u8; 4],
    x: i32,
    y: i32,
) -> bool {
    let mut background = None;
    let mut left = x;
    for character in value.chars() {
        let glyph = glyph(character);
        for (row, bits) in (0..).zip(glyph.rows) {
            for column in 0..glyph.advance {
                let set = column < glyph.width && glyph.is_set(bits, column);
                let Some(actual) = pixel(image, left + column, y + row) else {
                    return false;
                };
                if set != (actual == color) || (!set && *background.get_or_insert(actual) != actual)
                {
                    return false;
                }
            }
        }
        left += glyph.advance;
    }
    true
}

pub(super) fn find(image: &SearchImage, value: &str, role: ColorRole) -> Option<(i32, i32)> {
    let color = rgba(role);
    // Only try positions where the first pixel of the first glyph is drawn.
    let first = glyph(value.chars().next()?);
    let row = first.rows.iter().position(|&bits| bits != 0)?;
    let column = (0..first.width).find(|&column| first.is_set(first.rows[row], column))?;
    let width = usize::from(image.width);
    (0..)
        .zip(image.rgba8.chunks_exact(4))
        .filter(|(_, actual)| *actual == color)
        .map(|(index, _): (usize, _)| {
            (
                (index % width) as i32 - column,
                (index / width) as i32 - row as i32,
            )
        })
        .find(|&(x, y)| readable_at(image, value, color, x, y))
}

pub(super) fn result(id: u64, title: &str, availability: ActionAvailability) -> SearchResult {
    SearchResult {
        result_id: id,
        provider_id: ProviderId::new("notes").unwrap(),
        identity: SearchIdentity::Object(ObjectId(id)),
        category: SearchCategory::Notes,
        title: title.to_owned(),
        subtitle: None,
        score: 1,
        match_reason: MatchReason::TitlePrefix,
        action: Some(TypedAction::OpenObject {
            object_id: ObjectId(id),
            app_id: AppId(7),
        }),
        action_availability: Some(availability),
        preview: None,
        is_fixture: false,
    }
}

fn notes(count: u64) -> Vec<SearchResult> {
    (0..count)
        .map(|id| result(id, &format!("Plan {}", 10 + id), ActionAvailability::Ready))
        .collect()
}

pub(super) fn issue(provider: &str, kind: ProviderIssueKind) -> ProviderIssue {
    ProviderIssue {
        provider_id: ProviderId::new(provider).unwrap(),
        kind,
    }
}

pub(super) fn loading(locale: Locale, query: &str) -> SearchScreen {
    let mut screen = SearchScreen::new(locale);
    screen.set_surface(320, 200);
    screen.set_query(query);
    let id = SearchRequestId(1);
    screen
        .begin(id, SearchContext::default(), CapabilityContext::default())
        .unwrap();
    screen
}

pub(super) fn answered(
    locale: Locale,
    results: Vec<SearchResult>,
    provider_issues: Vec<ProviderIssue>,
) -> SearchScreen {
    let mut screen = loading(locale, "Plan");
    let response = SearchResponse {
        request_id: SearchRequestId(1),
        results,
        provider_issues,
    };
    assert!(screen.receive(SearchRequestId(1), Ok(response)));
    screen
}

#[test]
fn every_state_shows_its_message_and_its_keys() {
    for locale in LOCALES {
        let mut failed = loading(locale, "Plan");
        failed.receive(SearchRequestId(1), Err(SearchError::Cancelled));
        for (screen, status, keys) in [
            (
                SearchScreen::new(locale),
                "search.empty_prompt",
                &["search.key_close"][..],
            ),
            (
                loading(locale, "Plan"),
                "search.loading",
                &["search.key_close"],
            ),
            (
                failed,
                "search.error",
                &["search.key_search", "search.key_close"],
            ),
            (
                answered(locale, Vec::new(), Vec::new()),
                "search.no_results",
                &["search.key_close"],
            ),
        ] {
            let image = draw(&screen.frame(), 320, 200);
            let title = text(locale, "search.title");
            assert!(find(&image, &title, ColorRole::TextPrimary).is_some());
            for key in [status].iter().chain(keys) {
                let message = text(locale, key);
                assert!(
                    find(&image, &message, ColorRole::TextSecondary).is_some(),
                    "{message}"
                );
            }
            for key in ["search.key_search", "search.key_select", "search.key_open"] {
                let shown = find(&image, &text(locale, key), ColorRole::TextSecondary);
                assert_eq!(shown.is_some(), keys.contains(&key), "{status} {key}");
            }
        }
    }
}

#[test]
fn the_field_shows_the_placeholder_or_the_end_of_the_text_with_a_caret() {
    let caret_after = |image: &SearchImage, value: &str| {
        let (x, y) = find(image, value, ColorRole::TextPrimary).unwrap();
        let caret = x + width_of(value);
        assert!((y - 1..y + 9)
            .all(|row| pixel(image, caret, row) == Some(rgba(ColorRole::TextPrimary))));
    };
    for locale in LOCALES {
        let placeholder = text(locale, "search.search_placeholder");
        let empty = draw(&SearchScreen::new(locale).frame(), 320, 200);
        assert!(find(&empty, &placeholder, ColorRole::TextSecondary).is_some());

        let typed = draw(&loading(locale, "検索Plan").frame(), 320, 200);
        assert!(find(&typed, &placeholder, ColorRole::TextSecondary).is_none());
        caret_after(&typed, "検索Plan");

        let long = format!("{}END", "abcdefghij".repeat(20));
        caret_after(&draw(&loading(locale, &long).frame(), 320, 200), "ghijEND");
    }
}

#[test]
fn the_selected_row_is_framed_and_stays_in_view() {
    for locale in LOCALES {
        for height in [200, 120, 90] {
            let mut screen = answered(locale, notes(12), Vec::new());
            let image = draw(&screen.frame(), 320, height);
            assert!(find(&image, "Plan 10", ColorRole::TextPrimary).is_some());
            let framed =
                |image: &SearchImage, y| pixel(image, 8, y) == Some(rgba(ColorRole::Focus));
            for moves in 0..12 {
                screen.handle_key(DOWN);
                let image = draw(&screen.frame(), 320, height);
                let title = format!("Plan {}", 10 + moves);
                let (_, y) = find(&image, &title, ColorRole::TextPrimary)
                    .unwrap_or_else(|| panic!("{title} is off screen at {height}"));
                assert!((y - 3..y + 22).all(|row| framed(&image, row)), "{title}");
                // The row above and the row below are not framed.
                assert!(!framed(&image, y - 5) && !framed(&image, y + 23));
                let status = &screen.frame().status;
                assert!(find(&image, status, ColorRole::TextSecondary).is_some());
            }
        }
    }
}

#[test]
fn the_image_says_whether_the_selected_row_is_on_it() {
    for locale in LOCALES {
        let mut screen = answered(locale, notes(6), Vec::new());
        assert!(!draw(&screen.frame(), 320, 200).shows_selection);
        for _ in 0..4 {
            screen.handle_key(DOWN);
        }
        for width in [20, 26, 160, 320] {
            let mut lowest = None;
            for height in (1..=90).chain([200]) {
                let image = draw(&screen.frame(), width, height);
                if width > 26 {
                    let title = find(&image, "Plan 13", ColorRole::TextPrimary);
                    let context = format!("{locale:?} {width}x{height}");
                    assert_eq!(image.shows_selection, title.is_some(), "{context}");
                }
                if image.shows_selection {
                    lowest.get_or_insert(height);
                }
            }
            assert_eq!(lowest.is_some(), width > 26, "{locale:?} {width}");
        }
    }
}

/// A host passes Enter only while the image shows the selection.
#[test]
fn a_row_opens_only_while_part_of_its_title_can_be_read() {
    let enter = SearchKey::Navigation(KeyCode::Enter);
    for locale in LOCALES {
        for title in ["Weekly plan", "旅行の予定と持ち物", " x wide title"] {
            let mut opens = Vec::new();
            for width in 27..=120 {
                let row = result(1, title, ActionAvailability::Ready);
                let mut screen = answered(locale, vec![row], Vec::new());
                screen.handle_key(DOWN);
                let image = draw(&screen.frame(), width, 200);
                let readable = title.char_indices().skip(1).any(|(end, _)| {
                    let start = &title[..end];
                    let line = format!("{}...", start.trim_start());
                    !start.trim().is_empty()
                        && find(&image, &line, ColorRole::TextPrimary).is_some()
                }) || find(&image, title.trim_start(), ColorRole::TextPrimary)
                    .is_some();
                let opened = image.shows_selection
                    && matches!(screen.handle_key(enter), SearchKeyAction::Open(_));
                assert_eq!(opened, readable, "{locale:?} {title} {width}");
                if opened {
                    opens.push(width);
                }
            }
            // 26 pixels around the text, then the first letter and "...".
            let blank = title.len() - title.trim_start().len();
            let first = title.trim_start().chars().next().unwrap();
            let needed = width_of(&title[..blank]) + glyph(first).advance + width_of("...");
            assert_eq!(opens, (26 + needed as u16..=120).collect::<Vec<_>>());
            assert!(!opens.contains(&47), "{locale:?} {title}");
        }
    }
}

#[test]
fn a_row_that_cannot_be_opened_says_why() {
    let denied = ActionAvailability::PermissionRequired {
        capability: CapabilityId::new("notes.open").unwrap(),
    };
    for locale in LOCALES {
        let mut row = result(1, "Private", denied.clone());
        row.subtitle = Some("abcdefghij ".repeat(8));
        let mut screen = answered(locale, vec![row, notes(1).remove(0)], Vec::new());
        screen.handle_key(DOWN);
        let image = draw(&screen.frame(), 320, 200);
        let reason = text(locale, "availability.permission_required");
        let line = format!("{}  {reason}", text(locale, "search.category.notes"));
        assert!(find(&image, &line, ColorRole::TextSecondary).is_some());
        assert!(find(&image, "Private", ColorRole::TextPrimary).is_none());
        assert!(find(&image, "Plan 10", ColorRole::TextPrimary).is_some());
        // A ready row does not repeat that it is available.
        let ready = text(locale, "availability.available");
        assert!(find(&image, &ready, ColorRole::TextSecondary).is_none());
    }
}

#[test]
fn provider_problems_are_shown_with_and_without_results() {
    for locale in LOCALES {
        for count in [0, 5] {
            let issues = vec![
                issue("files", ProviderIssueKind::TimedOut),
                issue(
                    "activity",
                    ProviderIssueKind::Failed(ProviderError::PermissionDenied),
                ),
                issue("notes", ProviderIssueKind::StartFailed),
            ];
            let screen = answered(locale, notes(count), issues);
            let image = draw(&screen.frame(), 320, 200);
            assert_eq!(screen.frame().issues.len(), 3);
            for issue in &screen.frame().issues {
                let line = &issue.text;
                assert!(find(&image, line, ColorRole::Danger).is_some(), "{line}");
            }
            let first = find(&image, "Plan 10", ColorRole::TextPrimary);
            assert_eq!(first.is_some(), count > 0);

            // Where they do not all fit, a result keeps its place.
            let low = draw(&screen.frame(), 320, 88);
            if count > 0 {
                assert!(find(&low, "Plan 10", ColorRole::TextPrimary).is_some());
                assert!(find(&low, "...", ColorRole::Danger).is_some());
            }
        }
    }
}

#[test]
fn long_titles_are_marked_and_narrow_surfaces_wrap() {
    let title = "abcdefghij".repeat(10);
    for locale in LOCALES {
        let row = result(1, &title, ActionAvailability::Ready);
        let mut screen = answered(locale, vec![row], Vec::new());
        screen.handle_key(DOWN);
        let image = draw(&screen.frame(), 320, 200);
        let shown = format!("{}...", &title[..39]);
        assert!(find(&image, &shown, ColorRole::TextPrimary).is_some());

        let narrow = draw(&screen.frame(), 140, 200);
        for key in &screen.frame().keys {
            assert!(
                find(&narrow, key, ColorRole::TextSecondary).is_some(),
                "{key}"
            );
        }
    }
}

#[test]
fn compact_home_and_search_draw_headings_only_when_the_full_title_fits() {
    for locale in LOCALES {
        let home = crate::HomeScreen::new(locale).frame();
        let search = SearchScreen::new(locale).frame();
        let home_width = (2 * MARGIN + width_of(&home.title)) as u16;
        let search_width = (2 * MARGIN + width_of(&search.title)) as u16;
        for (title, full, compact) in [
            (
                &home.title,
                draw_home(&home, home_width, 200),
                draw_home(&home, home_width - MARGIN as u16, 200),
            ),
            (
                &search.title,
                draw(&search, search_width, 200),
                draw(&search, search_width - MARGIN as u16, 200),
            ),
        ] {
            assert!(readable_at(
                &full,
                title,
                rgba(ColorRole::TextPrimary),
                MARGIN,
                7,
            ));
            let right = i32::from(compact.width);
            for y in 7..7 + GLYPH_HEIGHT {
                for x in right - MARGIN..right {
                    assert_eq!(
                        pixel(&compact, x, y),
                        Some(rgba(ColorRole::Canvas)),
                        "{locale:?} {title:?} title ink outside its column at {x},{y}"
                    );
                }
            }
        }
    }
}

#[test]
fn small_surfaces_never_draw_half_a_line() {
    for locale in LOCALES {
        let mut screen = answered(
            locale,
            notes(3),
            vec![issue("files", ProviderIssueKind::TimedOut)],
        );
        screen.handle_key(DOWN);
        let frame = screen.frame();
        for height in 18..=130 {
            let image = draw(&frame, 320, height);
            let context = format!("{locale:?} {height}");
            assert!(
                find(&image, "Plan", ColorRole::TextPrimary).is_some(),
                "{context}"
            );
            let status = find(&image, &frame.status, ColorRole::TextSecondary);
            assert_eq!(status.is_some(), height >= 31, "status: {context}");
            // No text touches the last row unless it ends there completely.
            let keys = find(&image, &frame.keys[0], ColorRole::TextSecondary);
            assert_eq!(keys.is_some(), height >= 75, "keys: {context}");
            let row = find(&image, "Plan 10", ColorRole::TextPrimary);
            assert_eq!(row.is_some(), height >= 59, "row: {context}");
        }
        for width in [1, 8, 16, 17, 30, 60] {
            for height in [1, 17, 40, 200] {
                let image = draw(&frame, width, height);
                let length = usize::from(width) * usize::from(height) * 4;
                assert_eq!(image.rgba8.len(), length);
            }
        }
    }
}

#[test]
fn every_message_this_screen_can_show_has_glyphs() {
    for locale in LOCALES {
        for (key, message) in LocalizationCatalog.all_strings(locale) {
            // These belong to the browser preview and are not drawn here.
            let preview_only = [
                "search.eyebrow",
                "search.category_list_label",
                "search.open_preview",
                "search.preview_action_notice",
                "search.source_fixture",
                "search.keyboard_help",
            ];
            let drawn = key.starts_with("search.") || key.starts_with("availability.");
            if !drawn || key.starts_with("search.match_") || preview_only.contains(&key) {
                continue;
            }
            let missing: String = message
                .chars()
                .filter(|&character| glyph(character) == MISSING_GLYPH)
                .collect();
            assert!(missing.is_empty(), "{key}: {missing:?} in {message:?}");
        }
    }
}

#[test]
fn field_metadata_matches_the_drawn_field() {
    let node = field_node(&SearchScreen::new(Locale::EnUs).frame());
    assert_eq!(node.role, AccessibleRole::SearchBox);
    assert!(node.focusable && node.state.focused);
    for locale in LOCALES {
        let image = draw(&SearchScreen::new(locale).frame(), 320, 200);
        let name = text(locale, node.name.as_str());
        let (_, y) = find(&image, &name, ColorRole::TextSecondary).unwrap();
        assert_eq!(pixel(&image, 8, y), Some(rgba(ColorRole::Focus)));
        let description = text(locale, node.description.unwrap().as_str());
        assert!(find(&image, &description, ColorRole::TextSecondary).is_some());
    }
}

#[test]
fn truncation_keeps_the_text_inside_the_assigned_width() {
    for value in ["Read this app", "カレンダー"] {
        for width in -2..=width_of(value) {
            let shown = shortened(value, width);
            assert!(
                width_of(&shown) <= width.max(0),
                "{value:?} {width}: {shown:?}"
            );
        }
        assert_eq!(shortened(value, width_of(value)), value);
    }
}

#[test]
fn search_status_keeps_only_complete_glyph_cells() {
    for status in ["A", "検"] {
        let mut frame = SearchScreen::new(Locale::EnUs).frame();
        frame.title = "Search".into();
        frame.status = status.into();
        frame.keys.clear();
        let glyph_width = width_of(status);

        let clipped = draw(&frame, (2 * MARGIN + glyph_width - 1) as u16, 80);
        let status_start = ((FIELD_HEIGHT + 4) * i32::from(clipped.width) * 4) as usize;
        let status_end = status_start + GLYPH_HEIGHT as usize * usize::from(clipped.width) * 4;
        assert!(
            clipped.rgba8[status_start..status_end]
                .chunks_exact(4)
                .all(|pixel| pixel == rgba(ColorRole::Canvas)),
            "status drew without room for its glyph cell: {status}"
        );

        let exact = draw(&frame, (2 * MARGIN + glyph_width) as u16, 80);
        assert!(
            find(&exact, status, ColorRole::TextSecondary).is_some(),
            "{status}"
        );
    }
}

#[test]
fn a_narrow_search_footer_keeps_only_whole_key_hints() {
    let keys = [
        "Esc".to_owned(),
        "Enter to inspect a result".to_owned(),
        "Tab".to_owned(),
    ];
    let width = 44;
    let lines = wrap_keys(&keys, width);
    assert_eq!(lines, ["Esc", "Tab"]);
    assert!(lines.iter().all(|line| width_of(line) <= width));
}

#[test]
fn a_truncated_provider_notice_never_paints_beyond_its_text_column() {
    let mut canvas = Canvas::new(28, 24);
    let lines = vec!["カレンダー".to_owned(), "読み込み中".to_owned()];
    let width = 4;
    let end = draw_lines(&mut canvas, &lines, 0, LINE_PITCH, width, ColorRole::Danger);
    assert_eq!(end, LINE_PITCH);
    let danger = rgba(ColorRole::Danger);
    assert!(canvas
        .rgba8
        .chunks_exact(4)
        .enumerate()
        .all(|(index, pixel)| {
            pixel != danger || (MARGIN..MARGIN + width).contains(&(index as i32 % canvas.width))
        }));
}
