use super::*;

const OWNER_KEY: ObjectId = ObjectId(9476);
const DARK_JAPANESE: Preferences = Preferences {
    locale: Locale::JaJp,
    theme: ThemeMode::Dark,
};

#[derive(Default)]
struct IssuedSnapshot {
    snapshot: Option<Snapshot>,
    writes: usize,
    publish_unknown: bool,
}

impl SnapshotStorage for IssuedSnapshot {
    type Error = ();

    fn read(&self, key: ObjectId) -> Result<Option<Snapshot>, Self::Error> {
        assert_eq!(key, OWNER_KEY);
        Ok(self.snapshot.clone())
    }

    fn compare_and_replace(
        &mut self,
        key: ObjectId,
        expected: Option<Revision>,
        bytes: &[u8],
    ) -> ConditionalWriteOutcome<Self::Error> {
        assert_eq!(key, OWNER_KEY);
        self.writes += 1;
        let current = self.snapshot.as_ref().map(|snapshot| snapshot.revision);
        if current != expected {
            return ConditionalWriteOutcome::Conflict {
                current_revision: current,
            };
        }
        let revision = Revision::new(current.map_or(1, |revision| revision.get() + 1)).unwrap();
        self.snapshot = Some(Snapshot::new(revision, bytes.to_vec()));
        if self.publish_unknown {
            ConditionalWriteOutcome::OutcomeUnknown { error: () }
        } else {
            ConditionalWriteOutcome::Applied { revision }
        }
    }
}

#[derive(Default)]
struct IssuedSettingsScope {
    storage: IssuedSnapshot,
    callbacks: usize,
    denied: bool,
}

impl SettingsSnapshotScope for IssuedSettingsScope {
    type StorageError = ();
    type ScopeError = ();

    fn with_settings_storage<R, F>(&mut self, operation: F) -> Result<R, Self::ScopeError>
    where
        F: FnOnce(ObjectId, &mut dyn SnapshotStorage<Error = Self::StorageError>) -> R,
    {
        self.callbacks += 1;
        if self.denied {
            return Err(());
        }
        Ok(operation(OWNER_KEY, &mut self.storage))
    }
}

#[test]
fn saves_and_reopens_the_issued_settings_object() {
    let mut storage = IssuedSnapshot::default();
    let mut settings = ObservedPreferences::default();
    assert_eq!(
        settings.reload(OWNER_KEY, &storage),
        Ok(ReadPreferences::Missing)
    );
    assert_eq!(
        settings.save(OWNER_KEY, &mut storage, DARK_JAPANESE, None),
        Ok(Revision::new(1).unwrap())
    );

    let mut reopened = ObservedPreferences::default();
    assert_eq!(
        reopened.reload(OWNER_KEY, &storage),
        Ok(ReadPreferences::Restored {
            preferences: DARK_JAPANESE,
            invalid_locale: false,
            invalid_theme: false,
        })
    );
    assert_eq!(storage.writes, 1);
    assert_eq!(
        reopened.save(OWNER_KEY, &mut storage, DARK_JAPANESE, None),
        Ok(Revision::new(2).unwrap())
    );
}

#[test]
fn every_preference_pair_round_trips_across_snapshot_replacements() {
    let choices = [Locale::EnUs, Locale::JaJp]
        .map(|locale| {
            [ThemeMode::Light, ThemeMode::Dark].map(|theme| Preferences { locale, theme })
        })
        .concat();
    for &first in &choices {
        for &next in &choices {
            let mut store = SettingsStore::new(IssuedSettingsScope::default());
            assert_eq!(store.reload(), Ok(ReadPreferences::Missing));
            for (index, preferences) in [first, next].into_iter().enumerate() {
                let revision = Revision::new(index as u64 + 1).unwrap();
                assert_eq!(store.save(preferences), Ok(revision));
                let saved = store.scope.storage.snapshot.clone().unwrap();
                assert_eq!(saved.revision, revision);

                // Discard the last observation so readback must use the issued snapshot.
                store = SettingsStore::new(store.scope);
                assert_eq!(
                    store.reload(),
                    Ok(ReadPreferences::Restored {
                        preferences,
                        invalid_locale: false,
                        invalid_theme: false,
                    })
                );
                assert_eq!(store.scope.storage.snapshot, Some(saved));
                assert_eq!(store.scope.storage.writes, index + 1);
            }
        }
    }
}

