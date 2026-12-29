//! Deterministic browser orchestration independent of Servo and remote transport.

use url::{Position, Url};

use crate::address_bar::{normalize_address, AddressBar, AddressError};
use crate::bookmarks::{BookmarkError, BookmarkId, BookmarkStore};
use crate::history::{
    bounded_text, HistoryEntry, HistoryEntryId, MAX_HISTORY_ENTRIES, MAX_HISTORY_TITLE_BYTES,
    MAX_TAB_HISTORY_ENTRIES,
};
use crate::navigation::{NavigationId, NavigationReason, NavigationRequest};
use crate::tabs::{PendingKind, PendingNavigation, Tab, TabId, MAX_TABS};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BrowserStateError {
    NoActiveTab,
    TabNotFound,
    TabLimitReached,
    Address(AddressError),
    Bookmark(BookmarkError),
    HistoryUnavailable,
    IdsExhausted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NavigationEventResult {
    Applied,
    IgnoredStale,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StopRequest {
    pub tab_id: TabId,
    pub navigation_id: NavigationId,
}

fn is_history_url(url: &str) -> bool {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// The address of a page the engine opened, without user name and password.
///
/// Typed addresses with them are refused, but a link or redirect can open
/// one, and the page on the screen must be named by its own site.
fn opened_address(url: &str) -> String {
    if let Ok(mut parsed) = Url::parse(url) {
        let signs_in = !parsed.username().is_empty() || parsed.password().is_some();
        if (signs_in || is_history_url(url))
            && parsed.set_username("").is_ok()
            && parsed.set_password(None).is_ok()
        {
            return parsed.into();
        }
    }
    url.to_owned()
}

/// Longest part of an address that is written to the serial console.
#[cfg(any(test, all(feature = "m18-acceptance", target_os = "nagi")))]
const MAX_LOGGED_ADDRESS_BYTES: usize = 180;

/// One serial console line for an address the engine reported. Like the
/// address on the screen, it never has the user name and password.
#[cfg(any(test, all(feature = "m18-acceptance", target_os = "nagi")))]
pub(crate) fn address_log_line(prefix: &str, url: &str) -> String {
    let address = bounded_text(&opened_address(url), MAX_LOGGED_ADDRESS_BYTES);
    format!("{prefix}{address}\r\n")
}

/// The site of a web page whose whole address cannot be kept.
fn site_address(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    normalize_address(&parsed[..Position::BeforePath]).ok()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserState {
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active_tab_id: Option<TabId>,
    pub(crate) next_tab_id: u64,
    pub(crate) next_navigation_id: u64,
    pub(crate) next_history_id: u64,
    pub(crate) history_namespace_id: u64,
    pub(crate) history_entries: Vec<HistoryEntry>,
    pub(crate) bookmarks: BookmarkStore,
    address_bar: AddressBar,
}

impl BrowserState {
    pub fn new() -> Self {
        let tab = Tab::new(TabId(1));
        let mut address_bar = AddressBar::new();
        address_bar
            .set_committed_text("about:blank")
            .expect("static address fits");
        Self {
            tabs: vec![tab],
            active_tab_id: Some(TabId(1)),
            next_tab_id: 2,
            next_navigation_id: 1,
            next_history_id: 1,
            history_namespace_id: 0,
            history_entries: Vec::new(),
            bookmarks: BookmarkStore::new(),
            address_bar,
        }
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active_tab_id(&self) -> Option<TabId> {
        self.active_tab_id
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.active_tab_id
            .and_then(|id| self.tabs.iter().find(|tab| tab.id == id))
    }

    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn address_bar(&self) -> &AddressBar {
        &self.address_bar
    }

    pub fn address_bar_mut(&mut self) -> &mut AddressBar {
        &mut self.address_bar
    }

    pub fn blur_address_bar(&mut self) {
        self.address_bar.blur();
        self.refresh_address_bar();
    }

    pub fn history(&self) -> &[HistoryEntry] {
        &self.history_entries
    }

    /// Stable namespace for producer keys published from this browser profile.
    /// Zero means the profile has not yet received a durable namespace.
    pub fn history_namespace_id(&self) -> u64 {
        self.history_namespace_id
    }

    /// Assign the profile namespace once, before publishing visit metadata.
    #[cfg_attr(not(target_os = "nagi"), allow(dead_code))]
    pub(crate) fn assign_history_namespace_id(&mut self, id: u64) -> bool {
        if id == 0 || (self.history_namespace_id != 0 && self.history_namespace_id != id) {
            return false;
        }
        self.history_namespace_id = id;
        true
    }

    /// Disable Search publication when the namespace could not be durably
    /// saved. Browser navigation and history remain usable in memory.
    #[cfg_attr(not(target_os = "nagi"), allow(dead_code))]
    pub(crate) fn clear_history_namespace_id(&mut self) {
        self.history_namespace_id = 0;
    }

    pub fn bookmarks(&self) -> &BookmarkStore {
        &self.bookmarks
    }

    pub fn new_tab(&mut self) -> Result<TabId, BrowserStateError> {
        if self.tabs.len() >= MAX_TABS {
            return Err(BrowserStateError::TabLimitReached);
        }
        let id = TabId(self.next_tab_id);
        self.next_tab_id = self
            .next_tab_id
            .checked_add(1)
            .ok_or(BrowserStateError::IdsExhausted)?;
        self.tabs.push(Tab::new(id));
        self.active_tab_id = Some(id);
        self.address_bar
            .set_committed_text("about:blank")
            .expect("static address fits");
        Ok(id)
    }

    /// Close a tab; closing the last tab opens a fresh blank tab in its place.
    pub fn close_tab(&mut self, id: TabId) -> Result<TabId, BrowserStateError> {
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.id == id)
            .ok_or(BrowserStateError::TabNotFound)?;
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            return self.new_tab();
        }
        if self.active_tab_id == Some(id) {
            let next_index = index.min(self.tabs.len() - 1);
            self.active_tab_id = Some(self.tabs[next_index].id);
            self.refresh_address_bar();
        }
        Ok(self.active_tab_id.unwrap_or(self.tabs[0].id))
    }

    pub fn select_tab(&mut self, id: TabId) -> Result<(), BrowserStateError> {
        if !self.tabs.iter().any(|tab| tab.id == id) {
            return Err(BrowserStateError::TabNotFound);
        }
        self.active_tab_id = Some(id);
        self.refresh_address_bar();
        Ok(())
    }

    pub fn can_go_back(&self, tab_id: TabId) -> bool {
        self.tab(tab_id).is_some_and(Tab::can_go_back)
    }

    pub fn can_go_forward(&self, tab_id: TabId) -> bool {
        self.tab(tab_id).is_some_and(Tab::can_go_forward)
    }

    pub fn submit_address_bar(&mut self) -> Result<NavigationRequest, BrowserStateError> {
        let url = self
            .address_bar
            .submit()
            .map_err(BrowserStateError::Address)?;
        let tab_id = self.active_tab_id.ok_or(BrowserStateError::NoActiveTab)?;
        let request = self.begin_navigation(
            tab_id,
            url,
            NavigationReason::AddressBar,
            PendingKind::NewEntry,
        )?;
        // A submitted address hands keyboard focus to the page, as in other
        // browsers; a rejected address keeps the bar focused for correction.
        self.address_bar.blur();
        Ok(request)
    }

    pub fn navigate(
        &mut self,
        tab_id: TabId,
        input: &str,
    ) -> Result<NavigationRequest, BrowserStateError> {
        let url = normalize_address(input).map_err(BrowserStateError::Address)?;
        self.begin_navigation(
            tab_id,
            url,
            NavigationReason::AddressBar,
            PendingKind::NewEntry,
        )
    }

    pub fn go_back(&mut self, tab_id: TabId) -> Result<NavigationRequest, BrowserStateError> {
        let tab = self.tab(tab_id).ok_or(BrowserStateError::TabNotFound)?;
        let entry_id = tab
            .back_target()
            .ok_or(BrowserStateError::HistoryUnavailable)?;
        let url = self
            .history_entries
            .iter()
            .find(|entry| entry.id == entry_id)
            .map(|entry| entry.url.clone())
            .ok_or(BrowserStateError::HistoryUnavailable)?;
        self.begin_navigation(
            tab_id,
            url,
            NavigationReason::Back,
            PendingKind::Traverse(entry_id),
        )
    }

    pub fn go_forward(&mut self, tab_id: TabId) -> Result<NavigationRequest, BrowserStateError> {
        let tab = self.tab(tab_id).ok_or(BrowserStateError::TabNotFound)?;
        let entry_id = tab
            .forward_target()
            .ok_or(BrowserStateError::HistoryUnavailable)?;
        let url = self
            .history_entries
            .iter()
            .find(|entry| entry.id == entry_id)
            .map(|entry| entry.url.clone())
            .ok_or(BrowserStateError::HistoryUnavailable)?;
        self.begin_navigation(
            tab_id,
            url,
            NavigationReason::Forward,
            PendingKind::Traverse(entry_id),
        )
    }

    pub fn reload(&mut self, tab_id: TabId) -> Result<NavigationRequest, BrowserStateError> {
        let tab = self.tab(tab_id).ok_or(BrowserStateError::TabNotFound)?;
        let url = tab
            .navigation
            .display_url()
            .ok_or(BrowserStateError::HistoryUnavailable)?
            .to_owned();
        self.begin_navigation(tab_id, url, NavigationReason::Reload, PendingKind::Reload)
    }

    pub fn stop(&mut self, tab_id: TabId) -> Result<Option<StopRequest>, BrowserStateError> {
        let tab = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == tab_id)
            .ok_or(BrowserStateError::TabNotFound)?;
        let Some(pending) = tab.pending.take() else {
            return Ok(None);
        };
        tab.failed_navigation = None;
        tab.new_page_after = None;
        let request = StopRequest {
            tab_id,
            navigation_id: pending.request.id,
        };
        tab.navigation.stop();
        if self.active_tab_id == Some(tab_id) {
            self.refresh_address_bar();
        }
        Ok(Some(request))
    }

    pub fn redirect(
        &mut self,
        tab_id: TabId,
        navigation_id: NavigationId,
        url: &str,
    ) -> Result<NavigationEventResult, BrowserStateError> {
        let normalized =
            normalize_address(&opened_address(url)).map_err(BrowserStateError::Address)?;
        let tab = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == tab_id)
            .ok_or(BrowserStateError::TabNotFound)?;
        let Some(pending) = tab.pending.as_mut() else {
            return Ok(NavigationEventResult::IgnoredStale);
        };
        if pending.request.id != navigation_id {
            return Ok(NavigationEventResult::IgnoredStale);
        }
        pending.request.url = normalized.clone();
        tab.navigation.redirect(normalized);
        if self.active_tab_id == Some(tab_id) && !self.address_bar.is_being_edited() {
            self.refresh_address_bar();
        }
        Ok(NavigationEventResult::Applied)
    }

    pub fn complete_navigation(
        &mut self,
        tab_id: TabId,
        navigation_id: NavigationId,
        title: &str,
        visited_at: u64,
    ) -> Result<NavigationEventResult, BrowserStateError> {
        let tab = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == tab_id)
            .ok_or(BrowserStateError::TabNotFound)?;
        let Some(pending) = tab.pending.take() else {
            return Ok(NavigationEventResult::IgnoredStale);
        };
        if pending.request.id != navigation_id {
            tab.pending = Some(pending);
            return Ok(NavigationEventResult::IgnoredStale);
        }
        // A page without a visit gets one when a reload opens an address that
        // can be kept, instead of taking over the visit before it.
        let failed_kind = tab
            .failed_navigation
            .or(tab.shows_unrecorded_page.then_some(PendingKind::NewEntry));
        tab.failed_navigation = None;
        let url = tab
            .navigation
            .complete(bounded_text(title, MAX_HISTORY_TITLE_BYTES));
        let recordable = is_history_url(&url);
        match pending.kind {
            PendingKind::NewEntry if recordable => {
                Self::record_history_entry(
                    &mut self.next_history_id,
                    &mut self.history_entries,
                    tab,
                    url,
                    title,
                    visited_at,
                )?;
            }
            PendingKind::NewEntry => {
                tab.shows_unrecorded_page = true;
            }
            PendingKind::Traverse(entry_id) => {
                if let Some(target) = tab.history_ids.iter().position(|id| *id == entry_id) {
                    tab.history_cursor = Some(target);
                    if let Some(entry) = self
                        .history_entries
                        .iter_mut()
                        .find(|entry| entry.id == entry_id)
                    {
                        entry.title = bounded_text(title, MAX_HISTORY_TITLE_BYTES);
                    }
                } else {
                    tab.history_cursor = None;
                }
            }
            PendingKind::Reload => {
                // A reload landing on a non-HTTP(S) display-only URL (for
                // example `about:blank`) belongs to the display-only branch
                // and must not update or append history. The cursor still
                // points at the last real visit.
                if recordable {
                    match failed_kind {
                        Some(PendingKind::NewEntry) => {
                            Self::record_history_entry(
                                &mut self.next_history_id,
                                &mut self.history_entries,
                                tab,
                                url,
                                title,
                                visited_at,
                            )?;
                        }
                        Some(PendingKind::Traverse(entry_id)) => {
                            if let Some(target) =
                                tab.history_ids.iter().position(|id| *id == entry_id)
                            {
                                tab.history_cursor = Some(target);
                                if let Some(entry) = self
                                    .history_entries
                                    .iter_mut()
                                    .find(|entry| entry.id == entry_id)
                                {
                                    entry.url = url.clone();
                                    entry.title = bounded_text(title, MAX_HISTORY_TITLE_BYTES);
                                }
                            } else {
                                tab.history_cursor = None;
                            }
                        }
                        _ => {
                            if let Some(id) = tab
                                .history_cursor
                                .and_then(|cursor| tab.history_ids.get(cursor).copied())
                            {
                                if let Some(entry) =
                                    self.history_entries.iter_mut().find(|entry| entry.id == id)
                                {
                                    entry.url = url.clone();
                                    entry.title = bounded_text(title, MAX_HISTORY_TITLE_BYTES);
                                }
                            }
                        }
                    }
                }
            }
        }
        tab.pending = None;
        tab.new_page_after = None;
        if recordable || matches!(pending.kind, PendingKind::Traverse(_)) {
            tab.shows_unrecorded_page = false;
        }
        while self.history_entries.len() > MAX_HISTORY_ENTRIES {
            let removed = self.history_entries.remove(0).id;
            self.remove_history_reference(removed);
        }
        if self.active_tab_id == Some(tab_id) && !self.address_bar.is_being_edited() {
            self.refresh_address_bar();
        }
        Ok(NavigationEventResult::Applied)
    }

    /// Record a navigation Servo reports for `tab_id` that Albert did not
    /// request. While an Albert-requested navigation is pending, its own
    /// redirect/complete events own the URL and this is ignored, as is a
    /// report of the URL already shown, also when that page failed to open.
    ///
    /// HTTP(S) destinations become history entries like any other visit.
    /// Other schemes (for example `data:`) update the tab's displayed URL and
    /// title only, so they are neither persisted nor offered for traversal.
    /// The same holds for an HTTP(S) address over the size limit, which is
    /// shown as its site: keeping the previous page's address would present
    /// one site's page as another's.
    pub fn content_navigated(
        &mut self,
        tab_id: TabId,
        url: &str,
        title: &str,
        visited_at: u64,
    ) -> Result<NavigationEventResult, BrowserStateError> {
        let url = opened_address(url);
        let tab = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == tab_id)
            .ok_or(BrowserStateError::TabNotFound)?;
        let web_page = is_history_url(&url);
        // An address too long to keep is shown as its site, so the front page
        // of that site is a new page even though its address is on the screen.
        // Unless opening it just failed: then the report names that attempt.
        let new_page = web_page && tab.shows_unrecorded_page;
        if tab.pending.is_some()
            || ((!new_page || tab.failed_navigation.is_some())
                && tab.navigation.display_url() == Some(url.as_str()))
        {
            return Ok(NavigationEventResult::IgnoredStale);
        }
        if !new_page && tab.navigation.current_url() == Some(url.as_str()) {
            // The page from before a failed navigation is on the screen again.
            tab.navigation.stop();
            tab.failed_navigation = None;
            tab.new_page_after = None;
            if self.active_tab_id == Some(tab_id) && !self.address_bar.is_being_edited() {
                self.refresh_address_bar();
            }
            return Ok(NavigationEventResult::Applied);
        }
        let recorded = web_page.then(|| normalize_address(&url).ok()).flatten();
        if let Some(normalized) = recorded {
            // Keep an address the user is editing.
            let editing = self
                .address_bar
                .is_being_edited()
                .then(|| self.address_bar.text());
            let request = self.begin_navigation(
                tab_id,
                normalized,
                NavigationReason::Content,
                PendingKind::NewEntry,
            )?;
            let result = self.complete_navigation(tab_id, request.id, title, visited_at);
            if let Some(text) = editing {
                let _ = self.address_bar.set_text(text);
            }
            return result;
        }
        let site = web_page.then(|| site_address(&url)).flatten();
        let shown = site.unwrap_or_else(|| bounded_text(&url, crate::ime::MAX_TEXT_BYTES));
        tab.navigation.begin(shown);
        tab.navigation
            .complete(bounded_text(title, MAX_HISTORY_TITLE_BYTES));
        tab.failed_navigation = None;
        tab.new_page_after = None;
        tab.shows_unrecorded_page = true;
        if self.active_tab_id == Some(tab_id) && !self.address_bar.is_being_edited() {
            self.refresh_address_bar();
        }
        Ok(NavigationEventResult::Applied)
    }

    pub fn fail_navigation(
        &mut self,
        tab_id: TabId,
        navigation_id: NavigationId,
        message: &str,
    ) -> Result<NavigationEventResult, BrowserStateError> {
        let tab = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == tab_id)
            .ok_or(BrowserStateError::TabNotFound)?;
        let Some(pending) = tab.pending.as_ref() else {
            return Ok(NavigationEventResult::IgnoredStale);
        };
        if pending.request.id != navigation_id {
            return Ok(NavigationEventResult::IgnoredStale);
        }
        // A failed retry keeps the visit kind of the navigation it is
        // retrying. Recording `Reload` here would lose whether the original
        // visit was a new entry or a history traversal.
        if pending.kind != PendingKind::Reload {
            tab.failed_navigation = Some(pending.kind);
        }
        tab.pending = None;
        tab.navigation
            .fail(bounded_text(message, MAX_HISTORY_TITLE_BYTES));
        if self.active_tab_id == Some(tab_id) && !self.address_bar.is_being_edited() {
            self.refresh_address_bar();
        }
        Ok(NavigationEventResult::Applied)
    }

    pub fn add_bookmark(
        &mut self,
        tab_id: TabId,
        now: u64,
    ) -> Result<BookmarkId, BrowserStateError> {
        let (url, title) = {
            let tab = self.tab(tab_id).ok_or(BrowserStateError::TabNotFound)?;
            let url = tab
                .navigation
                .current_url()
                .ok_or(BrowserStateError::HistoryUnavailable)?
                .to_owned();
            (url, tab.navigation.title().to_owned())
        };
        self.bookmarks
            .add_or_update(&url, &title, now)
            .map_err(BrowserStateError::Bookmark)
    }

    pub fn remove_bookmark(&mut self, bookmark_id: BookmarkId) -> Result<(), BrowserStateError> {
        self.bookmarks
            .remove(bookmark_id)
            .map(drop)
            .map_err(BrowserStateError::Bookmark)
    }

    pub fn open_bookmark(
        &mut self,
        tab_id: TabId,
        bookmark_id: BookmarkId,
    ) -> Result<NavigationRequest, BrowserStateError> {
        let url = self
            .bookmarks
            .open_url(bookmark_id)
            .map_err(BrowserStateError::Bookmark)?
            .to_owned();
        self.begin_navigation(
            tab_id,
            url,
            NavigationReason::Bookmark,
            PendingKind::NewEntry,
        )
    }

    pub(crate) fn set_restored_parts(
        tabs: Vec<Tab>,
        active_tab_id: TabId,
        history_namespace_id: u64,
        history_entries: Vec<HistoryEntry>,
        bookmarks: BookmarkStore,
    ) -> Result<Self, BrowserStateError> {
        if tabs.is_empty() || tabs.len() > MAX_TABS || history_entries.len() > MAX_HISTORY_ENTRIES {
            return Err(BrowserStateError::TabLimitReached);
        }
        if !tabs.iter().any(|tab| tab.id == active_tab_id) {
            return Err(BrowserStateError::TabNotFound);
        }
        let mut state = Self {
            next_tab_id: tabs
                .iter()
                .map(|tab| tab.id.0.saturating_add(1))
                .max()
                .unwrap_or(1),
            next_navigation_id: 1,
            history_namespace_id,
            next_history_id: history_entries
                .iter()
                .map(|entry| entry.id.0.saturating_add(1))
                .max()
                .unwrap_or(1),
            tabs,
            active_tab_id: Some(active_tab_id),
            history_entries,
            bookmarks,
            address_bar: AddressBar::new(),
        };
        state.validate_history_references()?;
        state.refresh_address_bar();
        Ok(state)
    }

    pub(crate) fn restored_navigation_requests(&mut self) -> Vec<NavigationRequest> {
        let mut requests = Vec::new();
        for tab in &mut self.tabs {
            let Some(url) = tab
                .navigation
                .current_url()
                .filter(|url| *url != "about:blank")
                .map(str::to_owned)
            else {
                continue;
            };
            let id = NavigationId(self.next_navigation_id);
            let Some(next) = self.next_navigation_id.checked_add(1) else {
                break;
            };
            self.next_navigation_id = next;
            tab.navigation.begin(url.clone());
            let request = NavigationRequest {
                id,
                tab_id: tab.id,
                url,
                reason: NavigationReason::Restore,
            };
            tab.pending = Some(PendingNavigation {
                request: request.clone(),
                kind: PendingKind::Reload,
            });
            requests.push(request);
        }
        requests
    }

    fn begin_navigation(
        &mut self,
        tab_id: TabId,
        url: String,
        reason: NavigationReason,
        kind: PendingKind,
    ) -> Result<NavigationRequest, BrowserStateError> {
        let id = NavigationId(self.next_navigation_id);
        self.next_navigation_id = self
            .next_navigation_id
            .checked_add(1)
            .ok_or(BrowserStateError::IdsExhausted)?;
        let request = NavigationRequest {
            id,
            tab_id,
            url: url.clone(),
            reason,
        };
        let tab = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == tab_id)
            .ok_or(BrowserStateError::TabNotFound)?;
        // A link is followed from the page on the screen, not from the toolbar.
        tab.new_page_after = match kind {
            PendingKind::NewEntry if reason != NavigationReason::Content => tab.unopened_target(),
            PendingKind::Reload => tab.new_page_after,
            _ => None,
        };
        let retains_failed_kind = kind == PendingKind::Reload;
        tab.navigation.begin(url);
        tab.pending = Some(PendingNavigation {
            request: request.clone(),
            kind,
        });
        if !retains_failed_kind {
            tab.failed_navigation = None;
        }
        if self.active_tab_id == Some(tab_id) {
            self.address_bar
                .set_committed_text(request.url.clone())
                .expect("normalized URL fits the address entry");
        }
        Ok(request)
    }

    fn refresh_address_bar(&mut self) {
        if let Some(tab) = self.active_tab() {
            let value = tab.navigation.display_url().unwrap_or_default();
            let _ = self.address_bar.set_committed_text(value.to_owned());
        } else {
            let _ = self.address_bar.set_committed_text("");
        }
    }

    fn record_history_entry(
        next_history_id: &mut u64,
        history_entries: &mut Vec<HistoryEntry>,
        tab: &mut Tab,
        url: String,
        title: &str,
        visited_at: u64,
    ) -> Result<(), BrowserStateError> {
        if let Some(position) = tab.new_page_position() {
            tab.history_ids.truncate(position + 1);
        } else {
            tab.history_ids.clear();
        }
        let id = HistoryEntryId(*next_history_id);
        *next_history_id = next_history_id
            .checked_add(1)
            .ok_or(BrowserStateError::IdsExhausted)?;
        history_entries.push(HistoryEntry {
            id,
            url,
            title: bounded_text(title, MAX_HISTORY_TITLE_BYTES),
            visited_at,
        });
        tab.history_ids.push(id);
        if tab.history_ids.len() > MAX_TAB_HISTORY_ENTRIES {
            tab.history_ids.remove(0);
        }
        tab.history_cursor = Some(tab.history_ids.len() - 1);
        Ok(())
    }

    fn remove_history_reference(&mut self, id: HistoryEntryId) {
        for tab in &mut self.tabs {
            if let Some(index) = tab.history_ids.iter().position(|entry_id| *entry_id == id) {
                tab.history_ids.remove(index);
                tab.history_cursor = match tab.history_cursor {
                    Some(cursor) if index < cursor => Some(cursor - 1),
                    Some(cursor) if index == cursor && !tab.history_ids.is_empty() => {
                        Some(cursor.min(tab.history_ids.len() - 1))
                    }
                    Some(_) => None,
                    None => None,
                };
            }
        }
    }

    fn validate_history_references(&mut self) -> Result<(), BrowserStateError> {
        let available = self
            .history_entries
            .iter()
            .map(|entry| entry.id)
            .collect::<std::collections::HashSet<_>>();
        for tab in &mut self.tabs {
            if tab.history_ids.iter().any(|id| !available.contains(id)) {
                return Err(BrowserStateError::HistoryUnavailable);
            }
            if tab
                .history_cursor
                .is_some_and(|cursor| cursor >= tab.history_ids.len())
            {
                return Err(BrowserStateError::HistoryUnavailable);
            }
        }
        Ok(())
    }
}

