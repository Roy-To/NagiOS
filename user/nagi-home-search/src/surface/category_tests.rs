use super::tests::{answered, find, issue, loading, pixel, result, text, DOWN, LOCALES};
use super::*;
use crate::actions::ActionAvailability;
use crate::localization::Locale;
use crate::screen::{SearchKey, SearchKeyAction, SearchScreen};
use crate::search::{ProviderIssueKind, SearchCategory, SearchResult};
use nagi_ui::interaction::KeyCode;
use nagi_ui::AccessibleRole;

#[allow(dead_code)]
mod focus_outline {
    include!("../../../../tests/fixtures/focus_outline.rs");
}

const TAB: SearchKey = SearchKey::Navigation(KeyCode::Tab);
const RIGHT: SearchKey = SearchKey::Navigation(KeyCode::ArrowRight);
const END: SearchKey = SearchKey::Navigation(KeyCode::End);

const ALL: [SearchCategory; 7] = [
    SearchCategory::Apps,
    SearchCategory::Files,
    SearchCategory::Notes,
    SearchCategory::Activity,
    SearchCategory::Actions,
    SearchCategory::Workspaces,
    SearchCategory::Settings,
];

fn of(categories: &[SearchCategory]) -> Vec<SearchResult> {
    (0..)
        .zip(categories)
        .map(|(id, &category)| {
            let mut row = result(id, &format!("Plan {}", 10 + id), ActionAvailability::Ready);
            row.category = category;
            row
        })
        .collect()
}

fn mixed(locale: Locale) -> SearchScreen {
    use SearchCategory::{Files, Notes};
    answered(locale, of(&[Notes, Files, Notes]), Vec::new())
}

fn selected_label(screen: &SearchScreen) -> String {
    let frame = screen.frame();
    let tab = frame.categories.iter().find(|tab| tab.selected).unwrap();
    tab.label.clone()
}

#[test]
fn the_strip_names_and_counts_the_categories_of_the_results() {
    for locale in LOCALES {
        let screen = mixed(locale);
        let image = draw(&screen.frame(), 320, 200);
        for (key, count, role) in [
            ("search.category.everything", 3, ColorRole::TextPrimary),
            ("search.category.files", 1, ColorRole::TextSecondary),
            ("search.category.notes", 2, ColorRole::TextSecondary),
        ] {
            let label = format!("{} {count}", text(locale, key));
            assert!(find(&image, &label, role).is_some(), "{label}");
        }
        let apps = text(locale, "search.category.apps");
        assert!(find(&image, &apps, ColorRole::TextSecondary).is_none());
    }
}

#[test]
fn keys_move_the_focus_to_the_strip_and_filter_the_rows() {
    for locale in LOCALES {
        let mut screen = mixed(locale);
        let image = draw(&screen.frame(), 320, 200);
        let field = (MARGIN, 20, 320 - 2 * MARGIN, FIELD_HEIGHT);
        let assert_focus = |image: &SearchImage, bounds| {
            let actual = image
                .rgba8
                .chunks_exact(4)
                .map(|pixel| pixel == rgba(ColorRole::Focus));
            let expected = focus_outline::mask(320, 200, bounds);
            assert!(actual.eq(expected), "{locale:?}, focus bounds {bounds:?}");
        };
        assert_focus(&image, field);

        screen.handle_key(TAB);
        screen.handle_key(RIGHT);
        let frame = screen.frame();
        let image = draw(&frame, 320, 200);
        let files = format!("{} 1", text(locale, "search.category.files"));
        let (x, y) = find(&image, &files, ColorRole::TextPrimary).unwrap();
        // The selected category is framed; the row of another one is gone.
        assert_focus(
            &image,
            (
                x - TAB_PADDING,
                y - 3,
                width_of(&files) + 2 * TAB_PADDING,
                STRIP_HEIGHT - 2,
            ),
        );
        assert!(find(&image, "Plan 11", ColorRole::TextPrimary).is_some());
        assert!(find(&image, "Plan 10", ColorRole::TextPrimary).is_none());
        let status = format!(
            "{}: 1 {}",
            text(locale, "search.category.files"),
            text(locale, "search.result_count")
        );
        assert_eq!(frame.status, status);
        assert!(find(&image, &status, ColorRole::TextSecondary).is_some());

        // Typing goes back to the field.
        screen.handle_key(SearchKey::Text('s'));
        assert_focus(&draw(&screen.frame(), 320, 200), field);
    }
}