#[test]
fn truncated_and_single_bit_corruptions_reject_reload_and_block_replacement() {
    let (revision, bytes) = encode_replacement(None, Locale::JaJp, ThemeMode::Dark).unwrap();
    let revision = Revision::new(revision.get()).unwrap();
    let check = |damaged: Vec<u8>| {
        let snapshot = Snapshot::new(revision, damaged);
        let mut scope = IssuedSettingsScope::default();
        scope.storage.snapshot = Some(snapshot.clone());
        let mut store = SettingsStore::new(scope);
        // A revision bit flip can preserve the payload checksum but not the owner revision.
        let result = store.reload();
        assert!(
            matches!(
                result,
                Err(
                    PreferencesError::Invalid(DecodeError::Corrupt | DecodeError::PayloadTooLarge)
                        | PreferencesError::RevisionMismatch
                )
            ),
            "unexpected reload {result:?} for {snapshot:?}"
        );
        assert_eq!(
            store.save(DARK_JAPANESE),
            Err(PreferencesError::ReloadRequired)
        );
        assert_eq!(store.scope.storage.writes, 0);
        assert_eq!(store.scope.storage.snapshot, Some(snapshot));
    };
    for offset in 0..bytes.len() {
        check(bytes[..offset].to_vec());
        for bit in 0..8 {
            let mut damaged = bytes.clone();
            damaged[offset] ^= 1 << bit;
            check(damaged);
        }
    }
}

#[test]
fn settings_store_uses_only_the_owner_issued_scope_for_snapshot_io() {
    let mut settings = SettingsStore::new(IssuedSettingsScope::default());

    assert_eq!(settings.reload(), Ok(ReadPreferences::Missing));
    assert_eq!(settings.save(DARK_JAPANESE), Ok(Revision::new(1).unwrap()));
    assert_eq!(
        settings.reload(),
        Ok(ReadPreferences::Restored {
            preferences: DARK_JAPANESE,
            invalid_locale: false,
            invalid_theme: false,
        })
    );

    assert_eq!(settings.scope.callbacks, 3);
    assert_eq!(settings.scope.storage.writes, 1);
}

#[test]
fn conflict_requires_reload_before_another_write() {
    let mut storage = IssuedSnapshot::default();
    let mut first = ObservedPreferences::default();
    let mut stale = ObservedPreferences::default();
    first.reload(OWNER_KEY, &storage).unwrap();
    stale.reload(OWNER_KEY, &storage).unwrap();
    first
        .save(OWNER_KEY, &mut storage, DARK_JAPANESE, None)
        .unwrap();
    assert_eq!(
        stale.save(OWNER_KEY, &mut storage, DARK_JAPANESE, None),
        Err(PreferencesError::Conflict)
    );
    assert_eq!(
        stale.save(OWNER_KEY, &mut storage, DARK_JAPANESE, None),
        Err(PreferencesError::ReloadRequired)
    );
    assert_eq!(storage.writes, 2);
}

#[test]
fn visible_bytes_do_not_turn_an_unknown_save_into_success() {
    let mut storage = IssuedSnapshot {
        publish_unknown: true,
        ..Default::default()
    };
    let mut settings = ObservedPreferences::default();
    settings.reload(OWNER_KEY, &storage).unwrap();
    assert_eq!(
        settings.save(OWNER_KEY, &mut storage, DARK_JAPANESE, None),
        Err(PreferencesError::OutcomeUnknown)
    );
    assert_eq!(
        settings.save(OWNER_KEY, &mut storage, DARK_JAPANESE, None),
        Err(PreferencesError::ReloadRequired)
    );
    assert_eq!(
        settings.reload(OWNER_KEY, &storage),
        Ok(ReadPreferences::Restored {
            preferences: DARK_JAPANESE,
            invalid_locale: false,
            invalid_theme: false,
        })
    );
    assert_eq!(storage.writes, 1);
}

