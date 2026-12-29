//! What an assistive service reads on the Search screen.

use super::tests::{answered, find, issue, loading, result, text, DOWN, LOCALES};
use super::*;
use crate::actions::{ActionAvailability, CapabilityId};
use crate::localization::Locale;
use crate::screen::{SearchKey, SearchKeyAction, SearchScreen};
use crate::search::{ProviderError, ProviderIssueKind, SearchError, SearchRequestId, SearchResult};
use nagi_ui::interaction::KeyCode;
use nagi_ui::AccessibleRole;

const ENTER: SearchKey = SearchKey::Navigation(KeyCode::Enter);

fn denied() -> ActionAvailability {
    ActionAvailability::PermissionRequired {
        capability: CapabilityId::new("notes.open").unwrap(),
    }
}

/// Two notes, the second not openable, and one file.
fn mixed() -> Vec<SearchResult> {
    let mut file = result(3, "Plan file", ActionAvailability::Ready);
    file.category = SearchCategory::Files;
    file.subtitle = Some("/Plans".to_owned());
    vec![
        result(1, "Plan one", ActionAvailability::Ready),
        result(2, "Plan two", denied()),
        file,
    ]
}

fn with_role(items: &[ScreenItem], role: AccessibleRole) -> Vec<&ScreenItem> {
    items.iter().filter(|item| item.node.role == role).collect()
}

fn read(item: &ScreenItem) -> &str {
    item.text.as_deref().unwrap_or_default()
}

/// Every name is a real message, and exactly one item has the focus.
fn check(screen: &SearchScreen, locale: Locale) -> Vec<ScreenItem> {
    let items = search_items(&screen.frame());
    for item in &items {
        let key = item.node.name.as_str();
        assert_ne!(text(locale, key), key, "raw key");
    }
    let focused = items.iter().filter(|item| item.node.state.focused);
    assert_eq!(focused.count(), 1);
    items
}

#[test]
fn every_state_is_read_with_its_own_role_and_message() {
    for locale in LOCALES {
        let mut failed = loading(locale, "Plan");
        failed.receive(SearchRequestId(1), Err(SearchError::Cancelled));
        for (screen, role, key) in [
            (
                SearchScreen::new(locale),
                AccessibleRole::Status,
                "search.empty_prompt",
            ),
            (
                loading(locale, "Plan"),
                AccessibleRole::ProgressIndicator,
                "search.loading",
            ),
            (failed, AccessibleRole::Alert, "search.error"),
            (
                answered(locale, Vec::new(), Vec::new()),
                AccessibleRole::Status,
                "search.no_results",
            ),
        ] {
            let mut screen = screen;
            let items = check(&screen, locale);
            let close = items
                .last()
                .filter(|item| item.node.name.as_str() == "search.key_close")
                .expect("Search close shortcut follows the status and results");
            assert_eq!(close.node.role, AccessibleRole::Command);
            assert!(!close.node.focusable);
            assert!(!close.node.state.disabled);
            let label = text(locale, close.node.name.as_str());
            let image = draw(&screen.frame(), 320, 200);
            assert!(find(&image, &label, ColorRole::TextSecondary).is_some());
            assert_eq!(
                screen.handle_key(SearchKey::Navigation(KeyCode::Escape)),
                SearchKeyAction::Close
            );
            assert_eq!(items.len(), 3, "{key}");
            assert_eq!(items[0].node, field_node(&screen.frame()));
            assert_eq!(read(&items[0]), screen.query());
            assert_eq!(items[1].node.role, role);
            assert_eq!(items[1].node.name.as_str(), key);
            assert_eq!(read(&items[1]), text(locale, key));
            assert_eq!(items[1].node.state.busy, key == "search.loading");
        }
    }
}

#[test]
fn results_are_read_with_their_category_and_the_reason_they_cannot_open() {
    for locale in LOCALES {
        let mut screen = answered(locale, mixed(), Vec::new());
        screen.handle_key(DOWN);
        screen.handle_key(DOWN);
        let items = check(&screen, locale);
        assert!(
            items[0].node.state.focused,
            "typing still goes to the field"
        );
        let status = &with_role(&items, AccessibleRole::Status)[0];
        assert_eq!(status.node.name.as_str(), "search.result_count");
        assert_eq!(read(status), screen.frame().status);
        assert_eq!(with_role(&items, AccessibleRole::List).len(), 1);

        let rows = with_role(&items, AccessibleRole::ListItem);
        let notes = text(locale, "search.category.notes");
        let files = text(locale, "search.category.files");
        let reason = text(locale, "availability.permission_required");
        let expected = [
            (format!("Plan one: {notes}"), false, false),
            (format!("Plan two: {notes}  {reason}"), true, true),
            (format!("Plan file: {files}  /Plans"), false, false),
        ];
        assert_eq!(rows.len(), expected.len());
        for (row, (words, disabled, selected)) in rows.iter().zip(&expected) {
            assert_eq!(read(row), words);
            assert_eq!(row.node.state.disabled, *disabled, "{words}");
            assert_eq!(row.node.state.selected, *selected, "{words}");
        }
        assert_eq!(rows[2].node.name.as_str(), "search.category.files");
    }
}

