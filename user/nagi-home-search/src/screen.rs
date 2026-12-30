//! Search screen state shared by any surface that shows Search.
//!
//! The screen owns the typed query, the one request it is waiting for, the
//! visible rows and the selection. It never talks to a provider and never opens
//! anything: the host runs the [`SearchQuery`] and dispatches the typed action.

use crate::actions::{ActionAvailability, CapabilityContext, TypedAction};
use crate::localization::{Locale, LocalizationCatalog, MESSAGE_KEYS};
use crate::search::{
    normalize_search_text, CancellationToken, ProviderError, ProviderIssue, ProviderIssueKind,
    SearchCategory, SearchContext, SearchError, SearchQuery, SearchRequestId, SearchResponse,
    SearchResult,
};
use crate::surface;
use nagi_ui::interaction::KeyCode;
use std::ops::Range;

/// One key press, already mapped from the physical key by the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchKey {
    Text(char),
    /// Removes the character before the caret.
    Backspace,
    /// Removes the character after the caret.
    Delete,
    Navigation(KeyCode),
}

/// What the host does after a key press.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SearchKeyAction {
    Ignored,
    Redraw,
    /// Call [`SearchScreen::begin`] for the current text and draw.
    Search,
    /// Dispatch the action of the selected row with the host's own checks.
    Open(TypedAction),
    Close,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchPhase {
    /// Nothing has been searched for the current text.
    Idle,
    Loading,
    Ready,
    Failed,
}

/// Why the selected row could not be opened.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OpenRefusal {
    NothingSelected,
    NoAction,
    NotAvailable(ActionAvailability),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchRow {
    pub result_id: u64,
    pub title: String,
    pub subtitle: Option<String>,
    pub category: SearchCategory,
    pub category_label: String,
    pub match_label: String,
    pub availability_label: Option<String>,
    pub can_open: bool,
    pub selected: bool,
}

/// A provider whose results are missing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchIssue {
    pub message_key: &'static str,
    /// The provider and the message.
    pub text: String,
}

/// One choice in the category strip.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CategoryTab {
    /// `None` shows every category.
    pub category: Option<SearchCategory>,
    /// The name and the number of results.
    pub label: String,
    pub count: usize,
    pub selected: bool,
    /// What the status says while this category is chosen.
    pub(crate) status: String,
}

/// Localized text for one drawing of the screen.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchFrame {
    pub title: String,
    pub query: String,
    /// Where typing changes the query, as a byte offset between two characters.
    pub caret: usize,
    pub placeholder: String,
    pub phase: SearchPhase,
    /// The message the status is made of.
    pub status_key: &'static str,
    pub status: String,
    /// The status says why Enter could not open the selected row.
    pub refused: bool,
    /// Empty while there is nothing to choose between or no room to show it.
    pub categories: Vec<CategoryTab>,
    /// The category strip has the keyboard focus instead of the text field.
    pub categories_focused: bool,
    pub rows: Vec<SearchRow>,
    pub issues: Vec<SearchIssue>,
    /// The keys that do something in this state.
    pub keys: Vec<String>,
}

/// Message key for the choice that shows every category.
pub(crate) const EVERYTHING: &str = "search.category.everything";

pub struct SearchScreen {
    locale: Locale,
    query: String,
    /// A byte offset between two characters of `query`.
    caret: usize,
    category: Option<SearchCategory>,
    categories_focused: bool,
    /// Width and height of the surface the screen is drawn on.
    surface: Option<(u16, u16)>,
    phase: SearchPhase,
    pending: Option<(SearchRequestId, CancellationToken)>,
    results: Vec<SearchResult>,
    issues: Vec<ProviderIssue>,
    selected: Option<usize>,
    /// Message key for an Enter that could not open the selected row.
    refusal: Option<&'static str>,
}

impl SearchScreen {
    pub fn new(locale: Locale) -> Self {
        Self {
            locale,
            query: String::new(),
            caret: 0,
            category: None,
            categories_focused: false,
            surface: None,
            phase: SearchPhase::Idle,
            pending: None,
            results: Vec::new(),
            issues: Vec::new(),
            selected: None,
            refusal: None,
        }
    }