#[test]
fn invalid_snapshot_cannot_be_replaced_as_if_missing() {
    let (_, bytes) = encode_replacement(None, Locale::JaJp, ThemeMode::Dark).unwrap();
    for (bytes, error) in [
        (
            b"invalid".to_vec(),
            PreferencesError::Invalid(DecodeError::Corrupt),
        ),
        (bytes, PreferencesError::RevisionMismatch),
    ] {
        let mut storage = IssuedSnapshot {
            snapshot: Some(Snapshot::new(Revision::new(2).unwrap(), bytes)),
            ..Default::default()
        };
        let mut settings = ObservedPreferences::default();
        assert_eq!(settings.reload(OWNER_KEY, &storage), Err(error));
        assert_eq!(
            settings.save(OWNER_KEY, &mut storage, DARK_JAPANESE, None),
            Err(PreferencesError::ReloadRequired)
        );
        assert_eq!(storage.writes, 0);
    }
}

#[test]
fn reads_and_writes_profile_choices_through_the_same_issued_snapshot() {
    let mut store = SettingsStore::new(IssuedSettingsScope::default());
    let defaults = Settings {
        language: Language::JaJp,
        notifications: false,
        model: ModelPreference::Automatic,
    };
    assert_eq!(store.read_profile_settings(Locale::JaJp), Ok(defaults));
    assert_eq!(store.save(DARK_JAPANESE), Ok(Revision::new(1).unwrap()));

    let mut reopened = SettingsStore::new(store.scope);
    assert_eq!(reopened.read_profile_settings(Locale::EnUs), Ok(defaults));
    assert_eq!(
        reopened.save_profile_choice(Locale::EnUs, ProfileChoiceUpdate::Notifications(true)),
        Ok(Revision::new(2).unwrap())
    );
    assert_eq!(
        reopened.save_profile_choice(
            Locale::EnUs,
            ProfileChoiceUpdate::Model(ModelPreference::Lite)
        ),
        Ok(Revision::new(3).unwrap())
    );

    let mut restarted = SettingsStore::new(reopened.scope);
    assert_eq!(
        restarted.read_profile_settings(Locale::EnUs),
        Ok(Settings {
            language: Language::JaJp,
            notifications: true,
            model: ModelPreference::Lite,
        })
    );
    assert_eq!(
        restarted.reload(),
        Ok(ReadPreferences::Restored {
            preferences: DARK_JAPANESE,
            invalid_locale: false,
            invalid_theme: false,
        })
    );
}

#[test]
fn notification_focus_limits_presentation_without_changing_the_saved_preference() {
    let (mut watch, _) = ProfileSettingsWatch::open(
        IssuedSettingsScope::default(),
        NonZeroU64::MIN,
        Locale::EnUs,
    )
    .unwrap();
    assert_eq!(watch.observed_notification_focus(), Ok(false));

    for (update, notifications, presentation) in [
        (ProfileChoiceUpdate::Notifications(true), true, true),
        (ProfileChoiceUpdate::NotificationFocus(true), true, false),
        (ProfileChoiceUpdate::NotificationFocus(false), true, true),
        (ProfileChoiceUpdate::Notifications(false), false, false),
    ] {
        watch
            .store
            .save_profile_choice(Locale::EnUs, update)
            .unwrap();
        let observed = watch.snapshot().unwrap();
        assert_eq!(observed.settings.notifications, notifications);
        assert_eq!(
            observed.settings.notifications && watch.observed_notification_focus() == Ok(false),
            presentation
        );
    }
}

