//! What a restart keeps when a page cannot be stored or a record is lost.

use super::*;
use crate::browser_state::NavigationEventResult;
use crate::history::HistoryEntryId;
use std::collections::HashMap;

const NAMESPACE: u64 = 0x1234_5678_9abc_def0;

#[derive(Default)]
struct MemoryStorage(HashMap<StorageRecord, Vec<u8>>);

impl BrowserStorage for MemoryStorage {
    fn read_record(&mut self, record: StorageRecord) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.0.get(&record).cloned())
    }

    fn write_batch(&mut self, writes: &[StorageWrite]) -> Result<(), StorageError> {
        for write in writes {
            self.0.insert(write.record, write.bytes.clone());
        }
        Ok(())
    }
}

fn visit(browser: &mut BrowserState, url: &str, title: &str, now: u64) {
    let tab = browser.active_tab_id().unwrap();
    let request = browser.navigate(tab, url).unwrap();
    assert_eq!(
        browser.complete_navigation(tab, request.id, title, now),
        Ok(NavigationEventResult::Applied)
    );
}

/// Two visits, the first one bookmarked, with a published history namespace.
fn browser() -> BrowserState {
    let mut browser = BrowserState::new();
    visit(&mut browser, "first.example", "First", 10);
    let tab = browser.active_tab_id().unwrap();
    browser.add_bookmark(tab, 11).unwrap();
    visit(&mut browser, "second.example", "Second", 20);
    assert!(browser.assign_history_namespace_id(NAMESPACE));
    browser
}

fn saved(browser: &BrowserState) -> MemoryStorage {
    let mut storage = MemoryStorage::default();
    save(browser, &mut storage).unwrap();
    storage
}

#[test]
fn a_page_that_cannot_be_stored_does_not_spoil_the_saved_session() {
    for shown in ["data:text/html,hello", "about:srcdoc", "blob:null/1"] {
        let mut browser = browser();
        let tab = browser.active_tab_id().unwrap();
        browser
            .content_navigated(tab, shown, "Generated", 30)
            .unwrap();
        assert_eq!(browser.tab(tab).unwrap().navigation().title(), "Generated");

        let restored = restore(&mut saved(&browser));
        assert_eq!(restored.warnings, [], "{shown}");
        // The tab returns to the visit its Back and Forward position is on.
        let navigation = restored.browser.active_tab().unwrap().navigation();
        assert_eq!(navigation.current_url(), Some("https://second.example/"));
        assert_eq!(navigation.title(), "Second");
        assert!(restored.browser.can_go_back(tab));
        assert_eq!(restored.navigation_requests.len(), 1);
        assert_eq!(
            restored.navigation_requests[0].url,
            "https://second.example/"
        );
        assert_eq!(restored.browser.bookmarks(), browser.bookmarks());
        assert_eq!(restored.browser.history(), browser.history());
    }
}

#[test]
fn a_page_that_cannot_be_stored_without_a_visit_restores_a_new_tab() {
    let mut browser = BrowserState::new();
    let tab = browser.active_tab_id().unwrap();
    browser
        .content_navigated(tab, "data:text/html,hello", "Generated", 1)
        .unwrap();

    let restored = restore(&mut saved(&browser));
    assert_eq!(restored.warnings, []);
    assert_eq!(restored.browser.tabs(), BrowserState::new().tabs());
    assert!(restored.navigation_requests.is_empty());
}

#[test]
fn losing_only_the_session_keeps_bookmarks_and_history() {
    let browser = browser();
    let damage: [fn(&mut MemoryStorage); 2] = [
        |storage| {
            storage.0.remove(&StorageRecord::Session);
        },
        |storage| {
            storage.0.get_mut(&StorageRecord::Session).unwrap().pop();
        },
    ];
    for (damage, expected) in damage.into_iter().zip([
        RestoreWarning::MissingSession,
        RestoreWarning::CorruptSession(CodecError::Truncated),
    ]) {
        let mut storage = saved(&browser);
        damage(&mut storage);
        let mut restored = restore(&mut storage);
        assert_eq!(restored.warnings, [expected]);
        assert_eq!(restored.browser.bookmarks(), browser.bookmarks());
        assert_eq!(restored.browser.history(), browser.history());
        // Open pages are not guessed, and no page loads by itself.
        assert_eq!(restored.browser.tabs(), BrowserState::new().tabs());
        assert!(restored.navigation_requests.is_empty());
        // The namespace was in the lost record, so the profile gets a new one.
        assert_eq!(restored.browser.history_namespace_id(), 0);

        // The host saves right after start; that must not erase what was kept.
        assert!(restored.browser.assign_history_namespace_id(7));
        let again = restore(&mut saved(&restored.browser));
        assert_eq!(again.warnings, []);
        assert_eq!(again.browser.bookmarks(), browser.bookmarks());
        assert_eq!(again.browser.history(), browser.history());
    }
}