#[test]
fn a_chosen_category_leaves_only_its_results() {
    for locale in LOCALES {
        let mut screen = answered(locale, mixed(), Vec::new());
        screen.handle_key(SearchKey::Navigation(KeyCode::Tab));
        screen.set_category(Some(SearchCategory::Files));
        let items = check(&screen, locale);
        assert!(!items[0].node.state.focused);
        assert_eq!(with_role(&items, AccessibleRole::TabList).len(), 1);
        let tabs = with_role(&items, AccessibleRole::Tab);
        let frame = screen.frame();
        assert_eq!(tabs.len(), frame.categories.len());
        for (tab, drawn) in tabs.iter().zip(&frame.categories) {
            assert_eq!(read(tab), drawn.label);
            assert_eq!(tab.node.state.focused, drawn.selected);
        }
        let rows = with_role(&items, AccessibleRole::ListItem);
        assert_eq!(rows.len(), 1);
        assert!(read(rows[0]).starts_with("Plan file"));
        let files = text(locale, "search.category.files");
        assert!(read(
            items
                .iter()
                .find(|i| i.node.role == AccessibleRole::Status)
                .unwrap()
        )
        .starts_with(&files));
    }
}

#[test]
fn an_enter_that_opens_nothing_is_an_alert_until_the_selection_moves() {
    for locale in LOCALES {
        let mut screen = answered(locale, mixed(), Vec::new());
        screen.handle_key(DOWN);
        screen.handle_key(DOWN);
        assert!(!matches!(
            screen.handle_key(ENTER),
            SearchKeyAction::Open(_)
        ));
        let items = check(&screen, locale);
        let alerts = with_role(&items, AccessibleRole::Alert);
        let key = "availability.permission_required";
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].node.name.as_str(), key);
        assert_eq!(read(alerts[0]), text(locale, key));
        assert_eq!(with_role(&items, AccessibleRole::ListItem).len(), 3);

        screen.handle_key(DOWN);
        let items = check(&screen, locale);
        assert!(with_role(&items, AccessibleRole::Alert).is_empty());
    }
}

#[test]
fn provider_problems_are_alerts_and_items_follow_the_drawn_order() {
    for locale in LOCALES {
        let problems = vec![
            issue("files", ProviderIssueKind::TimedOut),
            issue("apps", ProviderIssueKind::PermissionDenied),
            issue("notes", ProviderIssueKind::Failed(ProviderError::Failed)),
        ];
        let screen = answered(locale, mixed(), problems);
        let frame = screen.frame();
        let items = check(&screen, locale);
        let alerts = with_role(&items, AccessibleRole::Alert);
        let keys: Vec<_> = alerts.iter().map(|item| item.node.name.as_str()).collect();
        assert_eq!(
            keys,
            [
                "search.provider_timeout",
                "search.provider_denied",
                "search.provider_failed"
            ]
        );
        for (alert, drawn) in alerts.iter().zip(&frame.issues) {
            assert_eq!(read(alert), drawn.text);
        }

        let image = draw(&frame, 320, 300);
        let mut last = 0;
        let mut seen = 0;
        for item in &items[1..] {
            let (words, color) = match item.node.role {
                AccessibleRole::Status => (read(item), ColorRole::TextSecondary),
                AccessibleRole::Alert => (read(item), ColorRole::Danger),
                AccessibleRole::ListItem => {
                    let title = read(item).split(": ").next().unwrap();
                    let color = if item.node.state.disabled {
                        ColorRole::TextSecondary
                    } else {
                        ColorRole::TextPrimary
                    };
                    (title, color)
                }
                _ => continue,
            };
            let (_, y) = find(&image, words, color).unwrap_or_else(|| panic!("{words}"));
            assert!(y > last, "{words}");
            (last, seen) = (y, seen + 1);
        }
        assert_eq!(seen, 7);
    }
}