#[test]
fn unknown_profile_choice_write_needs_canonical_readback_before_saving() {
    let mut store = SettingsStore::new(IssuedSettingsScope::default());
    store.read_profile_settings(Locale::EnUs).unwrap();
    store.scope.storage.publish_unknown = true;
    let update = ProfileChoiceUpdate::Model(ModelPreference::Standard);
    assert_eq!(
        store.save_profile_choice(Locale::EnUs, update),
        Err(PreferencesError::OutcomeUnknown)
    );
    assert_eq!(
        store.save_profile_choice(Locale::EnUs, update),
        Err(PreferencesError::ReloadRequired)
    );
    assert_eq!(store.scope.storage.writes, 1);
    assert_eq!(
        store.read_profile_settings(Locale::EnUs).unwrap().model,
        ModelPreference::Standard
    );
}

#[test]
fn the_profile_watch_publishes_only_authorized_committed_values() {
    let (mut watch, _) = ProfileSettingsWatch::open(
        IssuedSettingsScope::default(),
        NonZeroU64::new(7).unwrap(),
        Locale::EnUs,
    )
    .unwrap();
    let initial = watch.snapshot().unwrap();
    watch.store.save(DARK_JAPANESE).unwrap();
    watch.refresh_preferences().unwrap();
    watch
        .store
        .save_profile_choice(Locale::EnUs, ProfileChoiceUpdate::Notifications(true))
        .unwrap();
    watch.refresh_preferences().unwrap();
    watch.store.scope.storage.publish_unknown = true;
    assert_eq!(
        watch.store.save_profile_choice(
            Locale::EnUs,
            ProfileChoiceUpdate::Model(ModelPreference::Lite)
        ),
        Err(PreferencesError::OutcomeUnknown)
    );
    watch.store.scope.denied = true;
    assert_eq!(
        watch.changes_since(initial.cursor),
        Err(PreferencesError::Unavailable)
    );
    watch.store.scope.denied = false;
    let Changes::Events(events) = watch.changes_since(initial.cursor).unwrap() else {
        panic!("expected one ordered stream of changes");
    };
    assert_eq!(
        events.iter().map(|event| event.update).collect::<Vec<_>>(),
        vec![
            Update::Language(Language::JaJp),
            Update::Notifications(true),
            Update::Model(ModelPreference::Lite)
        ]
    );
    let current = watch.snapshot().unwrap().cursor;
    assert_eq!(watch.changes_since(current), Ok(Changes::Events(vec![])));

    let (mut reopened, _) =
        ProfileSettingsWatch::open(watch.store.scope, NonZeroU64::new(8).unwrap(), Locale::EnUs)
            .unwrap();
    assert_eq!(
        reopened.changes_since(current),
        Ok(Changes::Resnapshot(reopened.snapshot().unwrap()))
    );
}

#[test]
fn a_gap_in_storage_revisions_requires_a_fresh_profile_snapshot() {
    let (mut watch, _) = ProfileSettingsWatch::open(
        IssuedSettingsScope::default(),
        NonZeroU64::new(9).unwrap(),
        Locale::EnUs,
    )
    .unwrap();
    let initial = watch.snapshot().unwrap();
    for enabled in [true, false] {
        watch
            .store
            .save_profile_choice(Locale::EnUs, ProfileChoiceUpdate::Notifications(enabled))
            .unwrap();
    }

    let Changes::Resnapshot(replacement) = watch.changes_since(initial.cursor).unwrap() else {
        panic!("two unseen saves must not look like an uninterrupted stream");
    };
    assert_ne!(replacement.cursor, initial.cursor);
    assert_eq!(replacement.settings, initial.settings);
    assert_eq!(
        watch.changes_since(replacement.cursor),
        Ok(Changes::Events(vec![]))
    );

    watch
        .store
        .save_profile_choice(Locale::EnUs, ProfileChoiceUpdate::Notifications(true))
        .unwrap();
    let Changes::Events(updates) = watch.changes_since(replacement.cursor).unwrap() else {
        panic!("a consecutive save should continue the stream");
    };
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].update, Update::Notifications(true));
    assert!(matches!(
        watch.changes_since(initial.cursor),
        Ok(Changes::Resnapshot(_))
    ));
}