    pub fn phase(&self) -> SearchPhase {
        self.phase
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// Replaces the typed text and puts the caret after it. Rows for the previous
    /// text are removed at once, so Enter can never open a result the current
    /// text did not produce.
    pub fn set_query(&mut self, text: impl Into<String>) {
        let text = text.into();
        if text == self.query {
            return;
        }
        self.caret = text.len();
        self.query = text;
        self.reset(SearchPhase::Idle);
    }

    /// Starts a request for the current text, cancelling the previous one.
    /// Blank text clears the screen and starts nothing.
    pub fn begin(
        &mut self,
        request_id: SearchRequestId,
        context: SearchContext,
        capabilities: CapabilityContext,
    ) -> Option<SearchQuery> {
        self.reset(SearchPhase::Idle);
        let query = SearchQuery::new(
            self.query.clone(),
            request_id,
            context,
            capabilities,
            self.locale,
        );
        if query.normalized_query.is_empty() {
            return None;
        }
        self.pending = Some((request_id, query.cancellation.clone()));
        self.phase = SearchPhase::Loading;
        Some(query)
    }

    /// Applies an outcome only when it belongs to the request being waited for.
    /// Returns whether the screen changed.
    pub fn receive(
        &mut self,
        request_id: SearchRequestId,
        outcome: Result<SearchResponse, SearchError>,
    ) -> bool {
        if self.pending.as_ref().map(|(id, _)| *id) != Some(request_id) {
            return false;
        }
        match outcome {
            Ok(response) if response.request_id != request_id => return false,
            Ok(response) => {
                self.results = response.results;
                self.issues = response.provider_issues;
                self.phase = SearchPhase::Ready;
            }
            // The screen still wanted this answer, so it must not keep loading.
            Err(SearchError::StaleRequest | SearchError::Cancelled) => {
                self.phase = SearchPhase::Failed;
            }
        }
        self.pending = None;
        self.settle_focus();
        true
    }

    #[cfg(all(unix, feature = "linux-product-entry"))]
    pub(crate) fn append_owner_results(
        &mut self,
        results: impl IntoIterator<Item = SearchResult>,
        issues: impl IntoIterator<Item = ProviderIssue>,
    ) {
        if self.phase == SearchPhase::Ready {
            self.results.extend(results);
            self.issues.extend(issues);
            self.settle_focus();
        }
    }

    /// Tells the size the next frame is drawn at. Categories are only offered
    /// where they can be seen, so none are before the first call.
    pub fn set_surface(&mut self, width: u16, height: u16) {
        self.surface = Some((width, height));
        self.settle_focus();
    }

    /// Gives the focus back to the text field once the strip is not shown.
    fn settle_focus(&mut self) {
        if self.categories_focused && self.category_tabs().is_empty() {
            self.categories_focused = false;
        }
    }

    /// `None` shows every category.
    pub fn set_category(&mut self, category: Option<SearchCategory>) {
        if self.category != category {
            self.category = category;
            self.selected = None;
            self.refusal = None;
            // Leaving a category without results can leave nothing to choose.
            self.settle_focus();
        }
    }

    /// The categories to choose between: every one with a result, and the chosen
    /// one even without. Empty when all rows are shown and share one category.
    fn choices(&self) -> Vec<Option<SearchCategory>> {
        if self.results.is_empty() {
            return Vec::new();
        }
        let listed = |category: &SearchCategory| {
            self.category == Some(*category) || self.count(Some(*category)) > 0
        };
        let mut choices = vec![None];
        choices.extend(SearchCategory::ALL.into_iter().filter(listed).map(Some));
        if choices.len() < 3 && self.category.is_none() {
            choices.clear();
        }
        choices
    }

    /// The strip as it is shown: empty where the surface has no room for it.
    fn category_tabs(&self) -> Vec<CategoryTab> {
        let tab = |category: Option<SearchCategory>| {
            let key = category.map_or(EVERYTHING, SearchCategory::localization_key);
            let count = self.count(category);
            CategoryTab {
                category,
                label: format!("{} {count}", self.text(key)),
                count,
                selected: category == self.category,
                status: self.answer_status(category),
            }
        };
        let tabs: Vec<_> = self.choices().into_iter().map(tab).collect();
        let shown = self.surface.is_some_and(|(width, height)| {
            surface::strip_fits(&tabs, &self.status(), width, height)
        });
        if shown {
            tabs
        } else {
            Vec::new()
        }
    }

    fn text(&self, key: &str) -> String {
        LocalizationCatalog.resolve(key, self.locale)
    }

    #[cfg(all(unix, feature = "linux-product-entry"))]
    pub(crate) fn shows_no_results(&self) -> bool {
        self.status_key() == "search.no_results"
    }

    fn status_key(&self) -> &'static str {
        match (self.refusal, self.phase) {
            (Some(refusal), _) => refusal,
            (None, SearchPhase::Idle) => "search.empty_prompt",
            (None, SearchPhase::Loading) => "search.loading",
            (None, SearchPhase::Failed) => "search.error",
            (None, SearchPhase::Ready) if self.count(self.category) == 0 => "search.no_results",
            (None, SearchPhase::Ready) => "search.result_count",
        }
    }

    fn status(&self) -> String {
        if self.refusal.is_none() && self.phase == SearchPhase::Ready {
            self.answer_status(self.category)
        } else {
            self.text(self.status_key())
        }
    }

    /// The status of an answer while `category` is chosen. It says that rows are
    /// filtered even where the strip has no room.
    fn answer_status(&self, category: Option<SearchCategory>) -> String {
        let status = match self.count(category) {
            0 => self.text("search.no_results"),
            count => format!("{count} {}", self.text("search.result_count")),
        };
        let status = match category {
            Some(category) => format!("{}: {status}", self.text(category.localization_key())),
            None => status,
        };
        if self.is_incomplete() {
            // The problem itself may have no room on a low surface.
            format!("{status} {}", self.text("search.incomplete"))
        } else {
            status
        }
    }

    fn count(&self, category: Option<SearchCategory>) -> usize {
        let results = self.results.iter();
        results.filter(|result| shows(category, result)).count()
    }

