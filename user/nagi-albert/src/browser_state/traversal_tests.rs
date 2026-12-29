//! Where the toolbar's Back and Forward lead while a page loads or after it
//! could not be opened.

use super::*;
use crate::navigation::NavigationPhase;
use crate::ui::{dispatch, view, BrowserChromeAction, BrowserChromeOutcome};

const ONE: &str = "https://one.example/";
const TWO: &str = "https://two.example/";
const THREE: &str = "https://three.example/";
const BROKEN: &str = "https://broken.example/";
const NEW: &str = "https://new.example/";

fn finish(state: &mut BrowserState, request: &NavigationRequest) {
    let result = state.complete_navigation(request.tab_id, request.id, "Page", 1);
    assert_eq!(result, Ok(NavigationEventResult::Applied));
}

fn fail(state: &mut BrowserState, request: &NavigationRequest) {
    let result = state.fail_navigation(request.tab_id, request.id, "offline");
    assert_eq!(result, Ok(NavigationEventResult::Applied));
}

/// A tab that visited `pages` and shows the last one.
fn visited(pages: &[&str]) -> (BrowserState, TabId) {
    let mut state = BrowserState::new();
    let tab = state.active_tab_id().unwrap();
    for page in pages {
        let request = state.navigate(tab, page).unwrap();
        finish(&mut state, &request);
    }
    (state, tab)
}

fn failed_visit(state: &mut BrowserState, tab: TabId) {
    let request = state.navigate(tab, BROKEN).unwrap();
    fail(state, &request);
    assert_eq!(state.address_bar().text(), BROKEN);
}

/// Presses a toolbar button. A disabled one must also be refused by the state.
fn press(state: &mut BrowserState, action: BrowserChromeAction) -> Option<NavigationRequest> {
    let chrome = view(state);
    let enabled = match action {
        BrowserChromeAction::Back => chrome.can_go_back,
        BrowserChromeAction::Forward => chrome.can_go_forward,
        _ => true,
    };
    match dispatch(state, action, 1) {
        Ok(BrowserChromeOutcome::Navigate(request)) => {
            assert!(enabled, "a disabled button navigated to {}", request.url);
            Some(request)
        }
        Err(BrowserStateError::HistoryUnavailable) => {
            assert!(!enabled, "an enabled button did nothing");
            None
        }
        other => panic!("unexpected outcome {other:?}"),
    }
}

fn back(state: &mut BrowserState) -> Option<NavigationRequest> {
    press(state, BrowserChromeAction::Back)
}

fn forward(state: &mut BrowserState) -> Option<NavigationRequest> {
    press(state, BrowserChromeAction::Forward)
}

fn url(request: Option<NavigationRequest>) -> Option<String> {
    request.map(|request| request.url)
}

fn history_urls(state: &BrowserState) -> Vec<&str> {
    let entries = state.history().iter();
    entries.map(|entry| entry.url.as_str()).collect()
}

#[test]
fn back_from_a_page_that_did_not_open_returns_to_the_page_before_it() {
    let (mut state, tab) = visited(&[ONE, TWO]);
    failed_visit(&mut state, tab);
    assert_eq!(url(forward(&mut state)), None);
    let request = back(&mut state).unwrap();
    assert_eq!(request.url, TWO);
    finish(&mut state, &request);
    assert_eq!(state.address_bar().text(), TWO);
    assert_eq!(history_urls(&state), [ONE, TWO]);
    assert_eq!(url(back(&mut state)).as_deref(), Some(ONE));
}

#[test]
fn back_works_when_the_second_page_of_a_tab_did_not_open() {
    let (mut state, tab) = visited(&[ONE]);
    failed_visit(&mut state, tab);
    // Trying the page again, with or without an answer, changes nothing.
    let retry = state.reload(tab).unwrap();
    assert!(view(&state).can_go_back);
    fail(&mut state, &retry);
    assert_eq!(url(back(&mut state)).as_deref(), Some(ONE));
}

#[test]
fn a_tab_whose_first_page_did_not_open_has_nowhere_to_go() {
    let (mut state, tab) = visited(&[]);
    failed_visit(&mut state, tab);
    assert_eq!(url(back(&mut state)), None);
    assert_eq!(url(forward(&mut state)), None);
}

#[test]
fn a_failed_page_does_not_cost_the_forward_pages() {
    let (mut state, tab) = visited(&[ONE, TWO]);
    let request = back(&mut state).unwrap();
    finish(&mut state, &request);
    failed_visit(&mut state, tab);
    let request = back(&mut state).unwrap();
    assert_eq!(request.url, ONE);
    finish(&mut state, &request);
    assert_eq!(url(forward(&mut state)).as_deref(), Some(TWO));
}

