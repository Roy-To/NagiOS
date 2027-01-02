//! What the product does when an event cannot be saved or deleted, driven
//! through its own loop with a storage owner that refuses writes.

use super::*;
use nagi_calendar_core::snapshot::StoreSnapshot;

const ESCAPE: u16 = 1;
const ENTER: u16 = 28;
const Y: u16 = 21;
const E: u16 = 18;
const D: u16 = 32;
const N: u16 = 49;
const A: u16 = 30;
const DOWN: u16 = 108;

const SIZE: (u16, u16) = (320, 200);
const REFUSED: [WriteFailure; 2] = [WriteFailure::NotApplied, WriteFailure::Conflict];

fn shows(frame: &InitialFrame, value: &str, role: ColorRole) -> bool {
    find(frame, value, role).is_some()
}

fn shows_failure(frame: &InitialFrame) -> bool {
    let message = text(Locale::EnUs, "calendar.save_failed");
    shows(frame, message, ColorRole::TextSecondary)
}

fn titles(owner: &MemoryOwner) -> Vec<String> {
    let snapshot = StoreSnapshot::from_bytes(&owner.snapshot.bytes).unwrap();
    let mut titles: Vec<_> = snapshot
        .events
        .iter()
        .map(|event| event.draft.title.clone())
        .collect();
    titles.sort();
    titles
}

#[test]
fn a_refused_new_event_keeps_what_was_typed_and_can_be_saved_again() {
    for refusal in REFUSED {
        let owner = MemoryOwner::failing(stored(1, "").0, &[refusal]);
        let owner = run_product(SIZE, owner, |next_frame| {
            next_frame(&[]);
            next_frame(&[N]);
            next_frame(&[A]);
            next_frame(&[A]);
            let typed = next_frame(&[A]);
            assert!(shows(&typed, "aaa", ColorRole::TextPrimary));
            assert!(!shows_failure(&typed));

            let refused = next_frame(&[ENTER]);
            assert!(
                shows(&refused, "aaa", ColorRole::TextPrimary),
                "{refusal:?}"
            );
            assert!(shows_failure(&refused), "{refusal:?}");

            // Typing on takes the message away and keeps the rest.
            let more = next_frame(&[A]);
            assert!(shows(&more, "aaaa", ColorRole::TextPrimary));
            assert!(!shows_failure(&more));

            let saved = next_frame(&[ENTER]);
            assert!(shows(&saved, "aaaa", ColorRole::TextPrimary));
            assert_hint_readable(&saved, Locale::EnUs, "calendar.detail_hint", "saved");
            next_frame(&[ESCAPE]);
        });
        assert_eq!(owner.writes, 2, "{refusal:?}");
        assert_eq!(titles(&owner), ["Synthetic 1", "aaaa"], "{refusal:?}");
    }
}

/// A Calendar that has used 1,000 event IDs and still has `live` of the events.
fn used_up(live: usize) -> Snapshot {
    let mut store = InMemoryStore::new(FixedClock(1_000_000), SequentialIds::new(), 1_000).unwrap();
    let calendar = store.create_calendar("Synthetic", None).unwrap();
    let day = Schedule::AllDay {
        start: Date::new(2000, 1, 1).unwrap(),
        end_exclusive: Date::new(2100, 1, 1).unwrap(),
    };
    for index in 0..1_000 {
        let draft = EventDraft::new(calendar.id.clone(), "Synthetic", day.clone());
        let event = store.create(draft).unwrap();
        if index >= live {
            store.delete(&event.id, event.revision).unwrap();
        }
    }
    let bytes = store.snapshot().to_bytes().unwrap();
    Snapshot::new(Revision::new(1).unwrap(), bytes)
}

#[test]
fn a_full_calendar_refuses_a_new_event_without_closing() {
    let full = used_up(1_000);
    let bytes = full.bytes.clone();
    let owner = run_product(SIZE, MemoryOwner::new(full), |next_frame| {
        next_frame(&[]);
        next_frame(&[N]);
        next_frame(&[A]);
        let refused = next_frame(&[ENTER]);
        assert!(shows(&refused, "a", ColorRole::TextPrimary));
        assert!(shows_failure(&refused));
        assert!(!shows_failure(&discard(next_frame)));
    });
    assert_eq!(owner.writes, 0);
    assert!(owner.snapshot.bytes == bytes);
}