#[test]
fn a_strip_wider_than_the_surface_keeps_the_selected_category_in_view() {
    for locale in LOCALES {
        for width in [130, 160, 320] {
            let mut screen = answered(locale, of(&ALL), Vec::new());
            screen.handle_key(TAB);
            for index in 0..=ALL.len() {
                let label = selected_label(&screen);
                let image = draw(&screen.frame(), width, 240);
                let context = format!("{locale:?} {width} {label}");
                let (x, y) = find(&image, &label, ColorRole::TextPrimary)
                    .unwrap_or_else(|| panic!("{context}"));
                assert_eq!(
                    pixel(&image, x - 4, y),
                    Some(rgba(ColorRole::Focus)),
                    "{context}"
                );
                // Marks say on which side more categories are hidden.
                let last = screen.frame().categories.last().unwrap().label.clone();
                let mark = |mark| {
                    find(&image, mark, ColorRole::TextSecondary).is_some_and(|(_, row)| row == y)
                };
                if index == 0 {
                    assert!(!mark("<"), "{context}");
                    let whole = find(&image, &last, ColorRole::TextSecondary).is_some();
                    assert_eq!(mark(">"), !whole, "{context}");
                }
                if index == ALL.len() {
                    assert!(!mark(">"), "{context}");
                }
                screen.handle_key(RIGHT);
            }
        }
    }
}

#[test]
fn a_narrow_surface_shortens_the_name_or_leaves_the_strip_out() {
    for locale in LOCALES {
        let mut screen = answered(locale, of(&ALL), Vec::new());
        screen.handle_key(TAB);
        let frame = screen.frame();
        let start: String = frame.categories[0].label.chars().take(1).collect();
        for width in 1..=130 {
            for height in [1, 40, 90, 200] {
                draw(&frame, width, height);
            }
            let (image, targets) = draw_with_targets(&frame, width, 200, None);
            let strip = find(&image, &start, ColorRole::TextPrimary).is_some();
            assert_eq!(strip, width >= 76, "{locale:?} {width}");
            assert_eq!(targets.categories.is_empty(), !strip, "{locale:?} {width}");
            assert_eq!(targets.field.is_some(), width > 16, "{locale:?} {width}");
            // Exactly one of the field and the strip has the focus frame.
            let field = pixel(&image, 8, 25) == Some(rgba(ColorRole::Focus))
                || pixel(&image, 8, 5) == Some(rgba(ColorRole::Focus));
            assert_eq!(field, !strip && width > 16, "{locale:?} {width}");
        }
    }
}

#[test]
fn a_low_surface_gives_up_the_strip_before_a_result() {
    for locale in LOCALES {
        let mut screen = mixed(locale);
        screen.handle_key(TAB);
        screen.handle_key(END);
        screen.handle_key(DOWN);
        let frame = screen.frame();
        let label = selected_label(&screen);
        let mut strip_from = None;
        for height in 18..=200 {
            let image = draw(&frame, 320, height);
            let context = format!("{locale:?} {height}");
            let row = find(&image, "Plan 10", ColorRole::TextPrimary).is_some();
            let strip = find(&image, &label, ColorRole::TextPrimary).is_some();
            assert_eq!(row, height >= 59, "row: {context}");
            assert!(row || !strip, "strip without a row: {context}");
            if strip {
                strip_from.get_or_insert(height);
            } else {
                assert_eq!(strip_from, None, "strip disappears: {context}");
                // The field keeps a frame, and the status names the filter.
                assert_eq!(
                    pixel(&image, 8, 5),
                    Some(rgba(ColorRole::Focus)),
                    "{context}"
                );
            }
            if height >= 31 {
                assert!(
                    find(&image, &frame.status, ColorRole::TextSecondary).is_some(),
                    "{context}"
                );
            }
        }
        assert!(strip_from.is_some_and(|height| height <= 80));
    }
}