#[test]
fn a_failed_back_or_forward_counts_as_having_moved() {
    let (mut state, _) = visited(&[ONE, TWO, THREE]);
    let request = back(&mut state).unwrap();
    fail(&mut state, &request);
    assert_eq!(state.address_bar().text(), TWO);
    let request = back(&mut state).unwrap();
    assert_eq!(request.url, ONE);
    fail(&mut state, &request);
    assert_eq!(url(back(&mut state)), None);
    let request = forward(&mut state).unwrap();
    assert_eq!(request.url, TWO);
    fail(&mut state, &request);
    let request = forward(&mut state).unwrap();
    assert_eq!(request.url, THREE);
    finish(&mut state, &request);
    assert_eq!(url(forward(&mut state)), None);
    assert_eq!(history_urls(&state), [ONE, TWO, THREE]);
}

#[test]
fn pressing_back_again_before_the_page_opens_goes_one_page_further() {
    let (mut state, tab) = visited(&[ONE, TWO, THREE]);
    let skipped = back(&mut state).unwrap();
    let request = back(&mut state).unwrap();
    assert_eq!((skipped.url.as_str(), request.url.as_str()), (TWO, ONE));
    assert_eq!(url(back(&mut state)), None);
    // The page passed over arrives late.
    let late = state.complete_navigation(tab, skipped.id, "Two", 2);
    assert_eq!(late, Ok(NavigationEventResult::IgnoredStale));
    finish(&mut state, &request);
    assert_eq!(state.address_bar().text(), ONE);
    assert_eq!(url(forward(&mut state)).as_deref(), Some(TWO));
    assert_eq!(url(forward(&mut state)).as_deref(), Some(THREE));
    assert_eq!(url(forward(&mut state)), None);

    // Stopping stays on the page that is still shown.
    state.stop(tab).unwrap();
    assert_eq!(state.address_bar().text(), ONE);
    assert_eq!(url(forward(&mut state)).as_deref(), Some(TWO));
}

#[test]
fn an_evicted_target_leaves_back_and_forward_at_the_shown_page() {
    let (mut state, tab) = visited(&[ONE, TWO, THREE]);
    back(&mut state).unwrap();
    back(&mut state).unwrap();
    // Other tabs push the visit being opened out of the history.
    let other = state.new_tab().unwrap();
    for _ in 0..MAX_HISTORY_ENTRIES - 2 {
        let request = state.navigate(other, "other.example").unwrap();
        finish(&mut state, &request);
    }
    state.select_tab(tab).unwrap();
    assert_eq!(url(back(&mut state)).as_deref(), Some(TWO));
}

#[test]
fn a_report_of_the_page_that_did_not_open_is_not_a_visit() {
    let (mut state, tab) = visited(&[ONE]);
    failed_visit(&mut state, tab);
    let report = state.content_navigated(tab, BROKEN, "Problem loading page", 2);
    assert_eq!(report, Ok(NavigationEventResult::IgnoredStale));
    assert_eq!(history_urls(&state), [ONE]);
    let navigation = state.active_tab().unwrap().navigation();
    assert!(matches!(navigation.phase(), NavigationPhase::Failed { .. }));
}

#[test]
fn a_report_of_the_page_before_the_failure_shows_that_page_again() {
    let (mut state, tab) = visited(&[ONE, TWO]);
    failed_visit(&mut state, tab);
    let report = state.content_navigated(tab, TWO, "Two", 2);
    assert_eq!(report, Ok(NavigationEventResult::Applied));
    assert_eq!(state.address_bar().text(), TWO);
    assert_eq!(view(&state).page_status, "browser.status.complete");
    assert_eq!(history_urls(&state), [ONE, TWO]);
    assert_eq!(url(back(&mut state)).as_deref(), Some(ONE));

    // An address being typed is kept.
    failed_visit(&mut state, tab);
    state.address_bar_mut().focus();
    state.address_bar_mut().set_text("typing").unwrap();
    state.content_navigated(tab, TWO, "Two", 3).unwrap();
    assert_eq!(state.address_bar().text(), "typing");
}

/// Pages that are shown without a visit of their own.
fn unrecorded_pages() -> [String; 3] {
    let long = "a".repeat(crate::ime::MAX_TEXT_BYTES);
    [
        "data:text/html,hi".to_owned(),
        "about:blank".to_owned(),
        format!("https://long.example/{long}"),
    ]
}