#[test]
fn deleted_events_leave_room_for_a_new_one() {
    let owner = run_product(SIZE, MemoryOwner::new(used_up(1)), |next_frame| {
        next_frame(&[]);
        next_frame(&[N]);
        next_frame(&[A]);
        let saved = next_frame(&[ENTER]);
        assert!(shows(&saved, "a", ColorRole::TextPrimary));
        assert!(!shows_failure(&saved));
        next_frame(&[ESCAPE]);
    });
    assert_eq!(owner.writes, 1);
    assert_eq!(titles(&owner), ["Synthetic", "a"]);
}

#[test]
fn a_refused_change_keeps_the_edited_title_and_the_stored_one() {
    for refusal in REFUSED {
        let owner = MemoryOwner::failing(stored(1, "").0, &[refusal, refusal]);
        let owner = run_product(SIZE, owner, |next_frame| {
            next_frame(&[]);
            next_frame(&[ENTER]);
            next_frame(&[E]);
            next_frame(&[A]);
            let refused = next_frame(&[ENTER]);
            assert!(shows(&refused, "Synthetic 1a", ColorRole::TextPrimary));
            assert!(shows_failure(&refused), "{refusal:?}");

            // Giving up shows the event as it is stored.
            let detail = discard(next_frame);
            assert!(shows(&detail, "Synthetic 1", ColorRole::TextPrimary));
            assert!(!shows(&detail, "Synthetic 1a", ColorRole::TextPrimary));
            assert!(!shows_failure(&detail));
            next_frame(&[ESCAPE]);
        });
        assert_eq!(owner.writes, 1, "{refusal:?}");
        assert_eq!(titles(&owner), ["Synthetic 1"], "{refusal:?}");
    }
}

#[test]
fn a_refused_delete_says_so_on_the_event_and_can_be_repeated() {
    for refusal in REFUSED {
        let owner = MemoryOwner::failing(stored(2, "").0, &[refusal]);
        let owner = run_product(SIZE, owner, |next_frame| {
            next_frame(&[]);
            let detail = next_frame(&[ENTER]);
            next_frame(&[D]);
            let refused = next_frame(&[Y]);
            assert!(shows(&refused, "Synthetic 1", ColorRole::TextPrimary));
            assert!(shows_failure(&refused), "{refusal:?}");

            // A second press of the confirming key only dismisses the message.
            let dismissed = next_frame(&[ENTER]);
            assert!(dismissed.rgba8 == detail.rgba8, "{refusal:?}");

            next_frame(&[D]);
            let agenda = next_frame(&[Y]);
            assert!(!shows(&agenda, "Synthetic 1", ColorRole::TextPrimary));
            assert!(shows(&agenda, "Synthetic 2", ColorRole::TextPrimary));
        });
        assert_eq!(owner.writes, 2, "{refusal:?}");
        assert_eq!(titles(&owner), ["Synthetic 2"], "{refusal:?}");
    }
}

#[test]
fn other_keys_act_at_once_after_a_refused_delete() {
    let long = vec!["line"; 40].join("\n");
    let owner = MemoryOwner::failing(stored(1, &long).0, &[WriteFailure::NotApplied; 3]);
    let owner = run_product(SIZE, owner, |next_frame| {
        let agenda = next_frame(&[]);
        next_frame(&[ENTER]);
        let scrolled = next_frame(&[DOWN]);
        let question = next_frame(&[D]);

        // The place in the text is kept, and Down moves on from it.
        assert!(shows_failure(&next_frame(&[Y])));
        let further = next_frame(&[DOWN]);
        assert!(!shows_failure(&further));
        assert!(further.rgba8 != scrolled.rgba8);
        assert!(next_frame(&[103]).rgba8 == scrolled.rgba8);

        next_frame(&[D]);
        assert!(shows_failure(&next_frame(&[Y])));
        assert!(next_frame(&[D]).rgba8 == question.rgba8);

        assert!(shows_failure(&next_frame(&[Y])));
        assert!(next_frame(&[ESCAPE]).rgba8 == agenda.rgba8);
    });
    assert_eq!(owner.writes, 3);
}