#[test]
fn problems_and_the_strip_leave_room_for_a_result() {
    for locale in LOCALES {
        let issues = ["apps", "activity", "settings"]
            .map(|name| issue(name, ProviderIssueKind::TimedOut))
            .to_vec();
        let screen = answered(locale, of(&ALL), issues);
        for height in 59..=200 {
            let image = draw(&screen.frame(), 320, height);
            assert!(
                find(&image, "Plan 10", ColorRole::TextPrimary).is_some(),
                "{locale:?} {height}"
            );
        }
    }
}

#[test]
fn roles_names_and_focus_match_the_drawn_strip() {
    for locale in LOCALES {
        assert_eq!(category_list_node(&loading(locale, "Plan").frame()), None);
        let mut screen = mixed(locale);
        let list = category_list_node(&screen.frame()).unwrap();
        assert_eq!(list.role, AccessibleRole::TabList);
        assert_eq!(list.keyboard, KeyboardOperation::RovingFocus);
        assert!(field_node(&screen.frame()).state.focused);

        screen.handle_key(TAB);
        screen.handle_key(RIGHT);
        let frame = screen.frame();
        assert!(!field_node(&frame).state.focused);
        let nodes = category_nodes(&frame);
        assert_eq!(nodes.len(), frame.categories.len());
        for (node, tab) in nodes.iter().zip(&frame.categories) {
            assert_eq!(node.role, AccessibleRole::Tab);
            assert!(tab.label.starts_with(&text(locale, node.name.as_str())));
            assert_eq!(node.state.selected, tab.selected);
            assert_eq!(node.state.focused, tab.selected);
            assert_eq!(node.focusable, tab.selected);
        }
    }
}

/// Checks that the keys, the hint, the nodes and the image agree on whether the
/// strip is there, and returns that.
fn strip_is_consistent(screen: &SearchScreen, width: u16, height: u16, context: &str) -> bool {
    let locale_keys = |key| LOCALES.map(|locale| text(locale, key));
    let frame = screen.frame();
    let shown = !frame.categories.is_empty();
    let names = |key| locale_keys(key).iter().any(|key| frame.keys.contains(key));
    assert_eq!(category_list_node(&frame).is_some(), shown, "{context}");
    assert_eq!(
        names("search.key_categories") || names("search.key_category"),
        shown,
        "{context}"
    );
    assert!(shown || !frame.categories_focused, "{context}");
    // Exactly one node has the focus, and the image frames the same one.
    let nodes = category_nodes(&frame);
    let tabs = nodes.iter().filter(|node| node.state.focused).count();
    let field = field_node(&frame).state.focused;
    assert_eq!(tabs + usize::from(field), 1, "{context}");
    let image = draw(&frame, width, height);
    let framed = [5, 25].map(|y| pixel(&image, 8, y) == Some(rgba(ColorRole::Focus)));
    assert_eq!(framed.contains(&true), field, "{context}");
    shown
}

#[test]
fn categories_that_do_not_fit_the_surface_take_neither_focus_nor_keys() {
    let row_ids = |screen: &SearchScreen| -> Vec<u64> {
        let rows = screen.frame().rows;
        rows.iter().map(|row| row.result_id).collect()
    };
    for locale in LOCALES {
        for (width, height, fits) in [
            (320, 76, true),
            (320, 75, false),
            (76, 200, true),
            (75, 200, false),
            (1, 1, false),
        ] {
            let context = format!("{locale:?} {width}x{height}");
            let mut screen = mixed(locale);
            screen.set_surface(width, height);
            let check =
                |screen: &SearchScreen| strip_is_consistent(screen, width, height, &context);
            // Nothing is framed on a surface of one pixel.
            if width == 1 {
                assert!(screen.frame().categories.is_empty());
                assert_eq!(screen.handle_key(TAB), SearchKeyAction::Ignored);
                continue;
            }
            assert_eq!(check(&screen), fits, "{context}");
            let moved = if fits {
                SearchKeyAction::Redraw
            } else {
                SearchKeyAction::Ignored
            };
            assert_eq!(screen.handle_key(TAB), moved, "{context}");
            assert_eq!(check(&screen), fits, "{context}");
            assert_eq!(screen.handle_key(RIGHT), moved, "{context}");
            assert_eq!(check(&screen), fits, "{context}");
            assert_eq!(row_ids(&screen), if fits { vec![1] } else { vec![0, 1, 2] });
            // Enter opens the row that is shown and selected.
            screen.handle_key(DOWN);
            let SearchKeyAction::Open(action) =
                screen.handle_key(SearchKey::Navigation(KeyCode::Enter))
            else {
                panic!("{context}");
            };
            let id = nagi_model::ObjectId(if fits { 1 } else { 0 });
            let app_id = nagi_model::AppId(7);
            let expected = crate::actions::TypedAction::OpenObject {
                object_id: id,
                app_id,
            };
            assert_eq!(action, expected, "{context}");
        }
    }
}

