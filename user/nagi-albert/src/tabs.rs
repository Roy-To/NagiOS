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
        }
    }

    pub fn id(&self) -> TabId {
        self.id
    }

    pub fn navigation(&self) -> &NavigationState {
        &self.navigation
    }

    pub fn can_go_back(&self) -> bool {
        self.history_cursor.is_some_and(|cursor| cursor > 0)
    }

    pub fn can_go_forward(&self) -> bool {
        self.forward_index().is_some()
    }

    /// Where Forward goes. A tab without a cursor shows a page older than every
    /// page it still lists, so Forward starts at the first one.
    pub(crate) fn forward_index(&self) -> Option<usize> {
        let index = self.history_cursor.map_or(0, |cursor| cursor + 1);
        (index < self.history_ids.len()).then_some(index)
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
        }
    }
}
