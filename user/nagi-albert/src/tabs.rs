//! Per-tab browser state and history cursors.

use crate::history::HistoryEntryId;
use crate::navigation::{NavigationRequest, NavigationState};

pub const MAX_TABS: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TabId(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PendingKind {
    NewEntry,
    Traverse(HistoryEntryId),
    Reload,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PendingNavigation {
    pub request: NavigationRequest,
    pub kind: PendingKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tab {
    pub(crate) id: TabId,
    pub(crate) navigation: NavigationState,
    pub(crate) history_ids: Vec<HistoryEntryId>,
    pub(crate) history_cursor: Option<usize>,
    pub(crate) pending: Option<PendingNavigation>,
    pub(crate) failed_navigation: Option<PendingKind>,
    /// The shown page has no visit of its own; the cursor is at the last one.
    pub(crate) shows_unrecorded_page: bool,
    /// The visit a new page that is under way or failed comes after, where it
    /// was asked for during or after a Back or Forward that did not open.
    pub(crate) new_page_after: Option<HistoryEntryId>,
}

impl Tab {
    pub(crate) fn new(id: TabId) -> Self {
        Self {
            id,
            navigation: NavigationState::new(),
            history_ids: Vec::new(),
            history_cursor: None,
            pending: None,
            failed_navigation: None,
            shows_unrecorded_page: false,
            new_page_after: None,
        }
    }

    pub fn id(&self) -> TabId {
        self.id
    }

    pub fn navigation(&self) -> &NavigationState {
        &self.navigation
    }

    pub fn can_go_back(&self) -> bool {
        self.back_target().is_some()
    }

    pub fn can_go_forward(&self) -> bool {
        self.forward_target().is_some()
    }

    /// The visit Back opens.
    pub(crate) fn back_target(&self) -> Option<HistoryEntryId> {
        self.visits_around().0
    }

    /// The visit Forward opens.
    pub(crate) fn forward_target(&self) -> Option<HistoryEntryId> {
        self.visits_around().1
    }

    /// The visits before and after the page the toolbar names. The cursor
    /// moves only when a page has opened, so a Back or Forward that is under
    /// way or failed counts from its target. A new page that failed, and a
    /// page without a visit, come after the visit at the cursor.
    fn visits_around(&self) -> (Option<HistoryEntryId>, Option<HistoryEntryId>) {
        let Some(cursor) = self.new_page_position() else {
            return (None, None);
        };
        let visit = |index: usize| self.history_ids.get(index).copied();
        let kind = self.unopened();
        let pending = self.pending.as_ref().map(|pending| pending.kind);
        let new_page_failed = kind == Some(PendingKind::NewEntry) && pending != kind;
        let at = match kind {
            Some(PendingKind::Traverse(target)) => self.position(target).unwrap_or(cursor),
            _ if new_page_failed || self.shows_unrecorded_page => return (visit(cursor), None),
            _ => cursor,
        };
        (at.checked_sub(1).and_then(visit), visit(at + 1))
    }

    /// The navigation that is under way or, without one, that failed.
    fn unopened(&self) -> Option<PendingKind> {
        match self.pending.as_ref().map(|pending| pending.kind) {
            // A reload of a failed page still belongs to that failure.
            None | Some(PendingKind::Reload) => self.failed_navigation,
            pending => pending,
        }
    }

    fn position(&self, visit: HistoryEntryId) -> Option<usize> {
        self.history_ids.iter().position(|id| *id == visit)
    }

    /// The visit that a page asked for in the toolbar now comes after, where it
    /// is not the one at the cursor.
    pub(crate) fn unopened_target(&self) -> Option<HistoryEntryId> {
        match self.unopened() {
            Some(PendingKind::Traverse(target)) => Some(target),
            _ => self.new_page_after,
        }
    }

    /// Where the visit is that a new page comes after.
    pub(crate) fn new_page_position(&self) -> Option<usize> {
        self.new_page_after
            .and_then(|visit| self.position(visit))
            .or(self.history_cursor)
    }

    pub fn is_loading(&self) -> bool {
        self.navigation.is_loading()
    }

    pub fn pending_request(&self) -> Option<&NavigationRequest> {
        self.pending.as_ref().map(|pending| &pending.request)
    }

    pub(crate) fn restored(
        id: TabId,
        current_url: Option<String>,
        title: String,
        history_ids: Vec<HistoryEntryId>,
        history_cursor: Option<usize>,
    ) -> Self {
        let history_cursor = history_cursor.filter(|cursor| *cursor < history_ids.len());
        let current_url = current_url.filter(|url| !url.is_empty());
        Self {
            id,
            navigation: NavigationState::restore(current_url, title),
            history_ids,
            history_cursor,
            pending: None,
            failed_navigation: None,
            shows_unrecorded_page: false,
            new_page_after: None,
        }
    }
}
