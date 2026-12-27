//! What the Search screen shows and does while a provider's results are missing.

use super::tests::{answered, find, issue, loading, result, text, DOWN, LOCALES};
use super::*;
use crate::actions::ActionAvailability;
use crate::actions::CapabilityContext;
use crate::screen::{SearchKey, SearchKeyAction, SearchPhase, SearchScreen};
use crate::search::{
    ProviderError, ProviderIssueKind, SearchContext, SearchRequestId, SearchResponse, SearchResult,
};
use nagi_ui::interaction::KeyCode;

const ENTER: SearchKey = SearchKey::Navigation(KeyCode::Enter);

fn plans(count: u64) -> Vec<SearchResult> {
    let plan = |id| result(id, &format!("Plan {}", 10 + id), ActionAvailability::Ready);
    (0..count).map(plan).collect()
}

/// Problems another search may not have.
fn passing() -> [ProviderIssueKind; 4] {
    [
        ProviderIssueKind::TimedOut,
        ProviderIssueKind::StartFailed,
        ProviderIssueKind::Failed(ProviderError::Unavailable),
        ProviderIssueKind::Failed(ProviderError::InvalidData),
    ]
}

/// Problems the same search would have again.
fn lasting() -> [ProviderIssueKind; 3] {
    [
        ProviderIssueKind::PermissionDenied,
        ProviderIssueKind::Failed(ProviderError::PermissionDenied),
        ProviderIssueKind::DuplicateProvider,
    ]
}

fn offers_search(screen: &SearchScreen) -> bool {
    let locale_keys = LOCALES.map(|locale| text(locale, "search.key_search"));
    let keys = screen.frame().keys;
    keys.iter().any(|key| locale_keys.contains(key))
}

#[test]
fn enter_searches_again_for_results_that_are_missing() {
    for locale in LOCALES {
        for count in [0, 2] {
            for kind in passing() {
                let mut screen = answered(locale, plans(count), vec![issue("files", kind)]);
                assert!(offers_search(&screen));
                assert_eq!(screen.handle_key(ENTER), SearchKeyAction::Search);
                assert_eq!(screen.query(), "Plan");

                let id = SearchRequestId(2);
                let query =
                    screen.begin(id, SearchContext::default(), CapabilityContext::default());
                assert!(query.is_some());
                // Holding the key does not start another request.
                assert!(!offers_search(&screen));
                assert_eq!(screen.handle_key(ENTER), SearchKeyAction::Ignored);

                let response = SearchResponse {
                    request_id: id,
                    results: plans(3),
                    provider_issues: Vec::new(),
                };
                assert!(screen.receive(id, Ok(response)));
                assert_eq!(screen.frame().rows.len(), 3);
                assert!(!offers_search(&screen));
                assert_eq!(screen.handle_key(ENTER), SearchKeyAction::Ignored);
            }
        }
    }
}

#[test]
fn enter_on_a_selected_result_opens_it_while_others_are_missing() {
    for locale in LOCALES {
        let problems = vec![issue("files", ProviderIssueKind::TimedOut)];
        let mut screen = answered(locale, plans(2), problems);
        screen.handle_key(DOWN);
        assert!(!offers_search(&screen));
        assert!(matches!(screen.handle_key(ENTER), SearchKeyAction::Open(_)));
    }
}

#[test]
fn a_problem_that_would_stay_is_not_searched_again() {
    for locale in LOCALES {
        for kind in lasting() {
            let mut screen = answered(locale, plans(1), vec![issue("files", kind)]);
            assert!(!offers_search(&screen));
            assert_eq!(screen.handle_key(ENTER), SearchKeyAction::Ignored);
            assert!(!screen
                .frame()
                .status
                .contains(&text(locale, "search.incomplete")));
        }
    }
}

#[test]
fn the_status_says_that_results_are_missing_where_the_problem_has_no_room() {
    for locale in LOCALES {
        let mark = text(locale, "search.incomplete");
        for count in [0, 5] {
            let whole = answered(locale, plans(count), Vec::new());
            assert!(!whole.frame().status.contains(&mark));

            let problems = vec![issue("files", ProviderIssueKind::TimedOut)];
            let screen = answered(locale, plans(count), problems);
            let frame = screen.frame();
            assert_eq!(frame.phase, SearchPhase::Ready);
            assert_eq!(frame.status, format!("{} {mark}", whole.frame().status));
            let mut hidden = 0;
            for height in 33..=200 {
                let image = draw(&frame, 320, height);
                let status = find(&image, &frame.status, ColorRole::TextSecondary);
                assert!(status.is_some(), "{locale:?} {count} {height}");
                let shown = find(&image, &frame.issues[0].text, ColorRole::Danger);
                hidden += usize::from(shown.is_none());
            }
            assert!(hidden > 0, "no height was too low for the problem");
        }
    }
}

#[test]
fn every_category_says_that_results_are_missing() {
    for locale in LOCALES {
        let mark = text(locale, "search.incomplete");
        let mut found = plans(2);
        found[1].category = SearchCategory::Files;
        let problems = vec![issue("activity", ProviderIssueKind::TimedOut)];
        let mut screen = answered(locale, found, problems);
        for category in [
            None,
            Some(SearchCategory::Notes),
            Some(SearchCategory::Files),
        ] {
            screen.set_category(category);
            assert!(screen.frame().status.ends_with(&mark), "{category:?}");
        }
        // A new search is not called incomplete before it has an answer.
        assert!(!loading(locale, "Plan").frame().status.contains(&mark));
        screen.set_query("Pla");
        assert!(!screen.frame().status.contains(&mark));
    }
}