#[test]
fn an_unknown_outcome_still_closes_the_product() {
    // Offering to save again could store the event twice.
    for (keys, last, stored_titles) in [
        (&[N, A][..], ENTER, &["Synthetic 1", "a"][..]),
        (&[ENTER, D][..], Y, &[][..]),
    ] {
        let owner = MemoryOwner::failing(stored(1, "").0, &[WriteFailure::Unknown]);
        let (owner, ended) = run_product_to_its_end(
            SIZE,
            owner,
            |next_frame| {
                next_frame(&[]);
                for &key in keys {
                    next_frame(&[key]);
                }
            },
            &[last],
        );
        assert!(ended.is_err());
        assert_eq!(owner.writes, 1);
        assert_eq!(titles(&owner), stored_titles);
    }
}

#[test]
fn the_failure_is_readable_wherever_a_delete_can_be_confirmed() {
    let policy = DisplayPolicy::tokyo().unwrap();
    let mut confirmable = 0;
    for description in [
        "",
        "A longer description that takes more than one line here",
    ] {
        let event = stored(1, description).1.remove(0);
        for locale in LOCALES {
            for width in (40..=320).step_by(40) {
                // Every height at which lines are given up, then two with room.
                for height in (12..=64).chain([112, 200]) {
                    let draw =
                        |mode| event_detail(ready(width, height), locale, &event, &policy, mode, 0);
                    if !draw(DetailMode::ConfirmDelete).names_event {
                        continue;
                    }
                    confirmable += 1;
                    let context = format!("{locale:?} {width}x{height}");
                    let failed = draw(DetailMode::DeleteFailed);
                    assert!(failed.names_event, "title: {context}");
                    let message = text(locale, "calendar.save_failed");
                    for line in wrap_hint(message, i32::from(width) - 16)
                        .iter()
                        .flat_map(|line| wrap_text(line, i32::from(width) - 16))
                    {
                        assert!(
                            shows(&failed.frame, line.trim(), ColorRole::TextSecondary),
                            "{line}: {context}"
                        );
                    }
                }
            }
        }
    }
    assert!(confirmable > 400, "{confirmable}");
}

#[test]
fn every_editor_error_is_drawn_in_the_same_place() {
    let editor = editor("Plan", 0);
    for locale in LOCALES {
        for height in [200, 164, 112] {
            let at = |error, key| {
                let frame = event_editor(ready(320, height), locale, &editor, true, Some(error));
                find(&frame, text(locale, key), ColorRole::TextSecondary)
                    .unwrap_or_else(|| panic!("{key}: {locale:?} {height}"))
            };
            let place = at(EditorError::InvalidInput, "calendar.invalid_edit");
            for (error, key) in [
                (EditorError::NotSaved, "calendar.save_failed"),
                (EditorError::EventChanged, "calendar.event_changed"),
                (EditorError::EventDeleted, "calendar.event_deleted"),
                (EditorError::DiscardAsked, "calendar.discard_confirm"),
            ] {
                assert_eq!(at(error, key), place, "{key}");
            }
        }
    }
}

#[test]
fn a_failure_is_exposed_as_an_error_with_the_drawn_message() {
    let error = editor_form(&editor("Plan", 0), Some(EditorError::NotSaved))
        .error
        .unwrap();
    assert_eq!(error.role, AccessibleRole::Alert);
    assert_eq!(error.name.as_str(), "calendar.save_failed");
    let screen = crate::initial_screen::detail_screen(DetailMode::DeleteFailed, false);
    assert_eq!(screen.role, AccessibleRole::Alert);
    assert_eq!(
        screen.description.map(|key| key.as_str()),
        Some("calendar.save_failed")
    );
}