#[test]
fn a_surface_that_shrinks_gives_the_focus_back_and_keeps_the_filter_named() {
    for locale in LOCALES {
        let mut screen = mixed(locale);
        screen.handle_key(TAB);
        screen.handle_key(RIGHT);
        assert!(screen.frame().categories_focused);
        let status = screen.frame().status;
        for (width, height) in [(320, 75), (75, 200)] {
            screen.set_surface(width, height);
            assert!(!strip_is_consistent(&screen, width, height, "shrunk"));
            assert_eq!(screen.handle_key(RIGHT), SearchKeyAction::Ignored);
            assert_eq!(screen.frame().status, status);
            // The strip comes back with the room, still on the same category.
            screen.set_surface(320, 200);
            assert!(strip_is_consistent(&screen, 320, 200, "grown"));
            assert!(field_node(&screen.frame()).state.focused);
            assert!(screen.frame().categories[1].selected);
            screen.handle_key(TAB);
        }
    }
}

#[test]
fn choosing_a_category_never_takes_the_strip_away() {
    for locale in LOCALES {
        for width in 76..=200 {
            for height in 60..=130 {
                let mut screen = answered(locale, of(&ALL), Vec::new());
                screen.set_surface(width, height);
                if screen.frame().categories.is_empty() {
                    continue;
                }
                for category in ALL {
                    screen.set_category(Some(category));
                    let shown = !screen.frame().categories.is_empty();
                    assert!(shown, "{locale:?} {width}x{height} {category:?}");
                }
            }
        }
    }
}

#[test]
fn a_row_without_a_readable_title_also_hides_its_detail() {
    for detail in ["Apps", "アプリ"] {
        let row = ListRow {
            title: "カレンダー",
            detail: detail.into(),
            enabled: true,
            selected: true,
        };
        let width = 10 + width_of("...");
        let mut narrow = Canvas::new((width + 2 * MARGIN) as u16, ROW_HEIGHT as u16);
        let unchanged = narrow.rgba8.clone();
        assert!(!draw_row(&mut narrow, &row, 0, width));
        assert!(narrow.rgba8 == unchanged, "orphaned detail: {detail}");

        let width = 10 + width_of(row.title).max(width_of(detail));
        let mut wide = Canvas::new((width + 2 * MARGIN) as u16, ROW_HEIGHT as u16);
        assert!(draw_row(&mut wide, &row, 0, width));
        assert!(wide.rgba8.iter().any(|pixel| *pixel != 0), "{detail}");
    }
}

#[test]
fn a_search_result_without_a_readable_title_does_not_draw_a_focus_outline() {
    let screen = answered(
        Locale::JaJp,
        vec![result(0, "カレンダー", ActionAvailability::Ready)],
        Vec::new(),
    );
    let mut frame = screen.frame();
    let (width, height) = (50, 200);
    let (unselected, unselected_targets) = draw_with_targets(&frame, width, height, None);
    assert!(unselected_targets.rows.is_empty());
    frame.rows[0].selected = true;
    let (selected, selected_targets) = draw_with_targets(&frame, width, height, None);
    assert!(selected_targets.rows.is_empty());
    assert!(!selected.shows_selection);
    assert!(
        selected.rgba8 == unselected.rgba8,
        "an unreadable row drew a false focus outline"
    );
}