    /// Moves along the category strip, which stops at both ends.
    fn move_category(&mut self, code: KeyCode) -> SearchKeyAction {
        let choices = self.choices();
        let current = choices.iter().position(|choice| *choice == self.category);
        let current = current.unwrap_or(0);
        let target = match code {
            KeyCode::ArrowLeft => current.saturating_sub(1),
            KeyCode::ArrowRight => current + 1,
            KeyCode::Home => 0,
            _ => choices.len().saturating_sub(1),
        };
        match choices.get(target) {
            Some(&category) if target != current => {
                self.set_category(category);
                SearchKeyAction::Redraw
            }
            _ => SearchKeyAction::Ignored,
        }
    }

    /// Applies one key press. Tab moves the focus between the text field and the
    /// category strip; Shift+Tab does the same, as there are only two. Left,
    /// Right, Home and End move in the one with the focus. Typing changes the
    /// text at the caret from either and removes the rows of the previous text.
    pub fn handle_key(&mut self, key: SearchKey) -> SearchKeyAction {
        let action = self.apply_key(key);
        // The new status may need the room of the strip.
        self.settle_focus();
        action
    }

    fn apply_key(&mut self, key: SearchKey) -> SearchKeyAction {
        match key {
            SearchKey::Text(character) if !character.is_control() => {
                self.edit(self.caret..self.caret, Some(character))
            }
            SearchKey::Backspace => self.edit(self.previous_caret()..self.caret, None),
            SearchKey::Delete => self.edit(self.caret..self.next_caret(), None),
            SearchKey::Navigation(KeyCode::Escape) => SearchKeyAction::Close,
            SearchKey::Navigation(code @ (KeyCode::ArrowDown | KeyCode::ArrowUp)) => {
                let before = (self.selected, self.refusal);
                if code == KeyCode::ArrowDown {
                    self.select_next();
                } else {
                    self.select_previous();
                }
                if before == (self.selected, self.refusal) {
                    SearchKeyAction::Ignored
                } else {
                    SearchKeyAction::Redraw
                }
            }
            SearchKey::Navigation(KeyCode::Tab) if !self.category_tabs().is_empty() => {
                self.categories_focused = !self.categories_focused;
                SearchKeyAction::Redraw
            }
            SearchKey::Navigation(
                code @ (KeyCode::ArrowLeft | KeyCode::ArrowRight | KeyCode::Home | KeyCode::End),
            ) => {
                if self.categories_focused {
                    self.move_category(code)
                } else {
                    self.move_caret(code)
                }
            }
            SearchKey::Navigation(KeyCode::Enter) if self.can_search() => SearchKeyAction::Search,
            SearchKey::Navigation(KeyCode::Enter) => match self.open_selected() {
                Ok(action) => SearchKeyAction::Open(action),
                Err(OpenRefusal::NothingSelected) => SearchKeyAction::Ignored,
                Err(refusal) => {
                    self.refusal = Some(match refusal {
                        OpenRefusal::NotAvailable(availability) => availability.localization_key(),
                        _ => "search.cannot_open",
                    });
                    SearchKeyAction::Redraw
                }
            },
            _ => SearchKeyAction::Ignored,
        }
    }

    fn previous_caret(&self) -> usize {
        let previous = self.query[..self.caret].chars().next_back();
        self.caret - previous.map_or(0, char::len_utf8)
    }

    fn next_caret(&self) -> usize {
        let next = self.query[self.caret..].chars().next();
        self.caret + next.map_or(0, char::len_utf8)
    }

    /// Puts `typed` in the place of a part of the text and the caret after it.
    fn edit(&mut self, part: Range<usize>, typed: Option<char>) -> SearchKeyAction {
        if part.is_empty() && typed.is_none() {
            return SearchKeyAction::Ignored;
        }
        let caret = part.start + typed.map_or(0, char::len_utf8);
        let mut text = self.query.clone();
        text.replace_range(part, typed.map(String::from).as_deref().unwrap_or(""));
        self.set_query(text);
        self.caret = caret;
        SearchKeyAction::Search
    }

    /// The text stays as it is, and so do its results and the selected row.
    fn move_caret(&mut self, code: KeyCode) -> SearchKeyAction {
        let caret = match code {
            KeyCode::ArrowLeft => self.previous_caret(),
            KeyCode::ArrowRight => self.next_caret(),
            KeyCode::Home => 0,
            _ => self.query.len(),
        };
        if caret == self.caret {
            return SearchKeyAction::Ignored;
        }
        self.caret = caret;
        SearchKeyAction::Redraw
    }

    /// Whether Enter searches: there is text, but no answer or request for it, or
    /// the answer is incomplete and there is no selected row for Enter to open.
    fn can_search(&self) -> bool {
        let unanswered = match self.phase {
            SearchPhase::Idle | SearchPhase::Failed => true,
            SearchPhase::Loading => false,
            SearchPhase::Ready => self.selected.is_none() && self.is_incomplete(),
        };
        unanswered && !normalize_search_text(&self.query).is_empty()
    }