impl Default for BrowserState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod traversal_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::navigation::NavigationPhase;

    fn complete(state: &mut BrowserState, request: NavigationRequest, title: &str, now: u64) {
        assert_eq!(
            state
                .complete_navigation(request.tab_id, request.id, title, now)
                .unwrap(),
            NavigationEventResult::Applied
        );
    }

    #[test]
    fn tabs_are_created_selected_closed_and_kept_isolated() {
        let mut browser = BrowserState::new();
        let first = browser.active_tab_id().unwrap();
        let request = browser.navigate(first, "one.example").unwrap();
        complete(&mut browser, request, "One", 1);
        let second = browser.new_tab().unwrap();
        assert_eq!(browser.active_tab_id(), Some(second));
        assert_eq!(
            browser.tab(second).unwrap().navigation().current_url(),
            Some("about:blank")
        );
        assert!(!browser.tab(second).unwrap().can_go_back());
        browser.select_tab(first).unwrap();
        assert_eq!(browser.address_bar().text(), "https://one.example/");
        let active = browser.close_tab(first).unwrap();
        assert_eq!(active, second);
        assert_eq!(browser.tabs().len(), 1);
    }

    #[test]
    fn navigation_redirect_back_forward_reload_and_failure_are_typed() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let first = browser.navigate(tab, "one.example").unwrap();
        assert!(browser.tab(tab).unwrap().is_loading());
        browser
            .redirect(tab, first.id, "https://www.one.example/")
            .unwrap();
        complete(&mut browser, first, "One", 10);
        let second = browser.navigate(tab, "two.example").unwrap();
        complete(&mut browser, second, "Two", 20);
        assert!(browser.can_go_back(tab));
        let back = browser.go_back(tab).unwrap();
        assert_eq!(back.reason, NavigationReason::Back);
        complete(&mut browser, back, "One", 30);
        assert!(browser.can_go_forward(tab));
        let forward = browser.go_forward(tab).unwrap();
        complete(&mut browser, forward, "Two", 40);
        let reload = browser.reload(tab).unwrap();
        assert_eq!(reload.reason, NavigationReason::Reload);
        complete(&mut browser, reload, "Two refreshed", 50);
        let failed = browser.navigate(tab, "broken.example").unwrap();
        browser.fail_navigation(tab, failed.id, "offline").unwrap();
        assert!(matches!(
            browser.tab(tab).unwrap().navigation().phase(),
            NavigationPhase::Failed { .. }
        ));
        assert_eq!(browser.history().len(), 2);
    }

    #[test]
    fn new_visit_after_back_drops_forward_history_and_keeps_back_on_previous() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();

        let first = browser.navigate(tab, "one.example").unwrap();
        complete(&mut browser, first, "One", 1);
        let first_id = browser.history()[0].id;
        let second = browser.navigate(tab, "two.example").unwrap();
        complete(&mut browser, second, "Two", 2);
        let second_id = browser.history()[1].id;

        // Back lands on A and leaves B as a forward target.
        let back = browser.go_back(tab).unwrap();
        assert_eq!(back.url, "https://one.example/");
        complete(&mut browser, back, "One", 3);
        assert!(browser.can_go_forward(tab));
        assert_eq!(
            browser.tab(tab).unwrap().history_ids,
            vec![first_id, second_id]
        );

        // A new visit from that position drops the forward branch: C becomes
        // current, Back points at A, and Forward is no longer available.
        let third = browser.navigate(tab, "three.example").unwrap();
        complete(&mut browser, third, "Three", 4);

        let tab_state = browser.tab(tab).unwrap();
        assert_eq!(tab_state.history_ids.len(), 2);
        assert_eq!(tab_state.history_ids[0], first_id);
        let third_id = tab_state.history_ids[1];
        assert_ne!(third_id, second_id);
        assert_eq!(tab_state.history_cursor, Some(1));
        assert!(!browser.can_go_forward(tab));
        assert!(browser.can_go_back(tab));
        assert_eq!(
            browser.tab(tab).unwrap().navigation().current_url(),
            Some("https://three.example/")
        );

        let back_again = browser.go_back(tab).unwrap();
        assert_eq!(back_again.url, "https://one.example/");
    }

    #[test]
    fn reloading_a_failed_navigation_retries_the_displayed_request_url() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let working = browser.navigate(tab, "working.example").unwrap();
        complete(&mut browser, working, "Working", 1);

        let failed = browser.navigate(tab, "broken.example").unwrap();
        browser.fail_navigation(tab, failed.id, "offline").unwrap();
        assert_eq!(
            browser.address_bar().committed_text(),
            "https://broken.example/"
        );

        let retry = browser.reload(tab).unwrap();
        assert_eq!(retry.url, "https://broken.example/");
        assert_eq!(retry.reason, NavigationReason::Reload);
    }

    #[test]
    fn foreground_completion_preserves_an_address_being_edited() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let visit = browser.navigate(tab, "one.example").unwrap();
        browser.address_bar_mut().focus();
        browser.address_bar_mut().set_text("editing").unwrap();
        assert_eq!(
            browser
                .complete_navigation(tab, visit.id, "One", 1)
                .unwrap(),
            NavigationEventResult::Applied
        );
        assert!(browser.address_bar().is_focused());
        assert_eq!(browser.address_bar().text(), "editing");
        assert_eq!(
            browser.tab(tab).unwrap().navigation().current_url(),
            Some("https://one.example/")
        );
    }

    #[test]
    fn foreground_redirect_preserves_an_address_being_edited() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let visit = browser.navigate(tab, "one.example").unwrap();
        browser.address_bar_mut().focus();
        browser.address_bar_mut().set_text("editing").unwrap();
        browser
            .redirect(tab, visit.id, "https://www.one.example/")
            .unwrap();
        assert!(browser.address_bar().is_focused());
        assert_eq!(browser.address_bar().text(), "editing");
        assert_eq!(
            browser.tab(tab).unwrap().navigation().requested_url(),
            Some("https://www.one.example/")
        );
    }

    #[test]
    fn foreground_failure_preserves_an_address_being_edited() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let visit = browser.navigate(tab, "broken.example").unwrap();
        browser.address_bar_mut().focus();
        browser.address_bar_mut().set_text("editing").unwrap();
        browser.fail_navigation(tab, visit.id, "offline").unwrap();
        assert!(browser.address_bar().is_focused());
        assert_eq!(browser.address_bar().text(), "editing");
        assert!(matches!(
            browser.tab(tab).unwrap().navigation().phase(),
            NavigationPhase::Failed { .. }
        ));
    }

    #[test]
    fn focused_but_unedited_address_follows_foreground_redirect_and_completion() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let visit = browser.navigate(tab, "one.example").unwrap();
        browser.address_bar_mut().focus();
        browser
            .redirect(tab, visit.id, "https://www.one.example/")
            .unwrap();
        assert_eq!(browser.address_bar().text(), "https://www.one.example/");
        browser
            .complete_navigation(tab, visit.id, "One", 1)
            .unwrap();
        assert_eq!(browser.address_bar().text(), "https://www.one.example/");
        assert!(browser.address_bar().is_focused());
    }

    #[test]
    fn blurring_after_an_edit_commits_the_final_url() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let visit = browser.navigate(tab, "one.example").unwrap();
        browser.address_bar_mut().focus();
        browser.address_bar_mut().set_text("editing").unwrap();
        browser
            .redirect(tab, visit.id, "https://www.one.example/")
            .unwrap();
        assert!(browser.address_bar().is_focused());
        assert_eq!(browser.address_bar().text(), "editing");

        browser.blur_address_bar();
        assert!(!browser.address_bar().is_focused());
        assert_eq!(browser.address_bar().text(), "https://www.one.example/");
    }

    #[test]
    fn foreground_completion_refreshes_the_address_bar_when_not_editing() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let visit = browser.navigate(tab, "one.example").unwrap();
        browser
            .complete_navigation(tab, visit.id, "One", 1)
            .unwrap();
        assert!(!browser.address_bar().is_focused());
        assert_eq!(browser.address_bar().text(), "https://one.example/");
    }

    #[test]
    fn reloading_a_failed_new_visit_records_it_without_losing_history() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let first = browser.navigate(tab, "one.example").unwrap();
        complete(&mut browser, first, "One", 1);
        let first_entry = browser.history()[0].clone();

        let failed = browser.navigate(tab, "two.example").unwrap();
        browser.fail_navigation(tab, failed.id, "offline").unwrap();

        let retry = browser.reload(tab).unwrap();
        complete(&mut browser, retry, "Two", 2);

        assert_eq!(browser.history().len(), 2);
        assert_eq!(browser.history()[0], first_entry);
        assert_eq!(browser.history()[1].url, "https://two.example/");
        assert_eq!(browser.history()[1].title, "Two");
        assert!(browser.can_go_back(tab));
        let back = browser.go_back(tab).unwrap();
        assert_eq!(back.url, "https://one.example/");
    }

    #[test]
    fn retrying_a_failed_first_visit_records_it_before_the_next_page() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();

        let failed = browser.navigate(tab, "first.example").unwrap();
        browser.fail_navigation(tab, failed.id, "offline").unwrap();
        assert!(browser.history().is_empty());

        let retry = browser.reload(tab).unwrap();
        complete(&mut browser, retry, "First", 1);
        assert_eq!(browser.history().len(), 1);
        assert_eq!(browser.history()[0].url, "https://first.example/");

        let next = browser.navigate(tab, "second.example").unwrap();
        complete(&mut browser, next, "Second", 2);
        assert_eq!(browser.history().len(), 2);

        let back = browser.go_back(tab).unwrap();
        assert_eq!(back.url, "https://first.example/");
    }

    #[test]
    fn retrying_a_failed_visit_that_fails_again_keeps_the_new_entry_kind() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let first = browser.navigate(tab, "one.example").unwrap();
        complete(&mut browser, first, "One", 1);
        let first_entry = browser.history()[0].clone();

        let failed = browser.navigate(tab, "two.example").unwrap();
        browser.fail_navigation(tab, failed.id, "offline").unwrap();

        let retry = browser.reload(tab).unwrap();
        browser
            .fail_navigation(tab, retry.id, "offline again")
            .unwrap();

        let retry_again = browser.reload(tab).unwrap();
        complete(&mut browser, retry_again, "Two", 2);

        assert_eq!(browser.history().len(), 2);
        assert_eq!(browser.history()[0], first_entry);
        assert_eq!(browser.history()[1].url, "https://two.example/");
        assert_eq!(browser.history()[1].title, "Two");
        assert!(browser.can_go_back(tab));
        let back = browser.go_back(tab).unwrap();
        assert_eq!(back.url, "https://one.example/");
    }

    #[test]
    fn cancelling_a_failed_retry_keeps_a_later_reload_in_place() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let first = browser.navigate(tab, "one.example").unwrap();
        complete(&mut browser, first, "One", 1);

        let failed = browser.navigate(tab, "two.example").unwrap();
        browser.fail_navigation(tab, failed.id, "offline").unwrap();

        let retry = browser.reload(tab).unwrap();
        let stop = browser.stop(tab).unwrap().expect("retry is pending");
        assert_eq!(stop.navigation_id, retry.id);
        assert_eq!(
            browser.tab(tab).unwrap().navigation().current_url(),
            Some("https://one.example/")
        );

        let reload = browser.reload(tab).unwrap();
        complete(&mut browser, reload, "One refreshed", 2);

        assert_eq!(browser.history().len(), 1);
        assert_eq!(browser.history()[0].url, "https://one.example/");
        assert_eq!(browser.history()[0].title, "One refreshed");
        assert!(!browser.can_go_back(tab));
    }

    #[test]
    fn redirected_reload_updates_the_current_entry_and_preserves_forward() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let first = browser.navigate(tab, "one.example").unwrap();
        complete(&mut browser, first, "One", 1);
        let second = browser.navigate(tab, "two.example").unwrap();
        complete(&mut browser, second, "Two", 2);
        let third = browser.navigate(tab, "three.example").unwrap();
        complete(&mut browser, third, "Three", 3);

        let back = browser.go_back(tab).unwrap();
        complete(&mut browser, back, "Two", 4);
        assert!(browser.can_go_forward(tab));
        let third_id = browser.tab(tab).unwrap().history_ids[2];

        let reload = browser.reload(tab).unwrap();
        browser
            .redirect(tab, reload.id, "https://two.example/moved")
            .unwrap();
        complete(&mut browser, reload, "Two moved", 5);

        assert_eq!(browser.history().len(), 3);
        assert!(browser.can_go_forward(tab));
        let middle_id = browser.tab(tab).unwrap().history_ids[1];
        assert_eq!(
            browser
                .history()
                .iter()
                .find(|entry| entry.id == middle_id)
                .unwrap()
                .url,
            "https://two.example/moved"
        );
        let forward = browser.go_forward(tab).unwrap();
        assert_eq!(forward.url, "https://three.example/");
        assert_eq!(
            browser
                .history()
                .iter()
                .find(|entry| entry.id == third_id)
                .unwrap()
                .title,
            "Three"
        );
    }

    #[test]
    fn history_eviction_keeps_a_pending_back_on_the_original_entry() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();

        let first = browser.navigate(tab, "one.example").unwrap();
        complete(&mut browser, first, "One", 1);
        let second = browser.navigate(tab, "two.example").unwrap();
        complete(&mut browser, second, "Two", 2);
        let third = browser.navigate(tab, "three.example").unwrap();
        complete(&mut browser, third, "Three", 3);

        let middle_id = browser.tab(tab).unwrap().history_ids[1];
        let third_id = browser.tab(tab).unwrap().history_ids[2];
        let pending_back = browser.go_back(tab).unwrap();

        // Fill the shared history from another tab until the oldest entry is
        // evicted exactly once.
        let other = browser.new_tab().unwrap();
        for index in 0..(MAX_HISTORY_ENTRIES - 3 + 1) {
            let request = browser
                .navigate(other, &format!("other-{index}.example"))
                .unwrap();
            complete(&mut browser, request, "Other", index as u64 + 10);
        }
        assert_eq!(browser.history().len(), MAX_HISTORY_ENTRIES);

        // Completing the pending Back still lands on the middle entry, even
        // though the front entry was removed underneath it.
        complete(&mut browser, pending_back, "Two revisited", 9999);
        let tab = browser.tab(tab).unwrap();
        assert_eq!(tab.history_ids, vec![middle_id, third_id]);
        assert_eq!(tab.history_cursor, Some(0));
        assert!(!browser.can_go_back(tab.id));
        assert!(browser.can_go_forward(tab.id));

        let forward = browser.go_forward(tab.id).unwrap();
        assert_eq!(forward.url, "https://three.example/");
        assert_eq!(
            browser
                .history()
                .iter()
                .find(|entry| entry.id == third_id)
                .unwrap()
                .title,
            "Three"
        );
    }

    #[test]
    fn completions_from_old_requests_are_ignored() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let stale = browser.navigate(tab, "old.example").unwrap();
        let active = browser.navigate(tab, "new.example").unwrap();
        assert_eq!(
            browser
                .complete_navigation(tab, stale.id, "Old", 1)
                .unwrap(),
            NavigationEventResult::IgnoredStale
        );
        complete(&mut browser, active, "New", 2);
        assert_eq!(browser.history().len(), 1);
        assert_eq!(browser.history()[0].url, "https://new.example/");
    }

    #[test]
    fn content_navigation_to_https_adds_history_and_updates_the_address_bar() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let first = browser.navigate(tab, "https://one.example/").unwrap();
        browser
            .complete_navigation(tab, first.id, "One", 1)
            .unwrap();
        assert_eq!(
            browser
                .content_navigated(tab, "https://two.example/next", "Two", 2)
                .unwrap(),
            NavigationEventResult::Applied
        );
        assert_eq!(browser.address_bar().text(), "https://two.example/next");
        assert_eq!(browser.history().last().unwrap().title, "Two");
        assert!(browser.can_go_back(tab));
        // A repeated report of the shown URL is ignored.
        assert_eq!(
            browser
                .content_navigated(tab, "https://two.example/next", "Two", 3)
                .unwrap(),
            NavigationEventResult::IgnoredStale
        );
        assert_eq!(browser.history().len(), 2);
    }

    /// A tab showing a completed visit to `https://bank.example/`.
    fn browser_on_a_known_site() -> (BrowserState, TabId) {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let visit = browser.navigate(tab, "https://bank.example/").unwrap();
        complete(&mut browser, visit, "Bank", 1);
        (browser, tab)
    }

    #[test]
    fn a_link_with_sign_in_details_shows_and_records_the_site_it_opened() {
        let (mut browser, tab) = browser_on_a_known_site();
        let link = concat!("https://", "bank.example:secret", "@other.example/login");
        assert_eq!(
            browser.content_navigated(tab, link, "Sign in", 2).unwrap(),
            NavigationEventResult::Applied
        );
        assert_eq!(browser.address_bar().text(), "https://other.example/login");
        let shown = browser.active_tab().unwrap().navigation();
        assert_eq!(shown.current_url(), Some("https://other.example/login"));
        assert_eq!(shown.title(), "Sign in");
        assert_eq!(
            browser.history().last().unwrap().url,
            "https://other.example/login"
        );
        // The engine reports the same page again with the details in place.
        assert_eq!(
            browser.content_navigated(tab, link, "Sign in", 3).unwrap(),
            NavigationEventResult::IgnoredStale
        );
        assert_eq!(browser.history().len(), 2);
    }

    #[test]
    fn sign_in_details_reach_neither_the_screen_nor_the_history_nor_the_log() {
        for (link, address) in [
            (
                concat!("https://", "someone:secret", "@other.example/login?next=1"),
                "https://other.example/login?next=1",
            ),
            ("http://someone@other.example/", "http://other.example/"),
            ("https://:secret@other.example/", "https://other.example/"),
            (
                "ftp://someone:secret@other.example/",
                "ftp://other.example/",
            ),
        ] {
            let (mut browser, tab) = browser_on_a_known_site();
            assert_eq!(
                browser.content_navigated(tab, link, "Page", 2).unwrap(),
                NavigationEventResult::Applied
            );
            assert_eq!(browser.address_bar().text(), address);
            let shown = browser.active_tab().unwrap().navigation();
            assert_eq!(shown.current_url(), Some(address));
            assert_eq!(
                address_log_line("opened url=", link),
                format!("opened url={address}\r\n")
            );
            let everything = format!("{browser:?}");
            for detail in ["someone", "secret"] {
                assert!(!everything.contains(detail), "{link}: {detail}");
            }
        }
    }

    #[test]
    fn a_logged_address_is_cut_after_its_sign_in_details_are_removed() {
        let long = "a".repeat(MAX_LOGGED_ADDRESS_BYTES);
        let link = format!(
            concat!("https://", "someone:{long}", "@other.example/{long}"),
            long = long
        );
        let line = address_log_line("url=", &link);
        assert!(line.starts_with("url=https://other.example/aaa"), "{line}");
        assert_eq!(line.len(), "url=\r\n".len() + MAX_LOGGED_ADDRESS_BYTES);
        // Other addresses are logged as they are.
        for url in [
            "https://other.example/a@b",
            "about:blank",
            "data:text/html,<p>a b",
        ] {
            assert_eq!(address_log_line("", url), format!("{url}\r\n"));
        }
    }

    #[test]
    fn reloading_a_link_too_long_to_keep_leaves_the_previous_visit_alone() {
        let (mut browser, tab) = browser_on_a_known_site();
        let long = "a".repeat(crate::ime::MAX_TEXT_BYTES);
        browser
            .content_navigated(tab, &format!("https://other.example/{long}"), "Long", 2)
            .unwrap();
        // Only the site is known, so that is what a reload opens.
        let failed = browser.reload(tab).unwrap();
        assert_eq!(failed.url, "https://other.example/");
        browser.fail_navigation(tab, failed.id, "offline").unwrap();
        let reload = browser.reload(tab).unwrap();
        complete(&mut browser, reload, "Other", 3);
        let urls: Vec<_> = browser.history().iter().map(|e| e.url.as_str()).collect();
        assert_eq!(urls, ["https://bank.example/", "https://other.example/"]);
        assert_eq!(browser.history()[0].title, "Bank");
        let back = browser.go_back(tab).unwrap();
        assert_eq!(back.url, "https://bank.example/");
        complete(&mut browser, back, "Bank", 4);

        // From now on a reload updates the visit it belongs to.
        let forward = browser.go_forward(tab).unwrap();
        complete(&mut browser, forward, "Other", 5);
        let reload = browser.reload(tab).unwrap();
        complete(&mut browser, reload, "Other, renamed", 6);
        assert_eq!(browser.history().len(), 2);
        assert_eq!(browser.history()[1].title, "Other, renamed");
    }

    #[test]
    fn a_link_too_long_to_keep_shows_its_site_instead_of_the_previous_one() {
        let (mut browser, tab) = browser_on_a_known_site();
        let long = "a".repeat(crate::ime::MAX_TEXT_BYTES);
        for site in ["https://other.example/", "http://third.example:8080/"] {
            assert_eq!(
                browser
                    .content_navigated(tab, &format!("{site}{long}"), "Long", 2)
                    .unwrap(),
                NavigationEventResult::Applied
            );
            assert_eq!(browser.address_bar().text(), site);
            assert_eq!(browser.active_tab().unwrap().navigation().title(), "Long");
        }
        assert_eq!(browser.history().len(), 1, "only whole addresses are kept");

        // Not even the site fits.
        browser
            .content_navigated(tab, &format!("https://{long}.example/"), "Host", 3)
            .unwrap();
        let shown = browser.address_bar().text();
        assert!(shown.starts_with("https://aaa"), "{shown}");
        assert_eq!(browser.history().len(), 1);
    }

    #[test]
    fn the_front_page_of_a_site_is_a_visit_after_a_link_too_long_to_keep() {
        let (mut browser, tab) = browser_on_a_known_site();
        let long = "a".repeat(crate::ime::MAX_TEXT_BYTES);
        let front = "https://other.example/";
        browser
            .content_navigated(tab, &format!("{front}{long}"), "Long", 2)
            .unwrap();
        assert_eq!(browser.address_bar().text(), front);
        // The long page was shown by the same address, but it was another page.
        assert_eq!(
            browser.content_navigated(tab, front, "Front", 3).unwrap(),
            NavigationEventResult::Applied
        );
        assert_eq!(browser.active_tab().unwrap().navigation().title(), "Front");
        let urls: Vec<_> = browser.history().iter().map(|e| e.url.as_str()).collect();
        assert_eq!(urls, ["https://bank.example/", front]);
        assert_eq!(
            browser.content_navigated(tab, front, "Front", 4).unwrap(),
            NavigationEventResult::IgnoredStale
        );
        assert_eq!(browser.history().len(), 2);
    }

    #[test]
    fn a_front_page_that_failed_to_open_is_no_visit_after_a_link_too_long_to_keep() {
        let (mut browser, tab) = browser_on_a_known_site();
        let long = "a".repeat(crate::ime::MAX_TEXT_BYTES);
        let front = "https://other.example/";
        browser
            .content_navigated(tab, &format!("{front}{long}"), "Long", 2)
            .unwrap();
        let failed = browser.navigate(tab, front).unwrap();
        browser.fail_navigation(tab, failed.id, "offline").unwrap();
        // The engine names the page that did not open.
        assert_eq!(
            browser.content_navigated(tab, front, "", 3).unwrap(),
            NavigationEventResult::IgnoredStale
        );
        assert_eq!(browser.history().len(), 1);
    }

    #[test]
    fn a_redirect_with_sign_in_details_is_followed_without_them() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let visit = browser.navigate(tab, "https://one.example/").unwrap();
        assert_eq!(
            browser
                .redirect(
                    tab,
                    visit.id,
                    concat!("https://", "user:secret", "@two.example/")
                )
                .unwrap(),
            NavigationEventResult::Applied
        );
        complete(&mut browser, visit, "Two", 1);
        assert_eq!(browser.address_bar().text(), "https://two.example/");
        assert_eq!(browser.history()[0].url, "https://two.example/");
        // Typing such an address is still refused.
        assert!(browser
            .navigate(tab, concat!("https://", "user:secret", "@two.example/"))
            .is_err());
    }

    #[test]
    fn content_navigation_defers_to_a_pending_albert_navigation() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        browser.navigate(tab, "https://one.example/").unwrap();
        assert_eq!(
            browser
                .content_navigated(tab, "https://one.example/", "One", 1)
                .unwrap(),
            NavigationEventResult::IgnoredStale
        );
        assert!(browser.history().is_empty());
    }

    #[test]
    fn non_http_content_is_shown_but_not_recorded() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        assert_eq!(
            browser
                .content_navigated(tab, "data:text/html,hi", "Fixture", 1)
                .unwrap(),
            NavigationEventResult::Applied
        );
        assert_eq!(browser.address_bar().text(), "data:text/html,hi");
        assert_eq!(
            browser.active_tab().unwrap().navigation().title(),
            "Fixture"
        );
        assert!(browser.history().is_empty());
    }

    #[test]
    fn content_navigation_does_not_overwrite_an_address_being_edited() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        browser.address_bar_mut().focus();
        browser.address_bar_mut().set_text("typing").unwrap();
        browser
            .content_navigated(tab, "data:text/html,x", "X", 1)
            .unwrap();
        assert_eq!(browser.address_bar().text(), "typing");
        browser
            .content_navigated(tab, "https://link.example/", "Link", 2)
            .unwrap();
        assert_eq!(browser.address_bar().text(), "typing");
        assert!(browser.address_bar().is_focused());
    }

    #[test]
    fn background_navigation_completes_without_disturbing_foreground_address_editing() {
        let mut browser = BrowserState::new();
        let first = browser.active_tab_id().unwrap();

        let first_visit = browser.navigate(first, "one.example").unwrap();
        complete(&mut browser, first_visit, "One", 1);

        let second = browser.new_tab().unwrap();
        let second_visit = browser.navigate(second, "two.example").unwrap();
        complete(&mut browser, second_visit, "Two", 2);

        // Start the background tab's second navigation, then switch to
        // address editing in the foreground tab before it completes.
        let background = browser.navigate(first, "three.example").unwrap();
        browser.address_bar_mut().focus();
        browser
            .address_bar_mut()
            .set_text("typing.example/path")
            .unwrap();

        assert_eq!(
            browser
                .complete_navigation(first, background.id, "Three", 3)
                .unwrap(),
            NavigationEventResult::Applied
        );

        // The foreground tab, its in-progress edit, and its history cursor are
        // all preserved while the background navigation completes.
        assert_eq!(browser.active_tab_id(), Some(second));
        assert!(browser.address_bar().is_focused());
        assert_eq!(browser.address_bar().text(), "typing.example/path");
        assert_eq!(browser.tab(second).unwrap().history_cursor, Some(0));
        assert_eq!(browser.tab(second).unwrap().history_ids.len(), 1);
        assert!(!browser.can_go_back(second));

        // Returning to the background tab shows its completed URL, and back
        // points at that tab's previous entry.
        browser.select_tab(first).unwrap();
        assert_eq!(browser.address_bar().text(), "https://three.example/");
        assert!(browser.can_go_back(first));
        let back = browser.go_back(first).unwrap();
        assert_eq!(back.reason, NavigationReason::Back);
        assert_eq!(back.url, "https://one.example/");
    }

    #[test]
    fn address_bar_submission_moves_focus_to_the_page() {
        let mut browser = BrowserState::new();
        browser.address_bar_mut().focus();
        browser.address_bar_mut().set_text("javascript:x").unwrap();
        assert!(browser.submit_address_bar().is_err());
        assert!(browser.address_bar().is_focused());
        browser.address_bar_mut().set_text("example.net").unwrap();
        browser.submit_address_bar().unwrap();
        assert!(!browser.address_bar().is_focused());
    }

    #[test]
    fn address_bar_submission_returns_a_navigation_request() {
        let mut browser = BrowserState::new();
        browser
            .address_bar_mut()
            .set_text("example.net/path")
            .unwrap();
        let request = browser.submit_address_bar().unwrap();
        assert_eq!(request.url, "https://example.net/path");
        assert_eq!(request.reason, NavigationReason::AddressBar);
        assert_eq!(
            browser
                .tab(request.tab_id)
                .unwrap()
                .navigation()
                .requested_url(),
            Some(request.url.as_str())
        );
    }

    #[test]
    fn closing_the_last_tab_opens_a_blank_tab() {
        let mut browser = BrowserState::new();
        let old = browser.active_tab_id().unwrap();
        let new = browser.close_tab(old).unwrap();
        assert_ne!(new, old);
        assert_eq!(browser.tabs().len(), 1);
        assert_eq!(
            browser.tab(new).unwrap().navigation().current_url(),
            Some("about:blank")
        );
    }

    #[test]
    fn bookmark_opening_hands_back_a_typed_navigation_request() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let request = browser.navigate(tab, "bookmark.example").unwrap();
        complete(&mut browser, request, "Bookmark", 1);
        let bookmark = browser.add_bookmark(tab, 2).unwrap();
        let open = browser.open_bookmark(tab, bookmark).unwrap();
        assert_eq!(open.reason, NavigationReason::Bookmark);
        assert_eq!(open.url, "https://bookmark.example/");
    }

    #[test]
    fn reloading_a_display_only_url_keeps_history_ids_urls_and_traversal() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();

        let first = browser.navigate(tab, "one.example").unwrap();
        complete(&mut browser, first, "One", 1);
        let second = browser.navigate(tab, "two.example").unwrap();
        complete(&mut browser, second, "Two", 2);
        let first_id = browser.history()[0].id;
        let second_id = browser.history()[1].id;

        assert_eq!(
            browser
                .content_navigated(tab, "about:blank", "Blank", 3)
                .unwrap(),
            NavigationEventResult::Applied
        );

        let reload = browser.reload(tab).unwrap();
        complete(&mut browser, reload, "Blank", 4);

        assert_eq!(browser.history().len(), 2);
        assert_eq!(browser.history()[0].id, first_id);
        assert_eq!(browser.history()[0].url, "https://one.example/");
        assert_eq!(browser.history()[1].id, second_id);
        assert_eq!(browser.history()[1].url, "https://two.example/");
        assert_eq!(browser.tab(tab).unwrap().history_cursor, Some(1));
        assert!(browser.can_go_back(tab));

        let back = browser.go_back(tab).unwrap();
        assert_eq!(back.url, "https://two.example/");
    }

    #[test]
    fn a_failed_visit_is_discarded_when_a_display_only_url_is_reloaded() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();

        let first = browser.navigate(tab, "one.example").unwrap();
        complete(&mut browser, first, "One", 1);
        let first_id = browser.history()[0].id;

        let failed = browser.navigate(tab, "two.example").unwrap();
        browser.fail_navigation(tab, failed.id, "offline").unwrap();

        assert_eq!(
            browser
                .content_navigated(tab, "about:blank", "Blank", 2)
                .unwrap(),
            NavigationEventResult::Applied
        );

        let reload = browser.reload(tab).unwrap();
        complete(&mut browser, reload, "Blank", 3);

        assert_eq!(browser.history().len(), 1);
        assert_eq!(browser.history()[0].id, first_id);
        assert_eq!(browser.history()[0].url, "https://one.example/");
        assert_eq!(browser.tab(tab).unwrap().history_cursor, Some(0));
        assert_eq!(
            browser.tab(tab).unwrap().navigation().current_url(),
            Some("about:blank")
        );
        let back = browser.go_back(tab).unwrap();
        assert_eq!(back.url, "https://one.example/");
    }

    #[test]
    fn stopping_a_pending_request_keeps_history_and_ignores_late_completion() {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();

        let first = browser.navigate(tab, "one.example").unwrap();
        complete(&mut browser, first, "One", 1);
        let committed = browser.history()[0].clone();
        assert_eq!(browser.history().len(), 1);

        let pending = browser.navigate(tab, "two.example").unwrap();
        assert!(browser.tab(tab).unwrap().is_loading());

        let stop = browser.stop(tab).unwrap().expect("pending navigation");
        assert_eq!(stop.tab_id, pending.tab_id);
        assert_eq!(stop.navigation_id, pending.id);
        assert!(!browser.tab(tab).unwrap().is_loading());

        assert_eq!(
            browser
                .complete_navigation(tab, pending.id, "Two", 2)
                .unwrap(),
            NavigationEventResult::IgnoredStale
        );
        assert_eq!(browser.history().len(), 1);
        assert_eq!(browser.history()[0], committed);
    }

    #[test]
    fn closing_the_middle_tab_moves_to_the_right_then_to_the_left_remaining_id() {
        let mut browser = BrowserState::new();

        let first = browser.active_tab_id().unwrap();
        let first_visit = browser.navigate(first, "one.example").unwrap();
        complete(&mut browser, first_visit, "One", 1);

        let second = browser.new_tab().unwrap();
        let second_visit = browser.navigate(second, "two.example").unwrap();
        complete(&mut browser, second_visit, "Two", 2);

        let third = browser.new_tab().unwrap();
        let third_visit = browser.navigate(third, "three.example").unwrap();
        complete(&mut browser, third_visit, "Three", 3);

        // Selecting the middle tab and closing it makes the right neighbor
        // foreground and synchronizes the address bar to its URL.
        browser.select_tab(second).unwrap();
        assert_eq!(browser.address_bar().text(), "https://two.example/");
        let after_middle = browser.close_tab(second).unwrap();
        assert_eq!(after_middle, third);
        assert_eq!(browser.active_tab_id(), Some(third));
        assert_eq!(browser.address_bar().text(), "https://three.example/");

        // Closing the rightmost remaining tab moves to the left remaining ID
        // and synchronizes the address bar to its URL.
        let after_right = browser.close_tab(third).unwrap();
        assert_eq!(after_right, first);
        assert_eq!(browser.active_tab_id(), Some(first));
        assert_eq!(browser.address_bar().text(), "https://one.example/");
    }
}