#[test]
fn a_missing_confirmed_write_forces_resnapshot_even_when_the_tail_matches() {
    let (mut watch, _) = ProfileSettingsWatch::open(
        IssuedSettingsScope::default(),
        NonZeroU64::new(12).unwrap(),
        Locale::EnUs,
    )
    .unwrap();
    let initial = watch.snapshot().unwrap();
    let mut commits = Vec::new();
    for choice in [
        ProfileChoiceUpdate::Notifications(true),
        ProfileChoiceUpdate::Model(ModelPreference::Lite),
        ProfileChoiceUpdate::Notifications(false),
    ] {
        let revision = watch
            .store
            .save_profile_choice(Locale::EnUs, choice)
            .unwrap();
        let saved = watch.store.scope.storage.snapshot.as_ref().unwrap();
        commits.push(ConfirmedSettingsCommit::from_applied(revision.get(), &saved.bytes).unwrap());
    }
    // The newest commit still matches storage, but an interior revision
    // was lost before the subscriber received the batch.
    commits.remove(1);
    watch.refresh_confirmed(&commits).unwrap();

    let Changes::Resnapshot(replacement) = watch.changes_since(initial.cursor).unwrap() else {
        panic!("a missing revision must prevent replay of the two notification changes");
    };
    assert_ne!(replacement.cursor, initial.cursor);
    assert_eq!(replacement.settings.language, Language::EnUs);
    assert!(!replacement.settings.notifications);
    assert_eq!(replacement.settings.model, ModelPreference::Lite);
    assert_eq!(
        watch.changes_since(replacement.cursor),
        Ok(Changes::Events(vec![]))
    );

    watch
        .store
        .save_profile_choice(
            Locale::EnUs,
            ProfileChoiceUpdate::Model(ModelPreference::Standard),
        )
        .unwrap();
    let Changes::Events(events) = watch.changes_since(replacement.cursor).unwrap() else {
        panic!("a later confirmed value must continue from the replacement cursor");
    };
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].update, Update::Model(ModelPreference::Standard));
}

#[test]
fn an_unrecognized_saved_locale_cannot_confirm_a_queued_language_change() {
    let (mut watch, _) = ProfileSettingsWatch::open(
        IssuedSettingsScope::default(),
        NonZeroU64::MIN,
        Locale::EnUs,
    )
    .unwrap();
    let initial = watch.snapshot().unwrap();
    watch.store.save(DARK_JAPANESE).unwrap();
    let language = watch.store.scope.storage.snapshot.clone().unwrap();
    watch
        .store
        .save_profile_choice(Locale::EnUs, ProfileChoiceUpdate::Notifications(true))
        .unwrap();
    let notifications = watch.store.scope.storage.snapshot.clone().unwrap();
    let commits = [language, notifications].map(|snapshot| {
        ConfirmedSettingsCommit::from_applied(snapshot.revision.get(), &snapshot.bytes).unwrap()
    });
    // A replacement at the same revision has no recognized language. Its
    // notification value alone cannot confirm the queued Japanese settings.
    let revision = NonZeroU64::new(2).unwrap();
    let bytes = super::super::codec::encode_container(
        revision,
        br#"{"schema":1,"locale":"unknown","theme":"dark","notifications_enabled":true}"#,
    )
    .unwrap();
    watch.store.scope.storage.snapshot = Some(Snapshot::new(Revision::new(2).unwrap(), bytes));
    watch.refresh_confirmed(&commits).unwrap();
    let Changes::Resnapshot(current) = watch.changes_since(initial.cursor).unwrap() else {
        panic!("unconfirmed history must be replaced with the current values");
    };
    assert_eq!(current.settings.language, Language::EnUs);
    assert!(current.settings.notifications);
    assert_eq!(current.settings.model, ModelPreference::Automatic);

    watch
        .store
        .save_profile_choice(
            Locale::EnUs,
            ProfileChoiceUpdate::Model(ModelPreference::Lite),
        )
        .unwrap();
    let Changes::Events(events) = watch.changes_since(current.cursor).unwrap() else {
        panic!("the new model preference must follow the recovered snapshot");
    };
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].update, Update::Model(ModelPreference::Lite));
}

