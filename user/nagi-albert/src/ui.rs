//! Browser chrome view model and action routing; no network/runtime internals.

use crate::bookmarks::BookmarkId;
use crate::browser_state::{BrowserState, BrowserStateError, StopRequest};
use crate::navigation::{NavigationPhase, NavigationRequest, NavigationState, NEW_TAB_URL};
use crate::tabs::TabId;
use core::ops::Range;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TabView {
    pub id: TabId,
    pub title: String,
    pub url: String,
    pub active: bool,
    pub loading: bool,
}

/// Whether the page named in the toolbar is saved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageBookmark {
    /// It cannot be saved now: a new tab, a page that is not shown yet, an
    /// address bookmarks do not take, or no room for another bookmark.
    Unavailable,
    Absent,
    Saved(BookmarkId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserChromeView {
    pub tabs: Vec<TabView>,
    pub active_tab: Option<TabId>,
    pub address_text: String,
    /// Byte range of `address_text`, shown only while the field is focused.
    pub address_selection: Range<usize>,
    pub address_invalid: bool,
    pub address_focused: bool,
    pub address_composing: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub loading: bool,
    pub page_title: String,
    pub page_status: String,
    pub page_bookmark: PageBookmark,
    /// Set by a host that stores bookmark changes with
    /// [`crate::session::dispatch_and_save_bookmarks`]. Off in [`view`], so a
    /// host that would lose them at exit never shows the star.
    pub offers_bookmarks: bool,
    /// Set by a host that opens the list of saved pages. Off in [`view`], so a
    /// host without the list never shows a button that does nothing.
    pub offers_bookmark_list: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BrowserChromeAction {
    NewTab,
    CloseTab(TabId),
    SelectTab(TabId),
    SubmitAddress,
    FocusAddressBar,
    BlurAddressBar,
    SetAddressText(String),
    InsertAddressText(String),
    DeleteAddressBackward,
    DeleteAddressForward,
    CutAddressText,
    MoveAddressCaret {
        movement: crate::ime::CaretMove,
        extend: bool,
    },
    SelectAddressText,
    UpdateAddressComposition {
        text: String,
        selection: Range<usize>,
    },
    CommitAddressComposition(String),
    CancelAddressComposition,
    Back,
    Forward,
    Reload,
    Stop,
    AddBookmark,
    RemoveBookmark(BookmarkId),
    OpenBookmark(BookmarkId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BrowserChromeOutcome {
    Changed,
    Navigate(NavigationRequest),
    Stop(StopRequest),
}

/// Name of the page whose address is displayed. The stored title belongs to
/// the last page that finished loading, so another address, and a page without
/// a title, is named by the address itself.
fn page_label(navigation: &NavigationState) -> String {
    let url = navigation.display_url().unwrap_or_default();
    let title = navigation.title();
    if navigation.current_url() == Some(url) && !title.trim().is_empty() {
        return title.to_owned();
    }
    address_label(url).to_owned()
}

/// An address as the name of a page without a title.
pub(crate) fn address_label(url: &str) -> &str {
    let address = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    address.strip_suffix('/').unwrap_or(address)
}

fn page_bookmark(state: &BrowserState) -> PageBookmark {
    let shown = state.active_tab().and_then(|tab| {
        let navigation = tab.navigation();
        let title = navigation.title();
        // A bookmark stores the finished page, which must be the named one.
        let url = navigation.current_url()?;
        (navigation.display_url() == Some(url) && url != NEW_TAB_URL).then_some((url, title))
    });
    let Some((url, title)) = shown else {
        return PageBookmark::Unavailable;
    };
    match state.bookmarks().find(url) {
        Ok(Some(id)) => PageBookmark::Saved(id),
        Ok(None) if state.bookmarks().can_add(url, title) => PageBookmark::Absent,
        _ => PageBookmark::Unavailable,
    }
}

pub fn view(state: &BrowserState) -> BrowserChromeView {
    let tabs = state
        .tabs()
        .iter()
        .map(|tab| TabView {
            id: tab.id(),
            title: page_label(tab.navigation()),
            url: tab
                .navigation()
                .display_url()
                .unwrap_or_default()
                .to_owned(),
            active: state.active_tab_id() == Some(tab.id()),
            loading: tab.is_loading(),
        })
        .collect();
    let active = state.active_tab();
    let page_status = match active.map(|tab| tab.navigation().phase()) {
        Some(NavigationPhase::Idle) => "browser.status.idle",
        Some(NavigationPhase::Loading) => "browser.status.loading",
        Some(NavigationPhase::Completed) => "browser.status.complete",
        Some(NavigationPhase::Failed { .. }) => "browser.status.failed",
        None => "browser.status.no-tab",
    };
    BrowserChromeView {
        tabs,
        active_tab: state.active_tab_id(),
        address_text: state.address_bar().text(),
        address_selection: state.address_bar().selection(),
        address_invalid: state.address_bar().is_invalid(),
        address_focused: state.address_bar().is_focused(),
        address_composing: state.address_bar().is_composing(),
        can_go_back: active.is_some_and(|tab| tab.can_go_back()),
        can_go_forward: active.is_some_and(|tab| tab.can_go_forward()),
        loading: active.is_some_and(|tab| tab.is_loading()),
        page_title: active
            .map(|tab| page_label(tab.navigation()))
            .unwrap_or_default(),
        page_status: page_status.to_owned(),
        page_bookmark: page_bookmark(state),
        offers_bookmarks: false,
        offers_bookmark_list: false,
    }
}

pub fn dispatch(
    state: &mut BrowserState,
    action: BrowserChromeAction,
    now: u64,
) -> Result<BrowserChromeOutcome, BrowserStateError> {
    match action {
        BrowserChromeAction::NewTab => {
            state.new_tab()?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::CloseTab(tab_id) => {
            state.close_tab(tab_id)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::SelectTab(tab_id) => {
            state.select_tab(tab_id)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::SubmitAddress => state
            .submit_address_bar()
            .map(BrowserChromeOutcome::Navigate),
        BrowserChromeAction::FocusAddressBar => {
            state.address_bar_mut().focus();
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::BlurAddressBar => {
            state.blur_address_bar();
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::SetAddressText(text) => {
            state
                .address_bar_mut()
                .set_text(text)
                .map_err(BrowserStateError::Address)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::InsertAddressText(text) => {
            state
                .address_bar_mut()
                .insert_text(&text)
                .map_err(BrowserStateError::Address)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::DeleteAddressBackward => {
            state
                .address_bar_mut()
                .delete_backward()
                .map_err(BrowserStateError::Address)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::DeleteAddressForward => {
            state
                .address_bar_mut()
                .delete_forward()
                .map_err(BrowserStateError::Address)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::CutAddressText => {
            state
                .address_bar_mut()
                .cut()
                .map_err(BrowserStateError::Address)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::MoveAddressCaret { movement, extend } => {
            state
                .address_bar_mut()
                .move_caret(movement, extend)
                .map_err(BrowserStateError::Address)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::SelectAddressText => {
            state
                .address_bar_mut()
                .select_all()
                .map_err(BrowserStateError::Address)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::UpdateAddressComposition { text, selection } => {
            state
                .address_bar_mut()
                .update_composition(&text, selection)
                .map_err(BrowserStateError::Address)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::CommitAddressComposition(text) => {
            state
                .address_bar_mut()
                .commit_composition(&text)
                .map_err(BrowserStateError::Address)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::CancelAddressComposition => {
            state
                .address_bar_mut()
                .cancel_composition()
                .map_err(BrowserStateError::Address)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::Back => {
            let tab = state
                .active_tab_id()
                .ok_or(BrowserStateError::NoActiveTab)?;
            state.go_back(tab).map(BrowserChromeOutcome::Navigate)
        }
        BrowserChromeAction::Forward => {
            let tab = state
                .active_tab_id()
                .ok_or(BrowserStateError::NoActiveTab)?;
            state.go_forward(tab).map(BrowserChromeOutcome::Navigate)
        }
        BrowserChromeAction::Reload => {
            let tab = state
                .active_tab_id()
                .ok_or(BrowserStateError::NoActiveTab)?;
            state.reload(tab).map(BrowserChromeOutcome::Navigate)
        }
        BrowserChromeAction::Stop => {
            let tab = state
                .active_tab_id()
                .ok_or(BrowserStateError::NoActiveTab)?;
            state
                .stop(tab)?
                .map(BrowserChromeOutcome::Stop)
                .ok_or(BrowserStateError::HistoryUnavailable)
        }
        BrowserChromeAction::AddBookmark => {
            let tab = state
                .active_tab_id()
                .ok_or(BrowserStateError::NoActiveTab)?;
            state.add_bookmark(tab, now)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::RemoveBookmark(id) => {
            state.remove_bookmark(id)?;
            Ok(BrowserChromeOutcome::Changed)
        }
        BrowserChromeAction::OpenBookmark(id) => {
            let tab = state
                .active_tab_id()
                .ok_or(BrowserStateError::NoActiveTab)?;
            state
                .open_bookmark(tab, id)
                .map(BrowserChromeOutcome::Navigate)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_projects_per_tab_controls_and_accessible_message_keys() {
        let mut state = BrowserState::new();
        let first = state.active_tab_id().unwrap();
        let request = state.navigate(first, "one.example").unwrap();
        state
            .complete_navigation(first, request.id, "One", 1)
            .unwrap();
        dispatch(&mut state, BrowserChromeAction::NewTab, 2).unwrap();
        let chrome = view(&state);
        assert_eq!(chrome.tabs.len(), 2);
        assert_eq!(chrome.address_text, "about:blank");
        assert!(!chrome.can_go_back);
        assert_eq!(chrome.page_status, "browser.status.idle");
    }

    #[test]
    fn ui_action_returns_navigation_request_for_runtime_adapter() {
        let mut state = BrowserState::new();
        state.address_bar_mut().set_text("web.example").unwrap();
        assert!(matches!(
            dispatch(&mut state, BrowserChromeAction::SubmitAddress, 1),
            Ok(BrowserChromeOutcome::Navigate(NavigationRequest { .. }))
        ));
    }

    #[test]
    fn chrome_input_actions_focus_edit_and_commit_ime_before_navigation() {
        let mut state = BrowserState::new();
        dispatch(&mut state, BrowserChromeAction::FocusAddressBar, 1).unwrap();
        assert!(view(&state).address_focused);

        dispatch(
            &mut state,
            BrowserChromeAction::InsertAddressText("https://nagi.example".to_owned()),
            2,
        )
        .unwrap();
        dispatch(
            &mut state,
            BrowserChromeAction::UpdateAddressComposition {
                text: "日本語".to_owned(),
                selection: 0..9,
            },
            3,
        )
        .unwrap();
        assert!(view(&state).address_composing);
        assert!(matches!(
            dispatch(&mut state, BrowserChromeAction::SubmitAddress, 4),
            Err(BrowserStateError::Address(
                crate::address_bar::AddressError::CompositionActive
            ))
        ));

        dispatch(
            &mut state,
            BrowserChromeAction::CommitAddressComposition("日本語".to_owned()),
            5,
        )
        .unwrap();
        assert!(!view(&state).address_composing);
        let request = dispatch(&mut state, BrowserChromeAction::SubmitAddress, 6).unwrap();
        assert!(matches!(request, BrowserChromeOutcome::Navigate(_)));
    }
}