fn show_unrecorded(state: &mut BrowserState, tab: TabId, page: &str) {
    let visits = state.history().len();
    let report = state.content_navigated(tab, page, "Unrecorded", 2);
    assert_eq!(report, Ok(NavigationEventResult::Applied));
    assert_eq!(state.history().len(), visits);
}

#[test]
fn back_from_a_page_without_a_visit_returns_to_the_page_before_it() {
    for page in unrecorded_pages() {
        let (mut state, tab) = visited(&[ONE, TWO]);
        show_unrecorded(&mut state, tab, &page);
        assert_eq!(url(forward(&mut state)), None);
        let request = back(&mut state).unwrap();
        assert_eq!(request.url, TWO);
        finish(&mut state, &request);
        assert_eq!(state.address_bar().text(), TWO);
        assert_eq!(history_urls(&state), [ONE, TWO]);
        assert_eq!(url(back(&mut state)).as_deref(), Some(ONE));

        // The first page of a tab has nothing before it.
        let (mut state, tab) = visited(&[]);
        if page != "about:blank" {
            show_unrecorded(&mut state, tab, &page);
        }
        assert_eq!(url(back(&mut state)), None);
        assert_eq!(url(forward(&mut state)), None);
    }
}

#[test]
fn submitting_a_blank_address_displays_it_without_changing_visits() {
    let (mut state, _) = visited(&[ONE, TWO]);
    let request = back(&mut state).unwrap();
    finish(&mut state, &request);

    state.address_bar_mut().focus();
    state.address_bar_mut().set_text("about:blank").unwrap();
    let blank = press(&mut state, BrowserChromeAction::SubmitAddress).unwrap();
    assert_eq!(blank.url, "about:blank");
    finish(&mut state, &blank);

    assert_eq!(state.address_bar().text(), "about:blank");
    assert_eq!(history_urls(&state), [ONE, TWO]);
    assert_eq!(url(forward(&mut state)), None);
    let request = back(&mut state).unwrap();
    assert_eq!(request.url, ONE);
    finish(&mut state, &request);
    assert_eq!(url(forward(&mut state)).as_deref(), Some(TWO));
}

#[test]
fn a_page_without_a_visit_does_not_cost_the_forward_pages() {
    let (mut state, tab) = visited(&[ONE, TWO]);
    let request = back(&mut state).unwrap();
    finish(&mut state, &request);
    show_unrecorded(&mut state, tab, "data:text/html,hi");
    let request = back(&mut state).unwrap();
    assert_eq!(request.url, ONE);
    finish(&mut state, &request);
    assert_eq!(url(forward(&mut state)).as_deref(), Some(TWO));
}

#[test]
fn loading_from_a_page_without_a_visit_keeps_back_on_the_page_before_it() {
    let (mut state, tab) = visited(&[ONE, TWO]);
    show_unrecorded(&mut state, tab, "data:text/html,hi");
    // Another page is on its way, is stopped, or does not open.
    state.navigate(tab, THREE).unwrap();
    assert_eq!(url(back(&mut state)).as_deref(), Some(TWO));
    state.stop(tab).unwrap();
    assert_eq!(state.address_bar().text(), "data:text/html,hi");
    failed_visit(&mut state, tab);
    assert_eq!(url(back(&mut state)).as_deref(), Some(TWO));
    // Pressed again before that page opens.
    assert_eq!(url(back(&mut state)).as_deref(), Some(ONE));
    state.stop(tab).unwrap();
    // A page that opens afterwards follows the last visit.
    let request = state.navigate(tab, THREE).unwrap();
    finish(&mut state, &request);
    assert_eq!(history_urls(&state), [ONE, TWO, THREE]);
    assert_eq!(url(back(&mut state)).as_deref(), Some(TWO));
}

#[test]
fn a_page_without_a_visit_does_not_replace_one_after_a_restart() {
    for page in unrecorded_pages() {
        let (mut state, tab) = visited(&[ONE, TWO]);
        show_unrecorded(&mut state, tab, &page);
        let session = crate::session::encode_session(&state).unwrap();
        let history = crate::session::encode_history(state.history()).unwrap();
        let restored = crate::session::restore_bytes(Some(&session), Some(&history), None);
        let mut state = restored.browser;
        for request in state.restored_navigation_requests() {
            finish(&mut state, &request);
        }
        assert_eq!(
            history_urls(&state),
            [ONE, TWO],
            "{}",
            &page[..12.min(page.len())]
        );
        assert_eq!(state.address_bar().text(), TWO);
        assert_eq!(url(back(&mut state)).as_deref(), Some(ONE));
    }
}