    /// Whether results are missing for a reason that may pass. A missing
    /// permission or a provider listed twice stays the same in the next search.
    fn is_incomplete(&self) -> bool {
        self.issues.iter().any(|issue| match &issue.kind {
            ProviderIssueKind::TimedOut
            | ProviderIssueKind::StartFailed
            | ProviderIssueKind::Partial { .. } => true,
            ProviderIssueKind::Failed(error) => *error != ProviderError::PermissionDenied,
            ProviderIssueKind::PermissionDenied | ProviderIssueKind::DuplicateProvider => false,
        })
    }

    pub fn select_next(&mut self) {
        self.refusal = None;
        let count = self.visible().count();
        self.selected = match self.selected {
            _ if count == 0 => None,
            Some(index) => Some((index + 1).min(count - 1)),
            None => Some(0),
        };
    }

    pub fn select_previous(&mut self) {
        self.refusal = None;
        let count = self.visible().count();
        self.selected = match self.selected {
            _ if count == 0 => None,
            index => Some(index.unwrap_or(0).saturating_sub(1)),
        };
    }

    #[cfg(all(unix, feature = "linux-product-entry"))]
    pub(crate) fn select_visible_result(&mut self, result_id: u64) -> bool {
        let index = self
            .visible()
            .position(|result| result.result_id == result_id);
        let Some(index) = index else {
            return false;
        };
        if self.selected != Some(index) {
            self.selected = Some(index);
            self.refusal = None;
        }
        self.categories_focused = false;
        true
    }

    #[cfg(all(unix, feature = "linux-product-entry"))]
    pub(crate) fn scroll_wheel(
        &mut self,
        wheel: &mut nagi_desktop_surface_contract::VerticalWheel,
        focus_generation: u64,
        vertical: i16,
    ) -> bool {
        let Some(last) = self.visible().count().checked_sub(1) else {
            return false;
        };
        let current = self.selected.unwrap_or(0);
        let next = wheel.scroll_position(focus_generation, vertical, current, last);
        if next == current {
            return false;
        }
        self.selected = Some(next);
        self.refusal = None;
        self.categories_focused = false;
        true
    }

    /// A click on a drawn tab uses the same category and focus as the keyboard.
    #[cfg(all(unix, feature = "linux-product-entry"))]
    pub(crate) fn select_drawn_category(&mut self, category: Option<SearchCategory>) {
        self.set_category(category);
        self.categories_focused = true;
        self.settle_focus();
    }

    #[cfg(all(unix, feature = "linux-product-entry"))]
    pub(crate) fn focus_search_field(&mut self, caret: usize) -> bool {
        debug_assert!(self.query.is_char_boundary(caret));
        let focus_changed = std::mem::take(&mut self.categories_focused);
        let caret_changed = std::mem::replace(&mut self.caret, caret) != caret;
        focus_changed || caret_changed
    }

    pub fn selected_result(&self) -> Option<&SearchResult> {
        self.selected.and_then(|index| self.visible().nth(index))
    }

    /// Returns the typed action of the selected row. The host that dispatches
    /// it repeats its own permission checks; this is not an authorization.
    pub fn open_selected(&self) -> Result<TypedAction, OpenRefusal> {
        let result = self.selected_result().ok_or(OpenRefusal::NothingSelected)?;
        let action = result.action.clone().ok_or(OpenRefusal::NoAction)?;
        match &result.action_availability {
            Some(availability) if availability.is_enabled() => Ok(action),
            Some(availability) => Err(OpenRefusal::NotAvailable(availability.clone())),
            None => Err(OpenRefusal::NoAction),
        }
    }

    pub fn frame(&self) -> SearchFrame {
        let text = |key: &str| self.text(key);
        let rows: Vec<_> = self
            .visible()
            .enumerate()
            .map(|(index, result)| SearchRow {
                result_id: result.result_id,
                title: result.title.clone(),
                subtitle: result.subtitle.clone(),
                category: result.category,
                category_label: text(result.category.localization_key()),
                match_label: text(result.match_reason.localization_key()),
                availability_label: result
                    .action_availability
                    .as_ref()
                    .map(|availability| text(availability.localization_key())),
                can_open: result.action.is_some()
                    && result
                        .action_availability
                        .as_ref()
                        .is_some_and(ActionAvailability::is_enabled),
                selected: self.selected == Some(index),
            })
            .collect();
        let categories = self.category_tabs();
        let mut keys = Vec::new();
        if self.can_search() {
            keys.push(text("search.key_search"));
        }
        // An arrow does nothing on the only row, once chosen, unless it clears a refusal.
        let arrows_work = match self.selected {
            Some(_) => rows.len() > 1 || self.refusal.is_some(),
            None => !rows.is_empty(),
        };
        if arrows_work {
            keys.push(text("search.key_select"));
        }
        if rows.iter().any(|row| row.selected && row.can_open) {
            keys.push(text("search.key_open"));
        }
        if self.categories_focused {
            keys.push(text("search.key_category"));
        } else if !categories.is_empty() {
            keys.push(text("search.key_categories"));
        }
        keys.push(text("search.key_close"));
        SearchFrame {
            title: text("search.title"),
            query: self.query.clone(),
            caret: self.caret,
            placeholder: text("search.search_placeholder"),
            phase: self.phase,
            status_key: self.status_key(),
            status: self.status(),
            refused: self.refusal.is_some(),
            categories,
            categories_focused: self.categories_focused,
            rows,
            issues: self.issues.iter().map(|issue| self.issue(issue)).collect(),
            keys,
        }
    }

