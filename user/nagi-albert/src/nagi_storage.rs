//! Fixed-purpose adapter to the Nagi POSIX browser-storage service.

use crate::persistence::{BrowserStorage, StorageError, StorageRecord, StorageWrite};
use crate::storage_bundle::{self, MAX_STORAGE_BUNDLE_BYTES};
use std::cell::Cell;

#[cfg(target_os = "nagi")]
unsafe extern "C" {
    fn nagi_posix_browser_storage_read(output: *mut u8, capacity: usize) -> isize;
    fn nagi_posix_browser_storage_write(bytes: *const u8, length: usize) -> i32;
}

#[cfg(all(test, not(target_os = "nagi")))]
mod test_service {
    use std::cell::{Cell, RefCell};

    // One snapshot per test thread keeps tests independent.
    thread_local! {
        static SNAPSHOT: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
        /// Reads that still succeed, and the status of the ones after them.
        static READ_FAILURE: Cell<Option<(usize, isize)>> = const { Cell::new(None) };
    }

    pub fn read(output: &mut [u8]) -> isize {
        match READ_FAILURE.get() {
            Some((0, status)) => return status,
            Some((left, status)) => READ_FAILURE.set(Some((left - 1, status))),
            None => {}
        }
        let Some(snapshot) = SNAPSHOT.with_borrow(Clone::clone) else {
            return 0;
        };
        if snapshot.len() > output.len() {
            return -1;
        }
        output[..snapshot.len()].copy_from_slice(&snapshot);
        snapshot.len() as isize
    }

    pub fn write(bytes: &[u8]) -> i32 {
        SNAPSHOT.set(Some(bytes.to_vec()));
        0
    }

    pub fn clear() {
        SNAPSHOT.set(None);
        READ_FAILURE.set(None);
    }

    pub fn snapshot() -> Option<Vec<u8>> {
        SNAPSHOT.with_borrow(Clone::clone)
    }

    pub fn set_snapshot(bytes: Option<Vec<u8>>) {
        SNAPSHOT.set(bytes);
    }

    pub fn fail_reads_after(successful: usize, status: isize) {
        READ_FAILURE.set(Some((successful, status)));
    }

    pub fn repair_reads() {
        READ_FAILURE.set(None);
    }
}

fn read_snapshot(output: &mut [u8]) -> isize {
    #[cfg(target_os = "nagi")]
    {
        // SAFETY: the service writes only within this fixed-size writable buffer.
        unsafe { nagi_posix_browser_storage_read(output.as_mut_ptr(), output.len()) }
    }
    #[cfg(all(test, not(target_os = "nagi")))]
    {
        test_service::read(output)
    }
    #[cfg(all(not(target_os = "nagi"), not(test)))]
    {
        let _ = output;
        -1
    }
}

fn write_snapshot(bytes: &[u8]) -> i32 {
    #[cfg(target_os = "nagi")]
    {
        // SAFETY: the immutable slice remains valid for the duration of the call.
        unsafe { nagi_posix_browser_storage_write(bytes.as_ptr(), bytes.len()) }
    }
    #[cfg(all(test, not(target_os = "nagi")))]
    {
        test_service::write(bytes)
    }
    #[cfg(all(not(target_os = "nagi"), not(test)))]
    {
        let _ = bytes;
        -1
    }
}

thread_local! {
    /// Whether the browser started without a stored profile that may be intact,
    /// because a read failed or another version wrote it.
    /// The service has one snapshot per process, used from the browser thread.
    static STORED_PROFILE_UNREAD: Cell<bool> = const { Cell::new(false) };
}

/// Forgets a failed read, as a new process does.
#[cfg(test)]
fn restart() {
    STORED_PROFILE_UNREAD.set(false);
}

/// The stored bundle, or `None` when nothing is stored.
fn read_bundle() -> Result<Option<Vec<u8>>, StorageError> {
    let mut bundle = vec![0_u8; MAX_STORAGE_BUNDLE_BYTES];
    let length = match read_snapshot(&mut bundle) {
        -2 => return Err(StorageError::Capacity),
        -3 => return Err(StorageError::Unavailable),
        length => usize::try_from(length).map_err(|_| StorageError::Io)?,
    };
    if length > bundle.len() {
        return Err(StorageError::Io);
    }
    bundle.truncate(length);
    Ok((length > 0).then_some(bundle))
}