#[test]
fn consecutive_confirmed_saves_replay_in_owner_order_after_one_authorized_read() {
    let (mut watch, _) = ProfileSettingsWatch::open(
        IssuedSettingsScope::default(),
        NonZeroU64::new(10).unwrap(),
        Locale::EnUs,
    )
    .unwrap();
    let before = watch.snapshot().unwrap();
    let mut commits = Vec::new();
    for choice in [
        ProfileChoiceUpdate::Notifications(true),
        ProfileChoiceUpdate::Model(ModelPreference::Lite),
        ProfileChoiceUpdate::Notifications(false),
    ] {
        let revision = watch
            .store
            .save_profile_choice(Locale::EnUs, choice)
            .unwrap();
        let snapshot = watch.store.scope.storage.snapshot.as_ref().unwrap();
        commits
            .push(ConfirmedSettingsCommit::from_applied(revision.get(), &snapshot.bytes).unwrap());
    }
    watch.store.scope.denied = true;
    assert_eq!(
        watch.refresh_confirmed(&commits),
        Err(PreferencesError::Unavailable)
    );
    assert_eq!(watch.changes.snapshot(), before);
    watch.store.scope.denied = false;
    watch.refresh_confirmed(&commits).unwrap();
    let Changes::Events(events) = watch.changes_since(before.cursor).unwrap() else {
        panic!("a complete confirmed sequence should replay each effective change");
    };
    assert_eq!(
        events.iter().map(|event| event.update).collect::<Vec<_>>(),
        [
            Update::Notifications(true),
            Update::Model(ModelPreference::Lite),
            Update::Notifications(false),
        ]
    );
}

#[test]
fn a_confirmed_sequence_that_disagrees_with_storage_never_replays_intermediate_values() {
    let (mut watch, _) = ProfileSettingsWatch::open(
        IssuedSettingsScope::default(),
        NonZeroU64::new(11).unwrap(),
        Locale::EnUs,
    )
    .unwrap();
    let before = watch.snapshot().unwrap();
    let first_revision = watch
        .store
        .save_profile_choice(Locale::EnUs, ProfileChoiceUpdate::Notifications(true))
        .unwrap();
    let first = watch.store.scope.storage.snapshot.as_ref().unwrap();
    let first_commit =
        ConfirmedSettingsCommit::from_applied(first_revision.get(), &first.bytes).unwrap();
    let (_, different_final) = super::super::codec::encode_update(
        Some(&first.bytes),
        Locale::EnUs,
        ThemeMode::Light,
        Some(ProfileChoiceUpdate::Model(ModelPreference::Lite)),
    )
    .unwrap();

    let final_revision = watch
        .store
        .save_profile_choice(Locale::EnUs, ProfileChoiceUpdate::Notifications(false))
        .unwrap();
    let different_commit =
        ConfirmedSettingsCommit::from_applied(final_revision.get(), &different_final).unwrap();
    watch
        .refresh_confirmed(&[first_commit, different_commit])
        .unwrap();

    let Changes::Resnapshot(replacement) = watch.changes.changes_since(before.cursor) else {
        panic!("a differing authorized read must replace the old cursor");
    };
    assert_ne!(replacement.cursor, before.cursor);
    assert_eq!(replacement.settings, before.settings);
    assert_eq!(
        watch.changes_since(replacement.cursor),
        Ok(Changes::Events(vec![]))
    );

    watch
        .store
        .save_profile_choice(
            Locale::EnUs,
            ProfileChoiceUpdate::Model(ModelPreference::Lite),
        )
        .unwrap();
    let Changes::Events(events) = watch.changes_since(replacement.cursor).unwrap() else {
        panic!("a later authorized change must continue from the replacement cursor");
    };
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].update, Update::Model(ModelPreference::Lite));
}
