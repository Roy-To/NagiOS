//! Fixed-purpose adapter to the Nagi POSIX browser-storage service.

use crate::persistence::{BrowserStorage, StorageError, StorageRecord, StorageWrite};
use crate::storage_bundle::{self, MAX_STORAGE_BUNDLE_BYTES};

#[cfg(target_os = "nagi")]
unsafe extern "C" {
    fn nagi_posix_browser_storage_read(output: *mut u8, capacity: usize) -> isize;
    fn nagi_posix_browser_storage_write(bytes: *const u8, length: usize) -> i32;
}

#[cfg(all(test, not(target_os = "nagi")))]
mod test_service {
    use std::cell::RefCell;

    // One snapshot per test thread keeps tests independent.
    thread_local! {
        static SNAPSHOT: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
    }

    pub fn read(output: &mut [u8]) -> isize {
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

pub(crate) struct GuestBrowserStorage;

impl BrowserStorage for GuestBrowserStorage {
    fn read_record(&mut self, record: StorageRecord) -> Result<Option<Vec<u8>>, StorageError> {
        let mut bundle = vec![0_u8; MAX_STORAGE_BUNDLE_BYTES];
        let length = read_snapshot(&mut bundle);
        if length == -2 {
            return Err(StorageError::Capacity);
        }
        if length == -3 {
            return Err(StorageError::Unavailable);
        }
        if length < 0 {
            return Err(StorageError::Io);
        }
        if length == 0 {
            return Ok(None);
        }
        let length = usize::try_from(length).map_err(|_| StorageError::Io)?;
        let writes = storage_bundle::decode(bundle.get(..length).ok_or(StorageError::Io)?)?;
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

    use crate::bookmarks::MAX_BOOKMARKS;
    use crate::browser_state::BrowserState;
    use crate::session::{encode_bookmarks, encode_history, encode_session, restore, save};
    use crate::tabs::TabId;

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
        assert_eq!(
            restored.browser.history(),
            &browser.history()[browser.history().len() - kept..]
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
    fn capacity_error_keeps_the_previous_snapshot_when_trimming_cannot_help() {
        test_service::clear();
        let mut browser = BrowserState::new();
        let tab = browser.active_tab_id().unwrap();
        visit(&mut browser, tab, "https://small.example/", "Small", 1);
        save(&browser, &mut GuestBrowserStorage).unwrap();
        let before = GuestBrowserStorage
            .read_record(StorageRecord::History)
            .unwrap();

        // Bookmarks alone exceed the snapshot; they are never dropped silently.
        for index in 0..(MAX_BOOKMARKS.min(40)) {
            let url = format!("https://b.example/{index}/{}", "x".repeat(500));
            visit(&mut browser, tab, &url, "B", 10 + index as u64);
            browser.add_bookmark(tab, 10 + index as u64).unwrap();
        }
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
