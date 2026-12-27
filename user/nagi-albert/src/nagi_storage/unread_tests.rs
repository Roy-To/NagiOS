//! A stored snapshot that could not be read must survive the saves that follow.

use super::*;
use crate::browser_state::BrowserState;
use crate::session::{restore, save, RestoreWarning, RestoredBrowser};

const FAILURES: [(isize, StorageError); 3] = [
    (-1, StorageError::Io),
    (-2, StorageError::Capacity),
    (-3, StorageError::Unavailable),
];

fn visit(browser: &mut BrowserState, url: &str, now: u64) {
    let tab = browser.active_tab_id().unwrap();
    let request = browser.navigate(tab, url).unwrap();
    browser
        .complete_navigation(tab, request.id, "Page", now)
        .unwrap();
}

/// Stores one bookmarked visit and returns the stored bytes.
fn stored_profile() -> Vec<u8> {
    test_service::clear();
    let mut browser = BrowserState::new();
    visit(&mut browser, "https://kept.example/", 1);
    let tab = browser.active_tab_id().unwrap();
    browser.add_bookmark(tab, 2).unwrap();
    assert!(browser.assign_history_namespace_id(0x1111));
    save(&browser, &mut GuestBrowserStorage).unwrap();
    test_service::snapshot().unwrap()
}

/// Starts the browser as the host does: a profile without a namespace gets
/// one and is saved at once.
fn start() -> (RestoredBrowser, Result<(), StorageError>) {
    let mut restored = restore(&mut GuestBrowserStorage);
    let mut first_save = Ok(());
    if restored.browser.history_namespace_id() == 0 {
        assert!(restored.browser.assign_history_namespace_id(0x2222));
        first_save = save(&restored.browser, &mut GuestBrowserStorage);
        if first_save.is_err() {
            restored.browser.clear_history_namespace_id();
        }
    }
    (restored, first_save)
}

#[test]
fn a_profile_that_could_not_be_read_is_not_replaced_by_an_empty_one() {
    for (status, error) in FAILURES {
        let stored = stored_profile();
        test_service::fail_reads_after(0, status);
        let (mut restored, first_save) = start();
        assert_eq!(
            restored.warnings,
            [RestoreWarning::StorageUnavailable(error)]
        );
        assert_eq!(first_save, Err(error));
        assert_eq!(test_service::snapshot().as_ref(), Some(&stored));

        // Readable again: the stored profile is still not this browser's.
        test_service::repair_reads();
        visit(&mut restored.browser, "https://new.example/", 3);
        for _ in 0..2 {
            assert_eq!(
                save(&restored.browser, &mut GuestBrowserStorage),
                Err(StorageError::Unavailable)
            );
            assert_eq!(test_service::snapshot().as_ref(), Some(&stored));
        }

        // The next start has everything.
        restart();
        let (restored, _) = start();
        assert_eq!(restored.warnings, []);
        assert_eq!(restored.browser.history().len(), 1);
        assert_eq!(restored.browser.bookmarks().entries().len(), 1);
        assert_eq!(restored.browser.history_namespace_id(), 0x1111);
    }
}

#[test]
fn one_failed_record_read_protects_the_whole_profile() {
    for successful in 1..3 {
        let stored = stored_profile();
        test_service::fail_reads_after(successful, -1);
        let restored = restore(&mut GuestBrowserStorage);
        assert!(restored.browser.bookmarks().entries().is_empty());
        test_service::repair_reads();
        assert_eq!(
            save(&restored.browser, &mut GuestBrowserStorage),
            Err(StorageError::Unavailable)
        );
        assert_eq!(test_service::snapshot(), Some(stored));
    }
}

#[test]
fn saving_resumes_when_there_was_nothing_to_lose() {
    // Nothing stored, or bytes that no start could restore.
    let mut damaged = stored_profile();
    *damaged.last_mut().unwrap() ^= 1;
    for content in [None, Some(damaged)] {
        test_service::clear();
        restart();
        test_service::set_snapshot(content);
        test_service::fail_reads_after(0, -3);
        let (mut restored, first_save) = start();
        assert_eq!(first_save, Err(StorageError::Unavailable));

        test_service::repair_reads();
        visit(&mut restored.browser, "https://first.example/", 1);
        save(&restored.browser, &mut GuestBrowserStorage).unwrap();
        // Now the stored profile is this browser's, so later saves replace it.
        visit(&mut restored.browser, "https://second.example/", 2);
        save(&restored.browser, &mut GuestBrowserStorage).unwrap();
        let again = restore(&mut GuestBrowserStorage);
        assert_eq!(again.warnings, []);
        assert_eq!(again.browser.history(), restored.browser.history());
    }
}

#[test]
fn a_damaged_profile_that_was_read_is_still_replaced_at_start() {
    let mut damaged = stored_profile();
    damaged.truncate(damaged.len() - 1);
    test_service::set_snapshot(Some(damaged));
    let (restored, first_save) = start();
    assert_eq!(
        restored.warnings,
        [RestoreWarning::StorageUnavailable(StorageError::Io)]
    );
    assert_eq!(first_save, Ok(()));
    let (again, _) = start();
    assert_eq!(again.warnings, []);
    assert_eq!(again.browser.history_namespace_id(), 0x2222);
}

/// The stored profile as a version with another bundle layout would leave it.
fn profile_of_another_version(version: u16) -> Vec<u8> {
    let mut bundle = stored_profile();
    bundle[4..6].copy_from_slice(&version.to_le_bytes());
    bundle
}

#[test]
fn a_profile_of_another_version_is_kept_whether_or_not_the_first_read_fails() {
    for version in [0, 2, u16::MAX] {
        let whole = profile_of_another_version(version);
        // The other layout may be longer or shorter than this one, too.
        let longer = [&whole[..], &[0; 40]].concat();
        let shorter = whole[..8].to_vec();
        for stored in [whole, longer, shorter] {
            for first_read_fails in [false, true] {
                restart();
                test_service::set_snapshot(Some(stored.clone()));
                if first_read_fails {
                    test_service::fail_reads_after(0, -1);
                }
                let (mut restored, first_save) = start();
                assert!(first_save.is_err(), "{version} {first_read_fails}");
                assert_eq!(restored.warnings.len(), 1);
                assert_eq!(test_service::snapshot().as_ref(), Some(&stored));

                test_service::repair_reads();
                visit(&mut restored.browser, "https://new.example/", 3);
                for _ in 0..2 {
                    assert_eq!(
                        save(&restored.browser, &mut GuestBrowserStorage),
                        Err(StorageError::Unavailable),
                        "{version} {first_read_fails}"
                    );
                    assert_eq!(test_service::snapshot().as_ref(), Some(&stored));
                }
            }
        }
    }
}