/// After a failed read, the saved tabs, history, and bookmarks may be intact
/// while the browser runs without them. Writing is refused until a read shows
/// that nothing is stored or that this version's own bundle is damaged. A
/// bundle of another version is kept for the version that can read it.
fn check_nothing_unread_is_replaced() -> Result<(), StorageError> {
    if !STORED_PROFILE_UNREAD.get() {
        return Ok(());
    }
    if read_bundle()?.is_some_and(|bundle| {
        storage_bundle::is_other_version(&bundle) || storage_bundle::decode(&bundle).is_ok()
    }) {
        return Err(StorageError::Unavailable);
    }
    STORED_PROFILE_UNREAD.set(false);
    Ok(())
}

pub(crate) struct GuestBrowserStorage;

impl BrowserStorage for GuestBrowserStorage {
    fn read_record(&mut self, record: StorageRecord) -> Result<Option<Vec<u8>>, StorageError> {
        let stored = read_bundle().inspect_err(|_| STORED_PROFILE_UNREAD.set(true))?;
        let Some(bundle) = stored else {
            return Ok(None);
        };
        if storage_bundle::is_other_version(&bundle) {
            STORED_PROFILE_UNREAD.set(true);
        }
        let writes = storage_bundle::decode(&bundle)?;
        Ok(writes
            .into_iter()
            .find(|write| write.record == record)
            .map(|write| write.bytes))
    }

    fn fits(&self, writes: &[StorageWrite]) -> bool {
        storage_bundle::encode(writes).is_ok()
    }