    fn issue(&self, issue: &ProviderIssue) -> SearchIssue {
        let message_key = match &issue.kind {
            ProviderIssueKind::Partial { message_key } => message_key,
            ProviderIssueKind::TimedOut => "search.provider_timeout",
            ProviderIssueKind::PermissionDenied
            | ProviderIssueKind::Failed(ProviderError::PermissionDenied) => {
                "search.provider_denied"
            }
            ProviderIssueKind::Failed(_)
            | ProviderIssueKind::StartFailed
            | ProviderIssueKind::DuplicateProvider => "search.provider_failed",
        };
        // Providers named after a category use its translated name.
        let category = format!("search.category.{}", issue.provider_id.as_str());
        let name = if MESSAGE_KEYS.contains(&category.as_str()) {
            LocalizationCatalog.resolve(&category, self.locale)
        } else {
            issue.provider_id.as_str().to_owned()
        };
        SearchIssue {
            message_key,
            text: format!("{name}: {}", self.text(message_key)),
        }
    }

    fn visible(&self) -> impl Iterator<Item = &SearchResult> {
        let category = self.category;
        let results = self.results.iter();
        results.filter(move |result| shows(category, result))
    }

    fn reset(&mut self, phase: SearchPhase) {
        if let Some((_, cancellation)) = self.pending.take() {
            cancellation.cancel();
        }
        self.results.clear();
        self.issues.clear();
        self.categories_focused = false;
        self.selected = None;
        self.refusal = None;
        self.phase = phase;
    }
}

fn shows(category: Option<SearchCategory>, result: &SearchResult) -> bool {
    category.is_none_or(|category| category == result.category)
}

impl Drop for SearchScreen {
    /// Closing the screen stops the work it was waiting for.
    fn drop(&mut self) {
        self.reset(SearchPhase::Idle);
    }
}

#[cfg(test)]
mod tests {
    use nagi_model::{AppId, ObjectId};

    use super::*;
    use crate::actions::CapabilityId;
    use crate::search::{MatchReason, ProviderId, SearchIdentity};