/// Presses Back on the last page, and lets it fail or leaves it loading.
fn left_by_back(pages: &[&str], failed: bool) -> (BrowserState, TabId) {
    let (mut state, tab) = visited(pages);
    let request = back(&mut state).unwrap();
    if failed {
        fail(&mut state, &request);
    }
    (state, tab)
}

#[test]
fn a_new_page_follows_the_page_that_back_was_going_to() {
    for failed in [false, true] {
        let (mut state, tab) = left_by_back(&[ONE, TWO, THREE], failed);
        let request = state.navigate(tab, NEW).unwrap();
        finish(&mut state, &request);
        assert_eq!(url(forward(&mut state)), None, "{failed}");
        let request = back(&mut state).unwrap();
        assert_eq!(request.url, TWO, "{failed}");
        finish(&mut state, &request);
        // The page that was left is still in the history, but not in the tab.
        assert_eq!(history_urls(&state), [ONE, TWO, THREE, NEW]);
        assert_eq!(url(forward(&mut state)).as_deref(), Some(NEW), "{failed}");
    }
}

#[test]
fn another_attempt_at_a_new_page_follows_the_same_page() {
    for failed in [false, true] {
        // The first address does not open. It is tried again, or corrected
        // after it failed or while it still loads.
        for (first_fails, retried) in [(true, true), (true, false), (false, false)] {
            let context = format!("{failed} {first_fails} {retried}");
            let (mut state, tab) = left_by_back(&[ONE, TWO, THREE], failed);
            let request = state.navigate(tab, BROKEN).unwrap();
            if first_fails {
                fail(&mut state, &request);
                assert_eq!(url(forward(&mut state.clone())), None, "{context}");
                let target = url(back(&mut state.clone()));
                assert_eq!(target.as_deref(), Some(TWO), "{context}");
            }
            let request = if retried {
                state.reload(tab).unwrap()
            } else {
                state.navigate(tab, NEW).unwrap()
            };
            finish(&mut state, &request);
            assert_eq!(url(back(&mut state)).as_deref(), Some(TWO), "{context}");
        }
    }
}

#[test]
fn a_page_on_the_screen_again_is_the_one_a_new_page_follows() {
    // The new page did not open, and the engine reports the one before Back.
    let (mut state, tab) = left_by_back(&[ONE, TWO, THREE], true);
    failed_visit(&mut state, tab);
    state.content_navigated(tab, THREE, "Page", 1).unwrap();
    assert_eq!(url(back(&mut state.clone())).as_deref(), Some(TWO));
    let request = state.navigate(tab, NEW).unwrap();
    finish(&mut state, &request);
    assert_eq!(url(back(&mut state)).as_deref(), Some(THREE));

    // The same after the new page was stopped.
    let (mut state, tab) = left_by_back(&[ONE, TWO, THREE], true);
    state.navigate(tab, BROKEN).unwrap();
    state.stop(tab).unwrap();
    assert_eq!(url(back(&mut state.clone())).as_deref(), Some(TWO));
    let request = state.navigate(tab, NEW).unwrap();
    finish(&mut state, &request);
    assert_eq!(url(back(&mut state)).as_deref(), Some(THREE));

    // A page without a visit that replaced it comes after the one it showed.
    let (mut state, tab) = left_by_back(&[ONE, TWO, THREE], true);
    failed_visit(&mut state, tab);
    show_unrecorded(&mut state, tab, "data:text/plain,x");
    assert_eq!(url(back(&mut state)).as_deref(), Some(THREE));

    // A page that has opened is the next one's start, not an earlier target.
    let (mut state, tab) = left_by_back(&[ONE, TWO, THREE], true);
    for page in [NEW, BROKEN] {
        let request = state.navigate(tab, page).unwrap();
        finish(&mut state, &request);
    }
    assert_eq!(url(back(&mut state)).as_deref(), Some(NEW));

    // A link is followed from the page on the screen, not from the toolbar.
    let (mut state, tab) = left_by_back(&[ONE, TWO, THREE], true);
    state.content_navigated(tab, NEW, "Page", 1).unwrap();
    assert_eq!(url(back(&mut state)).as_deref(), Some(THREE));
}

#[test]
fn a_new_page_after_an_evicted_target_follows_the_shown_page() {
    let (mut state, tab) = left_by_back(&[ONE, TWO, THREE], true);
    let request = state.navigate(tab, NEW).unwrap();
    let target = state.history()[1].id;
    state.remove_history_reference(target);
    finish(&mut state, &request);
    assert_eq!(url(back(&mut state)).as_deref(), Some(THREE));
}
