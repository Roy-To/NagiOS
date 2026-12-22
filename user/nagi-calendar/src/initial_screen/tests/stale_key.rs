//! Keys that were meant for an event another writer changed or deleted before
//! the product handled them.

use super::*;
use nagi_calendar_core::snapshot::StoreSnapshot;

const ESCAPE: u16 = 1;
const ENTER: u16 = 28;
const KEYPAD_ENTER: u16 = 96;
const Y: u16 = 21;
const E: u16 = 18;
const D: u16 = 32;
const N: u16 = 49;
const A: u16 = 30;

const SIZE: (u16, u16) = (320, 200);

type NextFrame<'a> = &'a mut dyn FnMut(&[u16]) -> InitialFrame;

fn shows(frame: &InitialFrame, value: &str) -> bool {
    find(frame, value, ColorRole::TextPrimary).is_some()
}

fn asks_to_delete(frame: &InitialFrame) -> bool {
    let hint = text(Locale::EnUs, "calendar.delete_hint");
    let start = hint.split_inclusive(' ').next().unwrap().trim();
    find(frame, start, ColorRole::TextSecondary).is_some()
}

/// The snapshot after another writer changed the first event.
fn after(snapshot: &Snapshot, change: impl FnOnce(&mut dyn EventStore, Event)) -> Snapshot {
    let mut store = InMemoryStore::new(FixedClock(2_000_000), SequentialIds::new(), 16).unwrap();
    let saved = StoreSnapshot::from_bytes(&snapshot.bytes).unwrap();
    let ids = SequentialIds::after_snapshot(&saved);
    store.restore_snapshot_with_ids(saved, ids).unwrap();
    let calendar = store.list_calendars(16).unwrap().remove(0);
    let first = store.list(&calendar.id, 16).unwrap().remove(0);
    assert_eq!(first.draft.title, "Synthetic 1");
    change(&mut store, first);
    Snapshot::new(
        Revision::new(snapshot.revision.get() + 1).unwrap(),
        store.snapshot().to_bytes().unwrap(),
    )
}

fn renamed(snapshot: &Snapshot) -> Snapshot {
    after(snapshot, |store, event| {
        let mut draft = event.draft.clone();
        draft.title = "Renamed".to_owned();
        store.update(&event.id, event.revision, draft).unwrap();
    })
}

fn deleted(snapshot: &Snapshot) -> Snapshot {
    after(snapshot, |store, event| {
        store.delete(&event.id, event.revision).unwrap();
    })
}

/// Sends `key` so that the product first reads `snapshot` when it handles it.
fn press_as_it_changes(
    next_frame: NextFrame,
    elsewhere: &Elsewhere,
    snapshot: Snapshot,
    key: u16,
) -> InitialFrame {
    *elsewhere.next.lock().unwrap() = Some(snapshot);
    elsewhere.reading.wait();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            elsewhere.reading.wait();
        });
        next_frame(&[key])
    })
}

/// Waits until the product shows `snapshot` without any key.
fn change_on_screen(
    next_frame: NextFrame,
    elsewhere: &Elsewhere,
    snapshot: Snapshot,
) -> InitialFrame {
    *elsewhere.next.lock().unwrap() = Some(snapshot);
    elsewhere.reading.wait();
    elsewhere.reading.wait();
    next_frame(&[])
}

#[test]
fn a_confirmation_never_deletes_an_event_that_changed_since_it_was_shown() {
    for key in [Y, ENTER, KEYPAD_ENTER] {
        let (snapshot, _) = stored(1, "");
        let changed = renamed(&snapshot);
        let bytes = changed.bytes.clone();
        let owner = MemoryOwner::new(snapshot);
        let elsewhere = owner.elsewhere.clone();
        let owner = run_product(SIZE, owner, |next_frame| {
            next_frame(&[]);
            next_frame(&[ENTER]);
            assert!(asks_to_delete(&next_frame(&[D])));
            let detail = press_as_it_changes(next_frame, &elsewhere, changed, key);
            assert!(shows(&detail, "Renamed"), "{key}");
            assert!(!asks_to_delete(&detail), "{key}");
            next_frame(&[ESCAPE]);
        });
        assert_eq!(owner.writes, 0, "{key}");
        assert!(owner.snapshot.bytes == bytes, "{key}");
    }
}