    fn result(id: u64, category: SearchCategory, availability: ActionAvailability) -> SearchResult {
        SearchResult {
            result_id: id,
            provider_id: ProviderId::new("notes").unwrap(),
            identity: SearchIdentity::Object(ObjectId(id)),
            category,
            title: format!("Result {id}"),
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

    fn response(id: u64, results: Vec<SearchResult>) -> Result<SearchResponse, SearchError> {
        Ok(SearchResponse {
            request_id: SearchRequestId(id),
            results,
            provider_issues: Vec::new(),
        })
    }

    fn begin(screen: &mut SearchScreen, text: &str, id: u64) -> SearchQuery {
        screen.set_query(text);
        screen
            .begin(
                SearchRequestId(id),
                SearchContext::default(),
                CapabilityContext::default(),
            )
            .expect("non-blank text starts a request")
    }

    fn note(id: u64) -> SearchResult {
        result(id, SearchCategory::Notes, ActionAvailability::Ready)
    }

    #[test]
    fn a_late_response_never_replaces_the_newer_one() {
        let mut screen = SearchScreen::new(Locale::EnUs);
        let first = begin(&mut screen, "old", 1);
        begin(&mut screen, "new", 2);
        assert!(first.cancellation.is_cancelled());

        // Late before and after the newer answer, as a success and as an error.
        assert!(!screen.receive(SearchRequestId(1), response(1, vec![note(1)])));
        assert_eq!(screen.phase(), SearchPhase::Loading);
        assert!(screen.receive(SearchRequestId(2), response(2, vec![note(2)])));
        assert!(!screen.receive(SearchRequestId(1), response(1, vec![note(1)])));
        assert!(!screen.receive(SearchRequestId(1), Err(SearchError::StaleRequest)));
        assert_eq!(screen.frame().rows[0].result_id, 2);
        assert_eq!(screen.phase(), SearchPhase::Ready);
    }

    #[test]
    fn a_mislabelled_response_is_ignored() {
        let mut screen = SearchScreen::new(Locale::EnUs);
        begin(&mut screen, "new", 2);
        assert!(!screen.receive(SearchRequestId(2), response(1, vec![note(1)])));
        assert_eq!(screen.phase(), SearchPhase::Loading);
    }

    #[test]
    fn editing_removes_old_rows_so_enter_cannot_open_them() {
        let mut screen = SearchScreen::new(Locale::EnUs);
        begin(&mut screen, "a", 1);
        screen.receive(SearchRequestId(1), response(1, vec![note(1)]));
        screen.select_next();
        assert!(screen.open_selected().is_ok());

        screen.set_query("ab");
        assert_eq!(screen.open_selected(), Err(OpenRefusal::NothingSelected));
        assert!(screen.frame().rows.is_empty());
    }

    #[test]
    fn blank_text_starts_nothing_and_closing_cancels() {
        let mut screen = SearchScreen::new(Locale::JaJp);
        let query = begin(&mut screen, "a", 1);
        screen.set_query(" \u{3000}");
        assert!(query.cancellation.is_cancelled());
        assert!(screen
            .begin(
                SearchRequestId(2),
                SearchContext::default(),
                CapabilityContext::default()
            )
            .is_none());
        assert_eq!(screen.phase(), SearchPhase::Idle);

        let open = begin(&mut screen, "b", 3);
        drop(screen);
        assert!(open.cancellation.is_cancelled());
    }

    #[test]
    fn selection_stays_inside_the_visible_category() {
        let mut screen = SearchScreen::new(Locale::EnUs);
        begin(&mut screen, "a", 1);
        let file = result(2, SearchCategory::Files, ActionAvailability::Ready);
        screen.receive(
            SearchRequestId(1),
            response(1, vec![note(1), file, note(3)]),
        );
        screen.set_category(Some(SearchCategory::Notes));
        for _ in 0..5 {
            screen.select_next();
        }
        assert_eq!(screen.selected_result().unwrap().result_id, 3);
        for _ in 0..5 {
            screen.select_previous();
        }
        assert_eq!(screen.selected_result().unwrap().result_id, 1);
        screen.set_category(Some(SearchCategory::Files));
        assert!(screen.selected_result().is_none());
        screen.select_next();
        assert_eq!(screen.selected_result().unwrap().result_id, 2);
    }

    #[test]
    fn a_row_without_permission_is_shown_but_not_opened() {
        let denied = ActionAvailability::PermissionRequired {
            capability: CapabilityId::new("notes.open").unwrap(),
        };
        let mut screen = SearchScreen::new(Locale::JaJp);
        begin(&mut screen, "a", 1);
        let row = result(1, SearchCategory::Notes, denied.clone());
        screen.receive(SearchRequestId(1), response(1, vec![row]));
        screen.select_next();
        assert_eq!(
            screen.open_selected(),
            Err(OpenRefusal::NotAvailable(denied))
        );
        let frame = screen.frame();
        assert!(!frame.rows[0].can_open);
        assert_eq!(
            frame.rows[0].availability_label.as_deref(),
            Some("権限がありません")
        );
    }

    #[test]
    fn status_and_provider_problems_use_the_selected_language() {
        let issue = |kind| ProviderIssue {
            provider_id: ProviderId::new("files").unwrap(),
            kind,
        };
        for (locale, none, name) in [
            (Locale::EnUs, "No matching results. (incomplete)", "Files: "),
            (
                Locale::JaJp,
                "一致する結果はありません。 (未完了)",
                "ファイル: ",
            ),
        ] {
            let mut screen = SearchScreen::new(locale);
            begin(&mut screen, "a", 1);
            let outcome = SearchResponse {
                request_id: SearchRequestId(1),
                results: Vec::new(),
                provider_issues: vec![
                    issue(ProviderIssueKind::TimedOut),
                    issue(ProviderIssueKind::Failed(ProviderError::PermissionDenied)),
                ],
            };
            screen.receive(SearchRequestId(1), Ok(outcome));
            let frame = screen.frame();
            assert_eq!(frame.status, none);
            assert!(frame
                .issues
                .iter()
                .all(|issue| issue.text.starts_with(name)));
            assert_ne!(frame.issues[0].text, frame.issues[1].text);
        }
    }

    #[test]
    fn a_cancelled_current_request_does_not_load_forever() {
        let mut screen = SearchScreen::new(Locale::EnUs);
        begin(&mut screen, "a", 1);
        assert!(screen.receive(SearchRequestId(1), Err(SearchError::StaleRequest)));
        assert_eq!(screen.phase(), SearchPhase::Failed);
    }

    const ENTER: SearchKey = SearchKey::Navigation(KeyCode::Enter);
    const DOWN: SearchKey = SearchKey::Navigation(KeyCode::ArrowDown);
    const UP: SearchKey = SearchKey::Navigation(KeyCode::ArrowUp);

    #[test]
    fn typing_and_deleting_ask_for_a_search_of_the_new_text() {
        let mut screen = SearchScreen::new(Locale::JaJp);
        assert_eq!(
            screen.handle_key(SearchKey::Backspace),
            SearchKeyAction::Ignored
        );
        for character in ['旅', 'a'] {
            let action = screen.handle_key(SearchKey::Text(character));
            assert_eq!(action, SearchKeyAction::Search);
        }
        assert_eq!(screen.query(), "旅a");
        assert_eq!(
            screen.handle_key(SearchKey::Text('\n')),
            SearchKeyAction::Ignored
        );

        begin(&mut screen, "旅a", 1);
        screen.receive(SearchRequestId(1), response(1, vec![note(1)]));
        screen.handle_key(DOWN);
        let action = screen.handle_key(SearchKey::Backspace);
        assert_eq!(action, SearchKeyAction::Search);
        assert_eq!(screen.query(), "旅");
        // Before the new answer Enter searches; it cannot open the old row.
        assert!(screen.frame().rows.is_empty());
        assert_eq!(screen.handle_key(ENTER), SearchKeyAction::Search);
    }

    #[test]
    fn enter_opens_only_the_selected_row() {
        let mut screen = SearchScreen::new(Locale::EnUs);
        begin(&mut screen, "a", 1);
        assert_eq!(screen.handle_key(ENTER), SearchKeyAction::Ignored);
        screen.receive(SearchRequestId(1), response(1, vec![note(1), note(2)]));
        assert_eq!(screen.handle_key(ENTER), SearchKeyAction::Ignored);
        assert_eq!(screen.handle_key(DOWN), SearchKeyAction::Redraw);
        assert_eq!(screen.handle_key(DOWN), SearchKeyAction::Redraw);
        assert_eq!(screen.handle_key(DOWN), SearchKeyAction::Ignored);
        let open = |id| {
            SearchKeyAction::Open(TypedAction::OpenObject {
                object_id: ObjectId(id),
                app_id: AppId(7),
            })
        };
        assert_eq!(screen.handle_key(ENTER), open(2));
        assert_eq!(screen.handle_key(UP), SearchKeyAction::Redraw);
        assert_eq!(screen.handle_key(ENTER), open(1));
        let escape = SearchKey::Navigation(KeyCode::Escape);
        assert_eq!(screen.handle_key(escape), SearchKeyAction::Close);
    }

    #[test]
    fn a_refused_enter_says_why_until_the_selection_moves() {
        let denied = ActionAvailability::PermissionRequired {
            capability: CapabilityId::new("notes.open").unwrap(),
        };
        let mut without_action = note(2);
        without_action.action = None;
        without_action.action_availability = None;
        let mut screen = SearchScreen::new(Locale::EnUs);
        begin(&mut screen, "a", 1);
        let rows = vec![result(1, SearchCategory::Notes, denied), without_action];
        screen.receive(SearchRequestId(1), response(1, rows));
        for reason in ["Permission required", "This result cannot be opened."] {
            screen.handle_key(DOWN);
            assert_eq!(screen.frame().status, "2 results");
            assert!(!screen.frame().keys.contains(&"Enter open".to_owned()));
            assert_eq!(screen.handle_key(ENTER), SearchKeyAction::Redraw);
            assert_eq!(screen.frame().status, reason);
        }
        // Down on the last row moves nothing but still clears the message.
        assert_eq!(screen.handle_key(DOWN), SearchKeyAction::Redraw);
        assert_eq!(screen.frame().status, "2 results");
    }

    #[test]
    fn the_select_hint_is_shown_only_while_an_arrow_does_something() {
        let hint = "Up/Down select".to_owned();
        let mut without_action = note(1);
        without_action.action = None;
        for (rows, enter) in [
            (vec![note(1)], false),
            (vec![note(1), note(2)], false),
            // A refused Enter leaves a message that either arrow clears.
            (vec![without_action], true),
        ] {
            let count = rows.len();
            let mut screen = SearchScreen::new(Locale::EnUs);
            begin(&mut screen, "a", 1);
            screen.receive(SearchRequestId(1), response(1, rows));
            assert!(screen.frame().keys.contains(&hint));
            assert_eq!(screen.handle_key(DOWN), SearchKeyAction::Redraw);
            if enter {
                assert_eq!(screen.handle_key(ENTER), SearchKeyAction::Redraw);
                assert!(screen.frame().keys.contains(&hint));
                assert_eq!(screen.handle_key(UP), SearchKeyAction::Redraw);
            }
            assert_eq!(screen.frame().keys.contains(&hint), count > 1);
            let moved = [screen.handle_key(UP), screen.handle_key(DOWN)];
            assert_eq!(moved.contains(&SearchKeyAction::Redraw), count > 1);
        }
    }

    #[test]
    fn a_failed_search_can_be_repeated_with_enter() {
        let mut screen = SearchScreen::new(Locale::EnUs);
        begin(&mut screen, "a", 1);
        assert_eq!(screen.frame().keys, ["Esc close"]);
        screen.receive(SearchRequestId(1), Err(SearchError::Cancelled));
        assert_eq!(screen.frame().keys, ["Enter search", "Esc close"]);
        assert_eq!(screen.handle_key(ENTER), SearchKeyAction::Search);
        screen.set_query("  ");
        assert_eq!(screen.handle_key(ENTER), SearchKeyAction::Ignored);
        assert_eq!(screen.frame().keys, ["Esc close"]);
    }

    const TAB: SearchKey = SearchKey::Navigation(KeyCode::Tab);
    const LEFT: SearchKey = SearchKey::Navigation(KeyCode::ArrowLeft);
    const RIGHT: SearchKey = SearchKey::Navigation(KeyCode::ArrowRight);
    const HOME: SearchKey = SearchKey::Navigation(KeyCode::Home);
    const END: SearchKey = SearchKey::Navigation(KeyCode::End);

    fn mixed(locale: Locale) -> SearchScreen {
        let mut screen = SearchScreen::new(locale);
        screen.set_surface(320, 200);
        begin(&mut screen, "a", 1);
        let file = result(2, SearchCategory::Files, ActionAvailability::Ready);
        screen.receive(
            SearchRequestId(1),
            response(1, vec![note(1), file, note(3)]),
        );
        screen
    }

    fn row_ids(screen: &SearchScreen) -> Vec<u64> {
        let rows = screen.frame().rows;
        rows.iter().map(|row| row.result_id).collect()
    }

    #[test]
    fn categories_are_reached_with_tab_and_chosen_with_the_arrows() {
        let mut screen = mixed(Locale::EnUs);
        // In the field the arrows belong to the text, not to the categories.
        for key in [LEFT, RIGHT, HOME, END] {
            assert_eq!(screen.handle_key(key), SearchKeyAction::Redraw);
            assert!(!screen.frame().categories_focused);
            assert_eq!(screen.category, None);
            assert_eq!(row_ids(&screen), [1, 2, 3]);
        }
        assert!(screen.frame().keys.contains(&"Tab categories".to_owned()));
        assert_eq!(screen.handle_key(TAB), SearchKeyAction::Redraw);
        assert!(screen.frame().categories_focused);
        assert!(screen
            .frame()
            .keys
            .contains(&"Left/Right category".to_owned()));

        assert_eq!(screen.handle_key(LEFT), SearchKeyAction::Ignored);
        assert_eq!(screen.handle_key(RIGHT), SearchKeyAction::Redraw);
        assert_eq!(row_ids(&screen), [2]);
        assert_eq!(screen.handle_key(RIGHT), SearchKeyAction::Redraw);
        assert_eq!(row_ids(&screen), [1, 3]);
        assert_eq!(screen.handle_key(RIGHT), SearchKeyAction::Ignored);
        assert_eq!(screen.handle_key(HOME), SearchKeyAction::Redraw);
        assert_eq!(row_ids(&screen), [1, 2, 3]);
        assert_eq!(screen.handle_key(END), SearchKeyAction::Redraw);
        assert_eq!(row_ids(&screen), [1, 3]);

        assert_eq!(screen.handle_key(TAB), SearchKeyAction::Redraw);
        assert!(!screen.frame().categories_focused);
        assert_eq!(row_ids(&screen), [1, 3]);
    }

    #[test]
    fn enter_never_opens_a_row_the_category_hides() {
        let mut screen = mixed(Locale::EnUs);
        screen.handle_key(DOWN);
        screen.handle_key(TAB);
        screen.handle_key(RIGHT);
        assert_eq!(screen.handle_key(ENTER), SearchKeyAction::Ignored);
        // Up and Down keep working while the categories have the focus.
        assert_eq!(screen.handle_key(DOWN), SearchKeyAction::Redraw);
        assert_eq!(
            screen.handle_key(ENTER),
            SearchKeyAction::Open(TypedAction::OpenObject {
                object_id: ObjectId(2),
                app_id: AppId(7),
            })
        );
    }

    #[test]
    fn a_kept_category_is_named_and_can_be_left_when_it_has_no_result() {
        for (locale, status) in [
            (Locale::EnUs, "Files: No matching results."),
            (Locale::JaJp, "ファイル: 一致する結果はありません。"),
        ] {
            let mut screen = mixed(locale);
            screen.handle_key(TAB);
            screen.handle_key(RIGHT);
            assert_eq!(
                screen.handle_key(SearchKey::Text('b')),
                SearchKeyAction::Search
            );
            let frame = screen.frame();
            assert!(frame.categories.is_empty() && !frame.categories_focused);
            assert_eq!(screen.handle_key(TAB), SearchKeyAction::Ignored);

            begin(&mut screen, "ab", 2);
            screen.receive(SearchRequestId(2), response(2, vec![note(1)]));
            let frame = screen.frame();
            assert!(frame.rows.is_empty());
            assert_eq!(frame.status, status);
            // The strip shows where the results are, and leads there.
            let counts: Vec<_> = frame.categories.iter().map(|tab| tab.count).collect();
            assert_eq!(counts, [1, 0, 1]);
            screen.handle_key(TAB);
            screen.handle_key(HOME);
            assert_eq!(row_ids(&screen), [1]);
        }
    }

    #[test]
    fn leaving_an_empty_category_returns_the_focus_when_no_choice_is_left() {
        let mut screen = mixed(Locale::EnUs);
        screen.handle_key(TAB);
        screen.handle_key(RIGHT);
        screen.handle_key(SearchKey::Text('b'));
        begin(&mut screen, "ab", 2);
        screen.receive(SearchRequestId(2), response(2, vec![note(1)]));
        screen.handle_key(TAB);
        assert!(screen.frame().categories_focused);

        // Only Notes has results, so showing everything removes the strip.
        assert_eq!(screen.handle_key(HOME), SearchKeyAction::Redraw);
        let frame = screen.frame();
        assert!(frame.categories.is_empty());
        assert!(!frame.categories_focused);
        assert!(crate::surface::field_node(&frame).state.focused);
        assert_eq!(frame.keys, ["Up/Down select", "Esc close"]);
        assert_eq!(screen.handle_key(RIGHT), SearchKeyAction::Ignored);
    }

    #[test]
    fn one_category_needs_no_choice() {
        let mut screen = SearchScreen::new(Locale::EnUs);
        screen.set_surface(320, 200);
        begin(&mut screen, "a", 1);
        screen.receive(SearchRequestId(1), response(1, vec![note(1), note(2)]));
        assert!(screen.frame().categories.is_empty());
        assert_eq!(screen.handle_key(TAB), SearchKeyAction::Ignored);
        assert_eq!(screen.frame().status, "2 results");
    }
}
