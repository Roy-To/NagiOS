//! Safe browser session/history/bookmark persistence with normal restore checks.

use std::collections::HashSet;

use crate::address_bar::normalize_address;
use crate::bookmarks::{Bookmark, BookmarkId, BookmarkStore, MAX_BOOKMARKS};
use crate::browser_state::{BrowserState, BrowserStateError};
use crate::clipboard::BrowserClipboard;
use crate::downloads::DownloadsState;
use crate::history::{HistoryEntry, HistoryEntryId, MAX_HISTORY_ENTRIES, MAX_HISTORY_TITLE_BYTES};
use crate::navigation::{NavigationRequest, NEW_TAB_TITLE, NEW_TAB_URL};
use crate::permissions::PermissionBrokerState;
use crate::persistence::{
    decode_record, decode_record_version, encode_record, encode_record_version, BrowserStorage,
    CodecError, Decoder, Encoder, RecordKind, StorageError, StorageRecord, StorageWrite,
    MAX_RECORD_BYTES,
};
use crate::tabs::{Tab, TabId, MAX_TABS};
use crate::ui::{self, BrowserChromeAction, BrowserChromeOutcome};
use crate::uploads::UploadsState;

const MAX_SESSION_HISTORY_REFERENCES: usize = 200;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RestoreWarning {
    MissingSession,
    CorruptSession(CodecError),
    MissingHistory,
    CorruptHistory(CodecError),
    MissingBookmarks,
    CorruptBookmarks(CodecError),
    HistoryReferencesCleared,
    InvalidSessionState,
    StorageUnavailable(StorageError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoredBrowser {
    pub browser: BrowserState,
    pub navigation_requests: Vec<NavigationRequest>,
    pub permissions: PermissionBrokerState,
    pub clipboard: BrowserClipboard,
    pub downloads: DownloadsState,
    pub uploads: UploadsState,
    pub warnings: Vec<RestoreWarning>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PersistedTab {
    id: TabId,
    current_url: Option<String>,
    title: String,
    history_ids: Vec<HistoryEntryId>,
    history_cursor: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PersistedSession {
    active_tab_id: TabId,
    history_namespace_id: u64,
    tabs: Vec<PersistedTab>,
}

impl PersistedSession {
    /// The one blank tab of a new browser, without a history namespace.
    fn new_tab() -> Self {
        let id = TabId(1);
        Self {
            active_tab_id: id,
            history_namespace_id: 0,
            tabs: vec![PersistedTab {
                id,
                current_url: Some(NEW_TAB_URL.to_owned()),
                title: NEW_TAB_TITLE.to_owned(),
                history_ids: Vec::new(),
                history_cursor: None,
            }],
        }
    }
}

/// Saves tabs, history, and bookmarks as one batch. When the full history does
/// not fit the storage, visits are left out so that the rest is still saved.
///
/// The newest visit is always kept: its ID is what stops a restored browser
/// from issuing an already published visit ID again (ADR 0067). The visit each
/// tab is showing comes next, active tab first, so that Back and Forward still
/// work from it. The remaining space goes to the most recent visits.
pub fn save(browser: &BrowserState, storage: &mut impl BrowserStorage) -> Result<(), StorageError> {
    let writes = largest_fitting_batch(browser, storage)?;
    storage.write_batch(&writes)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SavedActionError {
    /// The browser refused the action.
    Refused(BrowserStateError),
    /// The bookmarks could not be stored and are as they were before.
    NotSaved(StorageError),
}

/// [`ui::dispatch`] for a host that offers bookmarks: adding or removing one
/// only counts once it is stored. The bookmarks share their storage with the
/// tabs and the history, so a page within the bookmark limit may still not fit.
pub fn dispatch_and_save_bookmarks(
    browser: &mut BrowserState,
    storage: &mut impl BrowserStorage,
    action: BrowserChromeAction,
    now: u64,
) -> Result<BrowserChromeOutcome, SavedActionError> {
    let before = matches!(
        action,
        BrowserChromeAction::AddBookmark | BrowserChromeAction::RemoveBookmark(_)
    )
    .then(|| browser.bookmarks.clone());
    let outcome = ui::dispatch(browser, action, now).map_err(SavedActionError::Refused)?;
    if let Some(before) = before {
        if let Err(error) = save(browser, storage) {
            browser.bookmarks = before;
            return Err(SavedActionError::NotSaved(error));
        }
    }
    Ok(outcome)
}

fn largest_fitting_batch(
    browser: &BrowserState,
    storage: &impl BrowserStorage,
) -> Result<[StorageWrite; 3], StorageError> {
    let history = browser.history();
    let bookmarks = encode_bookmarks(browser.bookmarks()).map_err(|_| StorageError::Capacity)?;
    let batch = |entries: &[HistoryEntry]| {
        let writes = [
            StorageWrite {
                record: StorageRecord::Session,
                bytes: encode_session_with_history(browser, entries).ok()?,
            },
            StorageWrite {
                record: StorageRecord::History,
                bytes: encode_history(entries).ok()?,
            },
            StorageWrite {
                record: StorageRecord::Bookmarks,
                bytes: bookmarks.clone(),
            },
        ];
        storage.fits(&writes).then_some(writes)
    };
    if let Some(writes) = batch(history) {
        return Ok(writes);
    }

    let newest = history.last().ok_or(StorageError::Capacity)?;
    // Keeps the stored order: `recent` newest visits plus the `pinned` ones.
    let select = |pinned: &HashSet<HistoryEntryId>, recent: usize| {
        let first_recent = history.len() - recent;
        history
            .iter()
            .enumerate()
            .filter(|(index, entry)| *index >= first_recent || pinned.contains(&entry.id))
            .map(|(_, entry)| entry.clone())
            .collect::<Vec<_>>()
    };
    let mut pinned = HashSet::from([newest.id]);
    let mut largest = batch(&select(&pinned, 1)).ok_or(StorageError::Capacity)?;
    let is_active = |tab: &&Tab| Some(tab.id) == browser.active_tab_id;
    let active_first = browser
        .tabs
        .iter()
        .filter(is_active)
        .chain(browser.tabs.iter().filter(|tab| !is_active(tab)));
    for tab in active_first {
        let Some(shown) = tab.history_cursor.and_then(|at| tab.history_ids.get(at)) else {
            continue;
        };
        if pinned.insert(*shown) {
            match batch(&select(&pinned, 1)) {
                Some(writes) => largest = writes,
                None => {
                    pinned.remove(shown);
                }
            }
        }
    }

    let (mut fitting, mut too_large) = (1, history.len());
    while too_large - fitting > 1 {
        let middle = fitting + (too_large - fitting) / 2;
        match batch(&select(&pinned, middle)) {
            Some(writes) => {
                largest = writes;
                fitting = middle;
            }
            None => too_large = middle,
        }
    }
    Ok(largest)
}

pub fn restore(storage: &mut impl BrowserStorage) -> RestoredBrowser {
    let session = storage.read_record(StorageRecord::Session);
    let history = storage.read_record(StorageRecord::History);
    let bookmarks = storage.read_record(StorageRecord::Bookmarks);
    match (session, history, bookmarks) {
        (Ok(session), Ok(history), Ok(bookmarks)) => {
            restore_bytes(session.as_deref(), history.as_deref(), bookmarks.as_deref())
        }
        (session, history, bookmarks) => {
            let error = session
                .err()
                .or_else(|| history.err())
                .or_else(|| bookmarks.err())
                .unwrap_or(StorageError::Unavailable);
            let mut restored = fresh();
            restored
                .warnings
                .push(RestoreWarning::StorageUnavailable(error));
            restored
        }
    }
}

pub fn restore_bytes(
    session: Option<&[u8]>,
    history: Option<&[u8]>,
    bookmarks: Option<&[u8]>,
) -> RestoredBrowser {
    let mut warnings = Vec::new();
    // Without a readable session the browser starts with one new tab, but the
    // other records are still used: the host saves soon after start, so what
    // is dropped here is erased.
    let mut persisted = match session.map(decode_session) {
        Some(Ok(session)) => session,
        Some(Err(error)) => {
            warnings.push(RestoreWarning::CorruptSession(error));
            PersistedSession::new_tab()
        }
        None => {
            warnings.push(RestoreWarning::MissingSession);
            PersistedSession::new_tab()
        }
    };
    let history_entries = match history.map(decode_history) {
        Some(Ok(entries)) => entries,
        lost => {
            warnings.push(match lost {
                Some(Err(error)) => RestoreWarning::CorruptHistory(error),
                _ => RestoreWarning::MissingHistory,
            });
            // Visit IDs start over, so the profile needs a new namespace to
            // not issue a published visit identity again (ADR 0067).
            persisted.history_namespace_id = 0;
            Vec::new()
        }
    };
    let bookmark_store = match bookmarks {
        Some(bytes) => match decode_bookmarks(bytes) {
            Ok(entries) => BookmarkStore::from_entries(entries).unwrap_or_default(),
            Err(error) => {
                warnings.push(RestoreWarning::CorruptBookmarks(error));
                BookmarkStore::new()
            }
        },
        None => {
            warnings.push(RestoreWarning::MissingBookmarks);
            BookmarkStore::new()
        }
    };
    let available: HashSet<_> = history_entries.iter().map(|entry| entry.id).collect();
    let mut references_cleared = false;
    for tab in &mut persisted.tabs {
        let (kept, cursor) = available_references(&tab.history_ids, tab.history_cursor, &available);
        references_cleared |= kept.len() != tab.history_ids.len();
        tab.history_ids = kept;
        tab.history_cursor = cursor;
    }
    if references_cleared {
        warnings.push(RestoreWarning::HistoryReferencesCleared);
    }
    let tabs = persisted
        .tabs
        .into_iter()
        .map(|tab| {
            Tab::restored(
                tab.id,
                tab.current_url,
                tab.title,
                tab.history_ids,
                tab.history_cursor,
            )
        })
        .collect();
    match BrowserState::set_restored_parts(
        tabs,
        persisted.active_tab_id,
        persisted.history_namespace_id,
        history_entries,
        bookmark_store,
    ) {
        Ok(mut browser) => {
            let navigation_requests = browser.restored_navigation_requests();
            RestoredBrowser {
                browser,
                navigation_requests,
                permissions: PermissionBrokerState::new(),
                clipboard: BrowserClipboard::new(),
                downloads: DownloadsState::new(),
                uploads: UploadsState::new(),
                warnings,
            }
        }
        Err(_) => {
            warnings.push(RestoreWarning::InvalidSessionState);
            let mut restored = fresh();
            restored.warnings = warnings;
            restored
        }
    }
}

/// Keeps a tab's references to available visits. The cursor stays on its visit,
/// or moves to the nearest earlier one that is still available.
fn available_references(
    ids: &[HistoryEntryId],
    cursor: Option<usize>,
    available: &HashSet<HistoryEntryId>,
) -> (Vec<HistoryEntryId>, Option<usize>) {
    let mut kept = Vec::with_capacity(ids.len());
    let mut kept_cursor = None;
    for (index, id) in ids.iter().enumerate() {
        if available.contains(id) {
            kept.push(*id);
            if cursor.is_some_and(|cursor| index <= cursor) {
                kept_cursor = Some(kept.len() - 1);
            }
        }
    }
    (kept, kept_cursor)
}

pub fn encode_session(browser: &BrowserState) -> Result<Vec<u8>, CodecError> {
    encode_session_with_history(browser, browser.history())
}

/// Encodes the tabs with references to `history` only.
fn encode_session_with_history(
    browser: &BrowserState,
    history: &[HistoryEntry],
) -> Result<Vec<u8>, CodecError> {
    let available: HashSet<_> = history.iter().map(|entry| entry.id).collect();
    let Some(active_tab_id) = browser.active_tab_id else {
        return Err(CodecError::InvalidValue);
    };
    if browser.tabs.is_empty() || browser.tabs.len() > MAX_TABS {
        return Err(CodecError::InvalidValue);
    }
    let mut payload = Encoder::new();
    payload.u64(active_tab_id.0);
    payload.u64(browser.history_namespace_id());
    payload.u16(browser.tabs.len() as u16);
    for tab in &browser.tabs {
        payload.u64(tab.id.0);
        let (url, title) = storable_page(browser, tab);
        payload.optional_string(url)?;
        payload.string(title)?;
        let (mut history_ids, history_cursor) =
            available_references(&tab.history_ids, tab.history_cursor, &available);
        if tab.history_cursor.is_some() && history_cursor.is_none() {
            // The shown page and all before it were left out. The format cannot
            // place the tab before the pages left, so they are not offered.
            history_ids.clear();
        }
        if history_ids.len() > MAX_SESSION_HISTORY_REFERENCES {
            return Err(CodecError::TooLarge);
        }
        payload.u16(history_ids.len() as u16);
        for id in &history_ids {
            payload.u64(id.0);
        }
        match history_cursor {
            Some(cursor) if cursor <= u16::MAX as usize => payload.u16(cursor as u16),
            None => payload.u16(u16::MAX),
            Some(_) => return Err(CodecError::TooLarge),
        }
    }
    encode_record_version(RecordKind::Session, payload.finish(), 2)
}

/// The URL and title to save for a tab. A page without a visit, such as
/// `data:`, may be rejected by restoring, or be taken there for the visit at
/// the tab's Back and Forward position. That visit is saved instead, or a new
/// tab when there is none.
fn storable_page<'a>(browser: &'a BrowserState, tab: &'a Tab) -> (Option<&'a str>, &'a str) {
    let shown = tab.navigation.current_url();
    if !tab.shows_unrecorded_page && shown.is_none_or(is_storable_url) {
        return (shown, tab.navigation.title());
    }
    tab.history_cursor
        .and_then(|at| tab.history_ids.get(at))
        .and_then(|id| browser.history().iter().find(|entry| entry.id == *id))
        .map_or((Some(NEW_TAB_URL), NEW_TAB_TITLE), |entry| {
            (Some(&entry.url), &entry.title)
        })
}

pub fn encode_history(entries: &[HistoryEntry]) -> Result<Vec<u8>, CodecError> {
    if entries.len() > MAX_HISTORY_ENTRIES {
        return Err(CodecError::TooLarge);
    }
    let mut payload = Encoder::new();
    payload.u16(entries.len() as u16);
    for entry in entries {
        payload.u64(entry.id.0);
        payload.string(&entry.url)?;
        payload.string(&entry.title)?;
        payload.u64(entry.visited_at);
    }
    encode_record(RecordKind::History, payload.finish())
}

pub fn encode_bookmarks(bookmarks: &BookmarkStore) -> Result<Vec<u8>, CodecError> {
    if bookmarks.entries().len() > MAX_BOOKMARKS {
        return Err(CodecError::TooLarge);
    }
    let mut payload = Encoder::new();
    payload.u16(bookmarks.entries().len() as u16);
    for bookmark in bookmarks.entries() {
        payload.u64(bookmark.id.0);
        payload.string(&bookmark.url)?;
        payload.string(&bookmark.title)?;
        payload.u64(bookmark.created_at);
        payload.u64(bookmark.updated_at);
    }
    encode_record(RecordKind::Bookmarks, payload.finish())
}

fn decode_session(bytes: &[u8]) -> Result<PersistedSession, CodecError> {
    let (payload, version) = decode_record_version(bytes, RecordKind::Session)?;
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(CodecError::TooLarge);
    }
    let mut decoder = Decoder::new(payload);
    let active_tab_id = TabId(decoder.u64()?);
    let history_namespace_id = if version >= 2 { decoder.u64()? } else { 0 };
    let count = usize::from(decoder.u16()?);
    if count == 0 || count > MAX_TABS {
        return Err(CodecError::InvalidValue);
    }
    let mut tabs = Vec::with_capacity(count);
    let mut ids = HashSet::new();
    for _ in 0..count {
        let id = TabId(decoder.u64()?);
        if id.0 == 0 || !ids.insert(id) {
            return Err(CodecError::InvalidValue);
        }
        let current_url = validate_optional_url(decoder.optional_string()?)?;
        let title = bounded_title(decoder.string()?);
        let history_count = usize::from(decoder.u16()?);
        if history_count > MAX_SESSION_HISTORY_REFERENCES {
            return Err(CodecError::TooLarge);
        }
        let mut history_ids = Vec::with_capacity(history_count);
        for _ in 0..history_count {
            let entry_id = HistoryEntryId(decoder.u64()?);
            if entry_id.0 == 0 {
                return Err(CodecError::InvalidValue);
            }
            history_ids.push(entry_id);
        }
        let raw_cursor = decoder.u16()?;
        let history_cursor = if raw_cursor == u16::MAX {
            None
        } else {
            let cursor = usize::from(raw_cursor);
            if cursor >= history_ids.len() {
                return Err(CodecError::InvalidValue);
            }
            Some(cursor)
        };
        tabs.push(PersistedTab {
            id,
            current_url,
            title,
            history_ids,
            history_cursor,
        });
    }
    decoder.finish()?;
    if !ids.contains(&active_tab_id) {
        return Err(CodecError::InvalidValue);
    }
    Ok(PersistedSession {
        active_tab_id,
        history_namespace_id,
        tabs,
    })
}

fn decode_history(bytes: &[u8]) -> Result<Vec<HistoryEntry>, CodecError> {
    let payload = decode_record(bytes, RecordKind::History)?;
    let mut decoder = Decoder::new(payload);
    let count = usize::from(decoder.u16()?);
    if count > MAX_HISTORY_ENTRIES {
        return Err(CodecError::TooLarge);
    }
    let mut entries = Vec::with_capacity(count);
    let mut ids = HashSet::new();
    for _ in 0..count {
        let id = HistoryEntryId(decoder.u64()?);
        if id.0 == 0 || !ids.insert(id) {
            return Err(CodecError::InvalidValue);
        }
        entries.push(HistoryEntry {
            id,
            url: validate_url(decoder.string()?)?,
            title: bounded_title(decoder.string()?),
            visited_at: decoder.u64()?,
        });
    }
    decoder.finish()?;
    Ok(entries)
}

fn decode_bookmarks(bytes: &[u8]) -> Result<Vec<Bookmark>, CodecError> {
    let payload = decode_record(bytes, RecordKind::Bookmarks)?;
    let mut decoder = Decoder::new(payload);
    let count = usize::from(decoder.u16()?);
    if count > MAX_BOOKMARKS {
        return Err(CodecError::TooLarge);
    }
    let mut entries = Vec::with_capacity(count);
    let mut ids = HashSet::new();
    let mut urls = HashSet::new();
    for _ in 0..count {
        let id = BookmarkId(decoder.u64()?);
        if id.0 == 0 || !ids.insert(id) {
            return Err(CodecError::InvalidValue);
        }
        let url = validate_url(decoder.string()?)?;
        if !urls.insert(url.clone()) {
            return Err(CodecError::InvalidValue);
        }
        let title = bounded_title(decoder.string()?);
        let created_at = decoder.u64()?;
        // Ticks start over with each boot, and earlier versions stored the
        // later boot's smaller tick.
        let updated_at = decoder.u64()?.max(created_at);
        entries.push(Bookmark {
            id,
            url,
            title,
            created_at,
            updated_at,
        });
    }
    decoder.finish()?;
    Ok(entries)
}

fn validate_optional_url(url: Option<String>) -> Result<Option<String>, CodecError> {
    url.map(validate_url).transpose()
}

fn validate_url(url: String) -> Result<String, CodecError> {
    if !is_storable_url(&url) {
        return Err(CodecError::InvalidValue);
    }
    Ok(url)
}

fn is_storable_url(url: &str) -> bool {
    normalize_address(url).is_ok_and(|normalized| normalized == url)
}

fn bounded_title(title: String) -> String {
    crate::history::bounded_text(&title, MAX_HISTORY_TITLE_BYTES)
}

fn fresh() -> RestoredBrowser {
    RestoredBrowser {
        browser: BrowserState::new(),
        navigation_requests: Vec::new(),
        permissions: PermissionBrokerState::new(),
        clipboard: BrowserClipboard::new(),
        downloads: DownloadsState::new(),
        uploads: UploadsState::new(),
        warnings: Vec::new(),
    }
}

#[cfg(test)]
mod recovery_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_state::NavigationEventResult;
    use crate::navigation::NavigationReason;
    use crate::persistence::{StorageRecord, StorageWrite};
    use crate::storage_bundle::{self, MAX_STORAGE_BUNDLE_BYTES};
    use std::collections::HashMap;

    #[derive(Default)]
    struct MemoryStorage {
        records: HashMap<StorageRecord, Vec<u8>>,
    }

    impl BrowserStorage for MemoryStorage {
        fn read_record(&mut self, record: StorageRecord) -> Result<Option<Vec<u8>>, StorageError> {
            Ok(self.records.get(&record).cloned())
        }

        fn write_batch(&mut self, writes: &[StorageWrite]) -> Result<(), StorageError> {
            let staged: Vec<_> = writes
                .iter()
                .map(|write| (write.record, write.bytes.clone()))
                .collect();
            for (record, bytes) in staged {
                self.records.insert(record, bytes);
            }
            Ok(())
        }
    }

    fn populated_browser() -> BrowserState {
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        let first = browser.navigate(tab, "first.example").unwrap();
        assert_eq!(
            browser
                .complete_navigation(tab, first.id, "First", 10)
                .unwrap(),
            NavigationEventResult::Applied
        );
        let bookmark = browser.add_bookmark(tab, 11).unwrap();
        let second = browser.navigate(tab, "second.example").unwrap();
        browser
            .complete_navigation(tab, second.id, "Second", 20)
            .unwrap();
        assert_eq!(bookmark.0, 1);
        browser
    }

    #[test]
    fn history_bookmarks_and_tabs_round_trip_without_restoring_transient_authority() {
        let browser = populated_browser();
        let mut storage = MemoryStorage::default();
        save(&browser, &mut storage).unwrap();
        let restored = restore(&mut storage);
        assert!(restored.warnings.is_empty());
        assert_eq!(restored.browser.tabs().len(), 1);
        assert_eq!(restored.browser.history().len(), 2);
        assert_eq!(restored.browser.bookmarks().entries().len(), 1);
        assert_eq!(restored.navigation_requests.len(), 1);
        assert_eq!(
            restored.navigation_requests[0].reason,
            NavigationReason::Restore
        );
        assert_eq!(
            restored.browser.active_tab().unwrap().navigation().phase(),
            &crate::navigation::NavigationPhase::Loading
        );
        assert!(restored.permissions.requests().is_empty());
        assert_eq!(
            restored.clipboard.status(),
            crate::clipboard::ClipboardStatus::Unavailable
        );
        assert!(restored.downloads.items().is_empty());
        assert!(restored.uploads.sessions().is_empty());
    }

    #[test]
    fn browser_profile_namespace_round_trips_and_v1_sessions_migrate_empty() {
        let mut browser = populated_browser();
        assert!(browser.assign_history_namespace_id(0x1234_5678_9abc_def0));
        let mut storage = MemoryStorage::default();
        save(&browser, &mut storage).unwrap();
        let restored = restore(&mut storage);
        assert_eq!(
            restored.browser.history_namespace_id(),
            0x1234_5678_9abc_def0
        );

        let mut v1_payload = Encoder::new();
        v1_payload.u64(browser.active_tab_id().unwrap().0);
        v1_payload.u16(browser.tabs.len() as u16);
        for tab in &browser.tabs {
            v1_payload.u64(tab.id.0);
            v1_payload
                .optional_string(tab.navigation.current_url())
                .unwrap();
            v1_payload.string(tab.navigation.title()).unwrap();
            v1_payload.u16(tab.history_ids.len() as u16);
            for id in &tab.history_ids {
                v1_payload.u64(id.0);
            }
            v1_payload.u16(
                tab.history_cursor
                    .map(|cursor| cursor as u16)
                    .unwrap_or(u16::MAX),
            );
        }
        let v1_session = encode_record(RecordKind::Session, v1_payload.finish()).unwrap();
        let v1_history = encode_history(browser.history()).unwrap();
        let v1_bookmarks = encode_bookmarks(browser.bookmarks()).unwrap();
        let restored = restore_bytes(Some(&v1_session), Some(&v1_history), Some(&v1_bookmarks));
        assert!(restored.warnings.is_empty());
        assert_eq!(restored.browser.history_namespace_id(), 0);
        assert_eq!(restored.browser.history().len(), browser.history().len());
    }

    #[test]
    fn three_site_acceptance_state_fits_the_guest_snapshot_capacity() {
        let mut browser = populated_browser();
        let tab = browser.active_tab_id().unwrap();
        let third = browser.navigate(tab, "example.net").unwrap();
        browser
            .complete_navigation(tab, third.id, "Example Network", 30)
            .unwrap();

        let mut storage = MemoryStorage::default();
        save(&browser, &mut storage).unwrap();
        let writes = [
            StorageRecord::Session,
            StorageRecord::History,
            StorageRecord::Bookmarks,
        ]
        .into_iter()
        .map(|record| StorageWrite {
            record,
            bytes: storage.records[&record].clone(),
        })
        .collect::<Vec<_>>();

        let bundle = storage_bundle::encode(&writes).unwrap();
        assert!(bundle.len() <= MAX_STORAGE_BUNDLE_BYTES);
    }

    #[test]
    fn corrupt_or_partial_records_reset_safely_without_authority() {
        let browser = populated_browser();
        let session = encode_session(&browser).unwrap();
        let history = encode_history(browser.history()).unwrap();
        let bookmarks = encode_bookmarks(browser.bookmarks()).unwrap();
        let restored = restore_bytes(
            Some(&session[..session.len() - 1]),
            Some(&history),
            Some(&bookmarks),
        );
        assert!(matches!(
            restored.warnings.first(),
            Some(RestoreWarning::CorruptSession(_))
        ));
        assert_eq!(restored.browser.tabs().len(), 1);
        assert!(restored.navigation_requests.is_empty());
        let partial = restore_bytes(Some(&session), None, None);
        assert_eq!(partial.browser.history().len(), 0);
        assert!(partial.warnings.contains(&RestoreWarning::MissingHistory));
        assert!(partial.warnings.contains(&RestoreWarning::MissingBookmarks));
        assert_eq!(partial.browser.tabs().len(), 1);
    }

    #[test]
    fn unsafe_url_and_dangling_history_are_removed_on_recovery() {
        let mut payload = Encoder::new();
        payload.u64(1);
        payload.u16(1);
        payload.u64(1);
        payload
            .optional_string(Some("javascript:alert(1)"))
            .unwrap();
        payload.string("Untrusted").unwrap();
        payload.u16(0);
        payload.u16(u16::MAX);
        let unsafe_session = encode_record(RecordKind::Session, payload.finish()).unwrap();
        let empty_history = encode_history(&[]).unwrap();
        let empty_bookmarks = encode_bookmarks(&BookmarkStore::new()).unwrap();
        let restored = restore_bytes(
            Some(&unsafe_session),
            Some(&empty_history),
            Some(&empty_bookmarks),
        );
        assert!(matches!(
            restored.warnings.first(),
            Some(RestoreWarning::CorruptSession(CodecError::InvalidValue))
        ));

        let mut payload = Encoder::new();
        payload.u64(1);
        payload.u16(1);
        payload.u64(1);
        payload.optional_string(Some("about:blank")).unwrap();
        payload.string("New Tab").unwrap();
        payload.u16(1);
        payload.u64(99);
        payload.u16(0);
        let dangling_session = encode_record(RecordKind::Session, payload.finish()).unwrap();
        let restored = restore_bytes(
            Some(&dangling_session),
            Some(&empty_history),
            Some(&empty_bookmarks),
        );
        assert!(restored
            .warnings
            .contains(&RestoreWarning::HistoryReferencesCleared));
        assert!(!restored.browser.active_tab().unwrap().can_go_back());
    }

    #[test]
    fn a_saved_unknown_position_never_offers_forward() {
        // Earlier versions could save references without a cursor.
        let mut browser = populated_browser();
        browser.tabs[0].history_cursor = None;
        let session = encode_session(&browser).unwrap();
        let history = encode_history(browser.history()).unwrap();
        let bookmarks = encode_bookmarks(browser.bookmarks()).unwrap();
        let mut restored = restore_bytes(Some(&session), Some(&history), Some(&bookmarks)).browser;
        let tab = restored.active_tab_id().unwrap();
        assert_eq!(restored.tab(tab).unwrap().history_ids.len(), 2);
        assert!(!restored.can_go_back(tab));
        assert!(!restored.can_go_forward(tab));
        assert!(restored.go_forward(tab).is_err());
    }

    #[test]
    fn history_and_bookmark_records_reject_wrong_kind_or_truncated_bytes() {
        let browser = populated_browser();
        let history = encode_history(browser.history()).unwrap();
        assert_eq!(decode_bookmarks(&history), Err(CodecError::WrongRecordKind));
        assert!(matches!(
            decode_history(&history[..history.len() - 1]),
            Err(CodecError::Truncated)
        ));
    }
}