#[test]
fn a_change_takes_the_question_away_and_it_can_be_asked_again() {
    let (snapshot, _) = stored(2, "");
    let changed = renamed(&snapshot);
    let owner = MemoryOwner::new(snapshot);
    let elsewhere = owner.elsewhere.clone();
    let owner = run_product(SIZE, owner, |next_frame| {
        next_frame(&[]);
        next_frame(&[ENTER]);
        assert!(asks_to_delete(&next_frame(&[D])));
        let detail = change_on_screen(next_frame, &elsewhere, changed);
        assert!(shows(&detail, "Renamed") && !asks_to_delete(&detail));

        // Y alone does nothing now, so the next frame is the new question.
        let question = next_frame(&[Y, D]);
        assert!(shows(&question, "Renamed") && asks_to_delete(&question));
        let agenda = next_frame(&[Y]);
        assert!(!shows(&agenda, "Renamed") && shows(&agenda, "Synthetic 2"));
    });
    assert_eq!(owner.writes, 1);
}

#[test]
fn a_change_to_another_event_leaves_the_question() {
    let (snapshot, _) = stored(2, "");
    let changed = after(&snapshot, |store, event| {
        let other = store.list(&event.draft.calendar_id, 16).unwrap().remove(1);
        let mut draft = other.draft.clone();
        draft.title = "Renamed".to_owned();
        store.update(&other.id, other.revision, draft).unwrap();
    });
    let owner = MemoryOwner::new(snapshot);
    let elsewhere = owner.elsewhere.clone();
    let owner = run_product(SIZE, owner, |next_frame| {
        next_frame(&[]);
        next_frame(&[ENTER]);
        next_frame(&[D]);
        let agenda = press_as_it_changes(next_frame, &elsewhere, changed, Y);
        assert!(shows(&agenda, "Renamed") && !shows(&agenda, "Synthetic 1"));
    });
    assert_eq!(owner.writes, 1);
}

#[test]
fn a_key_for_an_event_that_is_gone_only_shows_the_agenda() {
    // The keys before the change, and one that means something else there.
    for keys in [&[ENTER][..], &[ENTER, D][..], &[ENTER, E][..]] {
        for key in [ESCAPE, N, ENTER] {
            let (snapshot, _) = stored(2, "");
            let changed = deleted(&snapshot);
            let owner = MemoryOwner::new(snapshot);
            let elsewhere = owner.elsewhere.clone();
            let owner = run_product(SIZE, owner, |next_frame| {
                next_frame(&[]);
                for key in keys {
                    next_frame(&[*key]);
                }
                let agenda = press_as_it_changes(next_frame, &elsewhere, changed, key);
                assert!(shows(&agenda, "Synthetic 2"), "{keys:?} {key}");
                assert!(!shows(&agenda, "Synthetic 1"), "{keys:?} {key}");
                // The product is still there and takes the next key.
                assert!(shows(&next_frame(&[ENTER]), "Synthetic 2"));
                next_frame(&[ESCAPE]);
            });
            assert_eq!(owner.writes, 0, "{keys:?} {key}");
        }
    }
}

#[test]
fn escape_in_the_editor_of_a_deleted_event_does_not_close_the_calendar() {
    let (snapshot, _) = stored(2, "");
    let changed = deleted(&snapshot);
    let owner = MemoryOwner::new(snapshot);
    let elsewhere = owner.elsewhere.clone();
    let owner = run_product(SIZE, owner, |next_frame| {
        next_frame(&[]);
        next_frame(&[ENTER]);
        next_frame(&[E]);
        next_frame(&[A]);
        *elsewhere.next.lock().unwrap() = Some(changed);
        elsewhere.reading.wait();
        elsewhere.reading.wait();
        // Several idle reads pass before the user gives up.
        std::thread::sleep(Duration::from_millis(350));
        let agenda = next_frame(&[ESCAPE]);
        assert!(shows(&agenda, "Synthetic 2") && !shows(&agenda, "Synthetic 1"));
    });
    assert_eq!(owner.writes, 0);
}
