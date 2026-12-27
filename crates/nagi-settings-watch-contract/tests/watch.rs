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

#[test]
fn a_slow_subscriber_resnapshots_without_disturbing_an_up_to_date_subscriber() {
    let mut service = watch(1, 2);
    let slow = service.snapshot();
    let first = service
        .apply(Update::Notifications(false))
        .unwrap()
        .unwrap();
    let second = service
        .apply(Update::Language(Language::JaJp))
        .unwrap()
        .unwrap();
    let third = service
        .apply(Update::Model(ModelPreference::Lite))
        .unwrap()
        .unwrap();

    let Changes::Resnapshot(recovered) = service.changes_since(slow.cursor) else {
        panic!("the slow subscriber lost the first update");
    };
    assert_eq!(recovered.cursor, third.cursor);
    assert_eq!(
        recovered.settings,
        Settings {
            language: Language::JaJp,
            notifications: false,
            model: ModelPreference::Lite,
        }
    );
    assert_eq!(
        service.changes_since(first.cursor),
        Changes::Events(vec![second, third])
    );
    assert_eq!(
        service.changes_since(recovered.cursor),
        Changes::Events(vec![])
    );

    let next = service.apply(Update::Notifications(true)).unwrap().unwrap();
    assert_eq!(
        service.changes_since(recovered.cursor),
        Changes::Events(vec![next])
    );
    assert_eq!(
        service.changes_since(second.cursor),
        Changes::Events(vec![third, next])
    );
}

#[test]
fn unchanged_settings_do_not_evict_the_only_retained_change() {
    let mut service = watch(1, 1);
    let initial = service.snapshot();
    let language = service
        .apply(Update::Language(Language::JaJp))
        .unwrap()
        .unwrap();
    let changed = service.snapshot();

    for update in [
        Update::Language(Language::JaJp),
        Update::Notifications(true),
        Update::Model(ModelPreference::Automatic),
    ] {
        assert_eq!(service.apply(update), Ok(None));
    }
    assert_eq!(service.snapshot(), changed);
    assert_eq!(
        service.changes_since(initial.cursor),
        Changes::Events(vec![language])
    );

    let back = service
        .apply(Update::Language(Language::EnUs))
        .unwrap()
        .unwrap();
    assert_eq!(service.snapshot().settings, initial.settings);
    assert_ne!(service.snapshot().cursor, initial.cursor);
    assert_eq!(
        service.changes_since(changed.cursor),
        Changes::Events(vec![back])
    );
}

#[test]
fn active_independent_scopes_with_matching_revisions_do_not_share_replay() {
    let mut first = watch(10, 2);
    let mut second = watch(11, 2);
    let original_second = second.snapshot();
    let first_change = first
        .apply(Update::Language(Language::JaJp))
        .unwrap()
        .unwrap();
    let second_change = second.apply(Update::Notifications(false)).unwrap().unwrap();
    let current_first = first.snapshot();
    let current_second = second.snapshot();

    assert_eq!(
        first.changes_since(second_change.cursor),
        Changes::Resnapshot(current_first)
    );
    assert_eq!(
        second.changes_since(first_change.cursor),
        Changes::Resnapshot(current_second)
    );
    assert_eq!(
        second.changes_since(original_second.cursor),
        Changes::Events(vec![second_change])
    );
    assert_eq!(current_first.settings.language, Language::JaJp);
    assert!(current_first.settings.notifications);
    assert_eq!(current_second.settings.language, Language::EnUs);
    assert!(!current_second.settings.notifications);
}

#[test]
fn restart_resnapshots_committed_values_before_replaying_new_changes() {
    let mut previous = watch(1, 2);
    previous.apply(Update::Notifications(false)).unwrap();
    let saved = previous.snapshot();
    let mut restarted = SettingsWatch::new(
        NonZeroU64::new(2).unwrap(),
        NonZeroUsize::new(2).unwrap(),
        saved.settings,
    );
    let first_after_restart = restarted
        .apply(Update::Model(ModelPreference::Standard))
        .unwrap()
        .unwrap();

    let Changes::Resnapshot(recovered) = restarted.changes_since(saved.cursor) else {
        panic!("a cursor from the former service must get a fresh snapshot");
    };
    assert_eq!(recovered.cursor, first_after_restart.cursor);
    assert_eq!(
        recovered.settings,
        Settings {
            notifications: false,
            model: ModelPreference::Standard,
            ..saved.settings
        }
    );

    let next = restarted
        .apply(Update::Language(Language::JaJp))
        .unwrap()
        .unwrap();
    assert_eq!(
        restarted.changes_since(recovered.cursor),
        Changes::Events(vec![next])
    );
}