    fn write_batch(&mut self, writes: &[StorageWrite]) -> Result<(), StorageError> {
        let bundle = storage_bundle::encode(writes)?;
        check_nothing_unread_is_replaced()?;
        let result = write_snapshot(&bundle);
        match result {
            0 => Ok(()),
            -2 => Err(StorageError::Capacity),
            -3 => Err(StorageError::Unavailable),
            _ => Err(StorageError::Io),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_adapter_round_trips_records_through_one_atomic_snapshot() {
        test_service::clear();
        let mut storage = GuestBrowserStorage;
        let writes = [
            StorageWrite {
                record: StorageRecord::Session,
                bytes: b"session".to_vec(),
            },
            StorageWrite {
                record: StorageRecord::History,
                bytes: b"history".to_vec(),
            },
            StorageWrite {
                record: StorageRecord::Bookmarks,
                bytes: b"bookmarks".to_vec(),
            },
        ];
        storage.write_batch(&writes).unwrap();
        for write in writes {
            assert_eq!(
                storage.read_record(write.record).unwrap(),
                Some(write.bytes)
            );
        }
    }

    use crate::bookmarks::{Bookmark, BookmarkId, BookmarkStore, MAX_BOOKMARK_BYTES};
    use crate::browser_state::BrowserState;
    use crate::session::{
        dispatch_and_save_bookmarks, encode_bookmarks, encode_history, encode_session, restore,
        save, SavedActionError,
    };
    use crate::tabs::TabId;
    use crate::ui::{self, BrowserChromeAction, PageBookmark};

    fn visit(browser: &mut BrowserState, tab: TabId, url: &str, title: &str, now: u64) {
        let request = browser.navigate(tab, url).unwrap();
        browser
            .complete_navigation(tab, request.id, title, now)
            .unwrap();
    }

    /// Two tabs, one bookmark, and more visits than one snapshot can hold.
    fn long_session() -> BrowserState {
        let mut browser = BrowserState::new();
        let first = browser.active_tab_id().unwrap();
        visit(&mut browser, first, "https://first.example/", "最初", 1);
        browser.add_bookmark(first, 2).unwrap();
        let second = browser.new_tab().unwrap();
        for index in 0..600 {
            let url = format!("https://site.example/{index}");
            visit(&mut browser, second, &url, "ページ", 10 + index);
        }
        browser
    }

    /// Presses the star as a host that stores bookmarks does.
    fn press_star(
        browser: &mut BrowserState,
        storage: &mut impl BrowserStorage,
    ) -> Result<(), SavedActionError> {
        let action = match ui::view(browser).page_bookmark {
            PageBookmark::Absent => BrowserChromeAction::AddBookmark,
            PageBookmark::Saved(id) => BrowserChromeAction::RemoveBookmark(id),
            PageBookmark::Unavailable => panic!("no star"),
        };
        dispatch_and_save_bookmarks(browser, storage, action, 50).map(drop)
    }

    fn bookmarks_after_restart() -> Vec<Bookmark> {
        restart();
        let restored = restore(&mut GuestBrowserStorage);
        assert!(restored.warnings.is_empty(), "{:?}", restored.warnings);
        restored.browser.bookmarks().entries().to_vec()
    }

    #[test]
    fn the_star_is_stored_without_another_action_before_exit() {
        test_service::clear();
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        visit(&mut browser, tab, "https://one.example/", "One", 1);
        press_star(&mut browser, &mut GuestBrowserStorage).unwrap();
        assert_eq!(browser.bookmarks().entries().len(), 1);
        assert_eq!(bookmarks_after_restart(), browser.bookmarks().entries());

        press_star(&mut browser, &mut GuestBrowserStorage).unwrap();
        assert!(browser.bookmarks().entries().is_empty());
        assert!(bookmarks_after_restart().is_empty());
    }

    #[test]
    fn the_star_repairs_a_damaged_bookmark_record_without_replacing_the_session() {
        use crate::persistence::CodecError;
        use crate::session::RestoreWarning;

        test_service::clear();
        restart();
        let mut storage = GuestBrowserStorage;
        let mut browser = BrowserState::new();
        let first = browser.active_tab_id().unwrap();
        visit(&mut browser, first, "https://first.example/", "First", 1);
        browser.add_bookmark(first, 2).unwrap();
        let second = browser.new_tab().unwrap();
        visit(&mut browser, second, "https://second.example/", "Second", 3);
        assert!(browser.assign_history_namespace_id(27));
        save(&browser, &mut storage).unwrap();

        // Keep the outer snapshot valid, truncating only the inner bookmark record.
        let mut records = storage_bundle::decode(&test_service::snapshot().unwrap()).unwrap();
        let bookmarks = records
            .iter_mut()
            .find(|write| write.record == StorageRecord::Bookmarks)
            .unwrap();
        assert!(bookmarks.bytes.pop().is_some());
        test_service::set_snapshot(Some(storage_bundle::encode(&records).unwrap()));
        restart();
        let mut restored = restore(&mut storage);
        assert_eq!(
            restored.warnings,
            [RestoreWarning::CorruptBookmarks(CodecError::Truncated)]
        );
        assert_eq!(restored.browser.active_tab_id(), Some(second));
        assert_eq!(restored.navigation_requests.len(), 2);
        assert_eq!(
            ui::view(&restored.browser).page_bookmark,
            PageBookmark::Absent
        );
        press_star(&mut restored.browser, &mut storage).unwrap();

        // The star commits a complete batch before another page action or exit.
        restart();
        let again = restore(&mut storage);
        assert_eq!(again.warnings, []);
        assert_eq!(again.browser.active_tab_id(), Some(second));
        assert_eq!(again.browser.history(), browser.history());
        assert_eq!(again.browser.history_namespace_id(), 27);
        let pages: Vec<_> = again
            .navigation_requests
            .iter()
            .map(|request| (request.tab_id, request.url.as_str()))
            .collect();
        assert_eq!(
            pages,
            [
                (first, "https://first.example/"),
                (second, "https://second.example/"),
            ]
        );
        let bookmarks = again.browser.bookmarks().entries();
        assert_eq!(bookmarks.len(), 1);
        assert_eq!(bookmarks[0].url, "https://second.example/");
    }

    #[test]
    fn a_page_the_shared_storage_has_no_room_for_is_not_added() {
        test_service::clear();
        let mut browser = BrowserState::new();
        let shown = browser.active_tab_id().unwrap();
        let long = format!("https://long.example/{}", "x".repeat(1_500));
        visit(&mut browser, shown, &long, "Long", 1);
        // Tabs fill the storage while the bookmarks stay far below their limit.
        let mut refused = false;
        for index in 0..40 {
            let tab = browser.new_tab().unwrap();
            let url = format!("https://{index}.example/{}", "y".repeat(700));
            visit(&mut browser, tab, &url, "Tab", 2 + index);
            browser.select_tab(shown).unwrap();
            save(&browser, &mut GuestBrowserStorage).expect("the tabs alone fit");
            let stored = test_service::snapshot();
            assert_eq!(ui::view(&browser).page_bookmark, PageBookmark::Absent);
            let before = browser.clone();
            match press_star(&mut browser, &mut GuestBrowserStorage) {
                Ok(()) => press_star(&mut browser, &mut GuestBrowserStorage).unwrap(),
                Err(error) => {
                    assert_eq!(error, SavedActionError::NotSaved(StorageError::Capacity));
                    assert_eq!(browser, before);
                    assert_eq!(test_service::snapshot(), stored);
                    refused = true;
                    break;
                }
            }
        }
        assert!(refused);
        assert!(bookmarks_after_restart().is_empty());
        // Closing tabs makes room for it.
        for tab in browser
            .tabs()
            .iter()
            .map(|tab| tab.id())
            .collect::<Vec<_>>()
        {
            if tab != shown {
                browser.close_tab(tab).unwrap();
            }
        }
        press_star(&mut browser, &mut GuestBrowserStorage).unwrap();
        assert_eq!(bookmarks_after_restart()[0].url, long);
    }

    /// The guest storage while its writes fail.
    struct FailingWrites;

    impl BrowserStorage for FailingWrites {
        fn read_record(&mut self, record: StorageRecord) -> Result<Option<Vec<u8>>, StorageError> {
            GuestBrowserStorage.read_record(record)
        }

        fn write_batch(&mut self, _writes: &[StorageWrite]) -> Result<(), StorageError> {
            Err(StorageError::Io)
        }
    }

    #[test]
    fn a_failed_write_keeps_the_bookmarks_as_they_are_stored() {
        test_service::clear();
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        visit(&mut browser, tab, "https://one.example/", "One", 1);
        press_star(&mut browser, &mut GuestBrowserStorage).unwrap();
        let failed = Err(SavedActionError::NotSaved(StorageError::Io));

        // Neither a removal nor an addition shows a state that is not stored.
        let saved = browser.clone();
        assert_eq!(press_star(&mut browser, &mut FailingWrites), failed);
        assert_eq!(browser, saved);
        visit(&mut browser, tab, "https://two.example/", "Two", 2);
        let shown = browser.clone();
        assert_eq!(press_star(&mut browser, &mut FailingWrites), failed);
        assert_eq!(browser, shown);
        assert_eq!(bookmarks_after_restart(), browser.bookmarks().entries());

        // An action the browser refuses is not written, and others need no write.
        let unknown = BrowserChromeAction::RemoveBookmark(BookmarkId(99));
        assert!(matches!(
            dispatch_and_save_bookmarks(&mut browser, &mut FailingWrites, unknown, 3),
            Err(SavedActionError::Refused(_))
        ));
        let other = BrowserChromeAction::NewTab;
        assert!(dispatch_and_save_bookmarks(&mut browser, &mut FailingWrites, other, 4).is_ok());
    }

    #[test]
    fn long_history_keeps_the_newest_visits_tabs_and_bookmarks_after_restart() {
        test_service::clear();
        let browser = long_session();
        assert!(encode_history(browser.history()).unwrap().len() > MAX_STORAGE_BUNDLE_BYTES);
        save(&browser, &mut GuestBrowserStorage).unwrap();

        let mut restored = restore(&mut GuestBrowserStorage);
        assert!(restored.warnings.is_empty(), "{:?}", restored.warnings);
        let kept = restored.browser.history().len();
        assert!(kept > 100, "{kept}");
        // The page the background tab shows, then the newest visits without gaps.
        let history = browser.history();
        assert_eq!(restored.browser.history()[0], history[0]);
        assert_eq!(
            restored.browser.history()[1..],
            history[history.len() - (kept - 1)..]
        );
        assert_eq!(
            restored.browser.bookmarks().entries(),
            browser.bookmarks().entries()
        );
        assert_eq!(restored.browser.active_tab_id(), browser.active_tab_id());
        for (saved, original) in restored.browser.tabs().iter().zip(browser.tabs()) {
            assert_eq!(saved.id(), original.id());
            assert_eq!(
                saved.navigation().display_url(),
                original.navigation().display_url()
            );
        }
        let active = restored.browser.active_tab_id().unwrap();
        assert_eq!(
            restored.browser.go_back(active).unwrap().url,
            "https://site.example/598"
        );
    }

    fn go_back(browser: &mut BrowserState, tab: TabId, steps: usize) {
        for _ in 0..steps {
            let request = browser.go_back(tab).unwrap();
            browser
                .complete_navigation(tab, request.id, "ページ", 9_000)
                .unwrap();
        }
    }

    /// The guest storage with a smaller limit, in record bytes.
    struct SmallStorage(usize);

    impl BrowserStorage for SmallStorage {
        fn read_record(&mut self, record: StorageRecord) -> Result<Option<Vec<u8>>, StorageError> {
            GuestBrowserStorage.read_record(record)
        }

        fn fits(&self, writes: &[StorageWrite]) -> bool {
            writes.iter().map(|write| write.bytes.len()).sum::<usize>() <= self.0
        }

        fn write_batch(&mut self, writes: &[StorageWrite]) -> Result<(), StorageError> {
            GuestBrowserStorage.write_batch(writes)
        }
    }

    /// Completes the reload that restoring a tab starts, as the engine does.
    fn finish_restore(restored: &mut crate::session::RestoredBrowser) {
        for request in std::mem::take(&mut restored.navigation_requests) {
            restored
                .browser
                .complete_navigation(request.tab_id, request.id, "ページ", 9_500)
                .unwrap();
        }
    }

    #[test]
    fn old_current_pages_keep_their_forward_pages_after_a_trimmed_restart() {
        test_service::clear();
        let mut browser = long_session();
        let background = browser.tabs()[0].id();
        let active = browser.active_tab_id().unwrap();
        go_back(&mut browser, active, 199);
        assert_eq!(
            browser.tab(active).unwrap().navigation().current_url(),
            Some("https://site.example/400")
        );
        // Newer visits elsewhere push the current page out of the newest ones.
        for index in 0..400 {
            let url = format!("https://other.example/{index}");
            visit(&mut browser, background, &url, "ページ", 700 + index);
        }
        go_back(&mut browser, background, 199);
        let newest = browser.history().last().unwrap().id;
        save(&browser, &mut GuestBrowserStorage).unwrap();

        let mut restored = restore(&mut GuestBrowserStorage);
        assert!(restored.warnings.is_empty(), "{:?}", restored.warnings);
        finish_restore(&mut restored);
        let restored = &mut restored.browser;
        assert_eq!(restored.history().last().unwrap().id, newest);
        assert!(restored
            .history()
            .windows(2)
            .all(|pair| pair[0].id < pair[1].id));
        assert!(restored
            .history()
            .iter()
            .any(|entry| entry.url == "https://site.example/400"));
        assert_eq!(
            restored.tab(active).unwrap().navigation().current_url(),
            Some("https://site.example/400")
        );

        let first_left = restored
            .history()
            .iter()
            .find(|entry| {
                entry
                    .url
                    .strip_prefix("https://other.example/")
                    .is_some_and(|index| index.parse::<u32>().unwrap() > 200)
            })
            .unwrap()
            .url
            .clone();
        assert_eq!(
            restored.tab(background).unwrap().navigation().current_url(),
            Some("https://other.example/200")
        );
        assert_eq!(restored.go_forward(background).unwrap().url, first_left);
    }

    #[test]
    fn a_shown_page_that_cannot_be_kept_leaves_no_unreachable_pages() {
        test_service::clear();
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        // The tab stores this address once; its history entry would not fit too.
        let mut storage = SmallStorage(2_400);
        let long = format!("https://long.example/{}", "x".repeat(1_500));
        visit(&mut browser, tab, &long, "Long", 1);
        visit(&mut browser, tab, "https://two.example/", "Two", 2);
        visit(&mut browser, tab, "https://three.example/", "Three", 3);
        go_back(&mut browser, tab, 2);
        save(&browser, &mut storage).unwrap();

        let mut restored = restore(&mut storage);
        finish_restore(&mut restored);
        let restored = &mut restored.browser;
        assert_eq!(restored.history().len(), 2);
        assert_eq!(
            restored.tab(tab).unwrap().navigation().current_url(),
            Some(long.as_str())
        );
        // Where the shown page belongs among the pages left is not known.
        assert!(restored.tab(tab).unwrap().history_ids.is_empty());
        assert!(!restored.can_go_back(tab));
        assert!(!restored.can_go_forward(tab));
    }

    #[test]
    fn saved_history_uses_the_available_space() {
        test_service::clear();
        let browser = long_session();
        save(&browser, &mut GuestBrowserStorage).unwrap();
        let mut snapshot = vec![0; MAX_STORAGE_BUNDLE_BYTES];
        let used = usize::try_from(test_service::read(&mut snapshot)).unwrap();
        // One more visit needs its record plus a reference from its tab.
        let one_visit = encode_history(&browser.history()[1..2]).unwrap().len();
        assert!(used + one_visit > MAX_STORAGE_BUNDLE_BYTES, "{used}");
    }

    #[test]
    fn visit_ids_are_not_reused_after_a_trimmed_history_is_restored() {
        test_service::clear();
        let browser = long_session();
        let newest = browser.history().last().unwrap().id;
        save(&browser, &mut GuestBrowserStorage).unwrap();

        let mut restored = restore(&mut GuestBrowserStorage).browser;
        let tab = restored.active_tab_id().unwrap();
        visit(&mut restored, tab, "https://next.example/", "Next", 9_000);
        assert!(restored.history().last().unwrap().id > newest);
    }

    #[test]
    fn history_that_fits_is_saved_unchanged() {
        test_service::clear();
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        visit(&mut browser, tab, "https://one.example/", "One", 1);
        visit(&mut browser, tab, "https://two.example/", "Two", 2);
        save(&browser, &mut GuestBrowserStorage).unwrap();
        for (record, expected) in [
            (StorageRecord::Session, encode_session(&browser)),
            (StorageRecord::History, encode_history(browser.history())),
            (
                StorageRecord::Bookmarks,
                encode_bookmarks(browser.bookmarks()),
            ),
        ] {
            assert_eq!(
                GuestBrowserStorage.read_record(record).unwrap(),
                Some(expected.unwrap())
            );
        }
    }

    #[test]
    fn as_many_bookmarks_as_can_be_added_are_saved_with_the_tabs_and_history() {
        for (address, title) in [(12, 10), (200, 100), (2_000, 500)] {
            test_service::clear();
            let mut browser = long_session();
            let tab = browser.active_tab_id().unwrap();
            let title = "t".repeat(title);
            let mut refused = 0;
            for index in 0..300 {
                let url = format!("https://b.example/{index}/{}", "x".repeat(address));
                visit(&mut browser, tab, &url, &title, 1_000 + index);
                refused += usize::from(browser.add_bookmark(tab, 1_000 + index).is_err());
            }
            assert!(refused > 0);
            // The stored record is what the limit counts, plus its header.
            let stored = encode_bookmarks(browser.bookmarks()).unwrap().len();
            let empty = encode_bookmarks(&BookmarkStore::new()).unwrap().len();
            let entry = 28 + format!("https://b.example/100/{}", "x".repeat(address)).len();
            assert!(stored - empty <= MAX_BOOKMARK_BYTES);
            assert!(stored - empty + entry + title.len() > MAX_BOOKMARK_BYTES);

            save(&browser, &mut GuestBrowserStorage).unwrap();
            let restored = restore(&mut GuestBrowserStorage).browser;
            assert_eq!(restored.bookmarks(), browser.bookmarks());
            assert_eq!(restored.tabs().len(), browser.tabs().len());
            assert_eq!(restored.history().last(), browser.history().last());
        }
    }

    #[test]
    fn capacity_error_keeps_the_previous_snapshot_when_trimming_cannot_help() {
        test_service::clear();
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        visit(&mut browser, tab, "https://small.example/", "Small", 1);
        save(&browser, &mut GuestBrowserStorage).unwrap();
        let before = GuestBrowserStorage
            .read_record(StorageRecord::History)
            .unwrap();

        // Bookmarks from before the size limit alone exceed the snapshot; they
        // are never dropped silently.
        let entries = (0..40).map(|index| Bookmark {
            id: BookmarkId(index + 1),
            url: format!("https://b.example/{index}/{}", "x".repeat(500)),
            title: "B".to_owned(),
            created_at: 10 + index,
            updated_at: 10 + index,
        });
        browser.bookmarks = BookmarkStore::from_entries(entries.collect()).unwrap();
        assert_eq!(
            save(&browser, &mut GuestBrowserStorage),
            Err(StorageError::Capacity)
        );
        assert_eq!(
            GuestBrowserStorage
                .read_record(StorageRecord::History)
                .unwrap(),
            before
        );
    }
}

#[cfg(test)]
mod unread_tests;