#[test]
fn a_visit_after_losing_the_session_gets_an_unused_id() {
    let mut storage = saved(&browser());
    storage.0.remove(&StorageRecord::Session);
    let mut restored = restore(&mut storage).browser;
    visit(&mut restored, "third.example", "Third", 5);
    let ids: Vec<_> = restored.history().iter().map(|entry| entry.id).collect();
    assert_eq!(
        ids,
        [HistoryEntryId(1), HistoryEntryId(2), HistoryEntryId(3)]
    );
    // Earlier visits belong to no open tab.
    let tab = restored.active_tab_id().unwrap();
    assert!(!restored.can_go_back(tab));
}

/// ADR 0067: a visit is published as (namespace, visit ID), so IDs that start
/// over need a new namespace.
#[test]
fn losing_the_history_does_not_reuse_published_visit_identities() {
    let browser = browser();
    let intact = restore(&mut saved(&browser));
    assert_eq!(intact.browser.history_namespace_id(), NAMESPACE);

    for truncate in [false, true] {
        let mut storage = saved(&browser);
        if truncate {
            storage.0.get_mut(&StorageRecord::History).unwrap().pop();
        } else {
            storage.0.remove(&StorageRecord::History);
        }
        let restored = restore(&mut storage);
        assert!(restored.browser.history().is_empty());
        assert_eq!(restored.browser.history_namespace_id(), 0);
        // The open page and the bookmarks are still there.
        assert_eq!(restored.navigation_requests.len(), 1);
        assert_eq!(restored.browser.bookmarks(), browser.bookmarks());
    }
}

#[test]
fn losing_only_bookmarks_keeps_tabs_and_history_across_restarts() {
    let mut browser = browser();
    let first = browser.active_tab_id().unwrap();
    let second = browser.new_tab().unwrap();
    visit(&mut browser, "third.example", "Third", 30);
    let request = browser.go_back(first).unwrap();
    assert_eq!(
        browser.complete_navigation(first, request.id, "First", 40),
        Ok(NavigationEventResult::Applied)
    );

    let intact = restore(&mut saved(&browser));
    assert_eq!(intact.warnings, []);
    for truncate in [false, true] {
        let mut storage = saved(&browser);
        let expected = if truncate {
            storage.0.get_mut(&StorageRecord::Bookmarks).unwrap().pop();
            RestoreWarning::CorruptBookmarks(CodecError::Truncated)
        } else {
            storage.0.remove(&StorageRecord::Bookmarks);
            RestoreWarning::MissingBookmarks
        };

        let mut restored = restore(&mut storage);
        assert_eq!(restored.warnings, [expected]);
        assert!(restored.browser.bookmarks().entries().is_empty());
        assert_eq!(restored.browser.active_tab_id(), Some(second));
        assert_eq!(restored.browser.tabs(), intact.browser.tabs());
        assert_eq!(restored.navigation_requests, intact.navigation_requests);
        assert_eq!(restored.browser.history(), browser.history());
        assert_eq!(restored.browser.history_namespace_id(), NAMESPACE);
        assert!(restored.browser.can_go_forward(first));

        restored.browser.add_bookmark(second, 50).unwrap();
        let mut again = restore(&mut saved(&restored.browser));
        assert_eq!(again.warnings, []);
        let entries = again.browser.bookmarks().entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].url, "https://third.example/");
        assert_eq!(again.browser.active_tab_id(), Some(second));
        assert_eq!(again.browser.tabs(), intact.browser.tabs());
        assert_eq!(again.browser.history(), browser.history());
        assert_eq!(again.browser.history_namespace_id(), NAMESPACE);
        assert_eq!(
            again.browser.go_forward(first).unwrap().url,
            "https://second.example/"
        );
    }
}

/// Times are ticks that start over with each boot.
#[test]
fn bookmarking_a_page_again_after_a_restart_keeps_every_bookmark() {
    let mut browser = browser();
    let tab = browser.active_tab_id().unwrap();
    browser.add_bookmark(tab, 900).unwrap();
    let mut restarted = restore(&mut saved(&browser)).browser;
    let request = restarted.active_tab().unwrap().pending_request().unwrap();
    let id = request.id;
    restarted
        .complete_navigation(tab, id, "Second, renamed", 3)
        .unwrap();
    restarted.add_bookmark(tab, 4).unwrap();

    let restored = restore(&mut saved(&restarted));
    assert_eq!(restored.warnings, []);
    let entries = restored.browser.bookmarks().entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].title, "Second, renamed");
    assert_eq!((entries[1].created_at, entries[1].updated_at), (900, 900));
}

#[test]
fn bookmarks_saved_with_an_earlier_update_time_are_still_read() {
    // Earlier versions stored the restarted tick as it was.
    let mut payload = Encoder::new();
    payload.u16(2);
    for (id, url, created, updated) in [
        (1, "https://first.example/", 900, 4),
        (2, "https://second.example/", 5, 6),
    ] {
        payload.u64(id);
        payload.string(url).unwrap();
        payload.string("Saved").unwrap();
        payload.u64(created);
        payload.u64(updated);
    }
    let bytes = encode_record(RecordKind::Bookmarks, payload.finish()).unwrap();
    let entries = decode_bookmarks(&bytes).unwrap();
    let times: Vec<_> = entries
        .iter()
        .map(|entry| (entry.created_at, entry.updated_at))
        .collect();
    assert_eq!(times, [(900, 900), (5, 6)]);
}
