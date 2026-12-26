use nagi_settings_watch_contract::*;
use std::num::{NonZeroU64, NonZeroUsize};

fn watch(epoch: u64, history: usize) -> SettingsWatch {
    SettingsWatch::new(
        NonZeroU64::new(epoch).unwrap(),
        NonZeroUsize::new(history).unwrap(),
        Settings {
            language: Language::EnUs,
            notifications: true,
            model: ModelPreference::Automatic,
        },
    )
}

#[test]
fn all_three_settings_share_one_ordered_stream_without_noop_events() {
    let mut service = watch(1, 4);
    let initial = service.snapshot();
    assert!(service
        .apply(Update::Notifications(true))
        .unwrap()
        .is_none());
    let updates = [
        Update::Language(Language::JaJp),
        Update::Notifications(false),
        Update::Model(ModelPreference::Lite),
    ];
    let expected: Vec<_> = updates
        .into_iter()
        .map(|update| service.apply(update).unwrap().unwrap())
        .collect();
    assert_eq!(
        service.changes_since(initial.cursor),
        Changes::Events(expected.clone())
    );
    assert_eq!(
        service.changes_since(expected[1].cursor),
        Changes::Events(expected[2..].to_owned())
    );
    assert_eq!(
        service.changes_since(expected[2].cursor),
        Changes::Events(vec![])
    );
    assert_eq!(
        service.snapshot().settings,
        Settings {
            language: Language::JaJp,
            notifications: false,
            model: ModelPreference::Lite,
        }
    );
}

#[test]
fn retention_gap_and_new_incarnation_require_a_fresh_snapshot() {
    let mut service = watch(8, 1);
    let old = service.snapshot();
    let first = service
        .apply(Update::Notifications(false))
        .unwrap()
        .unwrap();
    let second = service
        .apply(Update::Language(Language::JaJp))
        .unwrap()
        .unwrap();
    assert_eq!(
        service.changes_since(old.cursor),
        Changes::Resnapshot(service.snapshot())
    );
    assert_eq!(
        service.changes_since(first.cursor),
        Changes::Events(vec![second])
    );
    let new_owner = watch(9, 1);
    assert_eq!(
        new_owner.changes_since(service.snapshot().cursor),
        Changes::Resnapshot(new_owner.snapshot()),
    );
}
