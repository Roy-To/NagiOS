//! The Settings consumer of the owner-issued profile snapshot.

use super::codec::{decode, encode_replacement, encode_update, DecodeError, ProfileChoiceUpdate};
use nagi_localization::Locale;
use nagi_model::ObjectId;
use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, Snapshot, SnapshotStorage};
use nagi_settings_watch_contract::{
    Changes, Cursor, Language, ModelPreference, RevisionExhausted, Settings, SettingsWatch, Update,
};
use nagi_ui::ThemeMode;
use std::num::{NonZeroU64, NonZeroUsize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Preferences {
    pub(crate) locale: Locale,
    pub(crate) theme: ThemeMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadPreferences {
    Missing,
    Restored {
        preferences: Preferences,
        invalid_locale: bool,
        invalid_theme: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreferencesError {
    Unavailable,
    Invalid(DecodeError),
    RevisionMismatch,
    ReloadRequired,
    Conflict,
    OutcomeUnknown,
}

#[derive(Default)]
struct ObservedPreferences {
    current: Option<(ObjectId, Option<Snapshot>)>,
}

impl ObservedPreferences {
    fn reload<E>(
        &mut self,
        key: ObjectId,
        storage: &dyn SnapshotStorage<Error = E>,
    ) -> Result<ReadPreferences, PreferencesError> {
        self.current = None;
        let snapshot = storage
            .read(key)
            .map_err(|_| PreferencesError::Unavailable)?;
        let result = match &snapshot {
            Some(snapshot) => {
                let decoded = decode(&snapshot.bytes).map_err(PreferencesError::Invalid)?;
                if decoded.revision.get() != snapshot.revision.get() {
                    return Err(PreferencesError::RevisionMismatch);
                }
                ReadPreferences::Restored {
                    preferences: Preferences {
                        locale: decoded.preferences.locale,
                        theme: decoded.preferences.theme,
                    },
                    invalid_locale: decoded.invalid_locale,
                    invalid_theme: decoded.invalid_theme,
                }
            }
            None => ReadPreferences::Missing,
        };
        self.current = Some((key, snapshot));
        Ok(result)
    }

    fn save<E>(
        &mut self,
        key: ObjectId,
        storage: &mut dyn SnapshotStorage<Error = E>,
        preferences: Preferences,
        profile_choice: Option<ProfileChoiceUpdate>,
    ) -> Result<Revision, PreferencesError> {
        let (observed_key, snapshot) = self
            .current
            .as_ref()
            .ok_or(PreferencesError::ReloadRequired)?;
        if *observed_key != key {
            return Err(PreferencesError::ReloadRequired);
        }
        let current = snapshot.as_ref().map(|snapshot| snapshot.bytes.as_slice());
        let (next, bytes) = match profile_choice {
            Some(update) => {
                encode_update(current, preferences.locale, preferences.theme, Some(update))
            }
            None => encode_replacement(current, preferences.locale, preferences.theme),
        }
        .map_err(PreferencesError::Invalid)?;
        let expected = snapshot.as_ref().map(|snapshot| snapshot.revision);
        match storage.compare_and_replace(key, expected, &bytes) {
            ConditionalWriteOutcome::Applied { revision } if revision.get() == next.get() => {
                self.current = Some((key, Some(Snapshot::new(revision, bytes))));
                Ok(revision)
            }
            ConditionalWriteOutcome::Conflict { .. } => {
                self.current = None;
                Err(PreferencesError::Conflict)
            }
            ConditionalWriteOutcome::Applied { .. }
            | ConditionalWriteOutcome::OutcomeUnknown { .. } => {
                self.current = None;
                Err(PreferencesError::OutcomeUnknown)
            }
            ConditionalWriteOutcome::NotApplied { .. } => Err(PreferencesError::Unavailable),
        }
    }
}

/// An owner-issued, session-scoped view of the Settings snapshot.
///
/// The owner supplies the object key and lends its typed S4 storage only for
/// this callback. Settings does not choose a profile, open a path, or retain a
/// borrowed storage view after the owner callback returns. Implementations
/// must keep the selected owner, profile/root, and Settings object key fixed
/// for the lifetime of one `SettingsStore`. If selection changes, the caller
/// must discard that store and create a new one before reloading or saving;
/// otherwise a cached revision could be reused against a different profile
/// that happens to use the same object key.
pub(crate) trait SettingsSnapshotScope {
    type StorageError;
    type ScopeError;

    fn with_settings_storage<R, F>(&mut self, operation: F) -> Result<R, Self::ScopeError>
    where
        F: FnOnce(ObjectId, &mut dyn SnapshotStorage<Error = Self::StorageError>) -> R;
}

/// Keeps one owner-issued Settings scope and its last observed preference
/// revision together. The scope must remain bound to the same owner/profile
/// until this store is discarded, and the key comes from that scope on every
/// I/O.
pub(crate) struct SettingsStore<S: SettingsSnapshotScope> {
    scope: S,
    observed: ObservedPreferences,
}

/// Effective fields from one confirmed owner write. The connection supplies
/// the Profile; this observation carries no caller, root, or storage handle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ConfirmedSettingsCommit {
    revision: u64,
    locale: Option<Locale>,
    notifications: bool,
    model: ModelPreference,
}

impl ConfirmedSettingsCommit {
    pub(crate) fn from_applied(revision: u64, bytes: &[u8]) -> Option<Self> {
        let saved = decode(bytes).ok()?;
        if saved.revision.get() != revision {
            return None;
        }
        Some(Self {
            revision,
            locale: (!saved.invalid_locale).then_some(saved.preferences.locale),
            notifications: saved.preferences.notifications_enabled.unwrap_or(false),
            model: saved
                .preferences
                .model_preference
                .unwrap_or(ModelPreference::Automatic),
        })
    }
}

/// One ordered view of the committed values for an owner-issued scope. The
/// owner must discard the observer when its Profile or incarnation changes.
pub(crate) struct ProfileSettingsWatch<S: SettingsSnapshotScope> {
    store: SettingsStore<S>,
    fallback_locale: Locale,
    changes: SettingsWatch,
    storage_revision: u64,
    exhausted: bool,
}

impl<S: SettingsSnapshotScope> ProfileSettingsWatch<S> {
    pub(crate) fn open(
        scope: S,
        stream: NonZeroU64,
        fallback_locale: Locale,
    ) -> Result<(Self, ReadPreferences), PreferencesError> {
        let mut store = SettingsStore::new(scope);
        let read = store.reload()?;
        let initial = store.observed_profile_settings(fallback_locale)?;
        let storage_revision = store.observed_storage_revision();
        let fallback_locale = stored_locale(read, fallback_locale);
        let watch = Self {
            store,
            fallback_locale,
            changes: SettingsWatch::new(stream, NonZeroUsize::new(32).unwrap(), initial),
            storage_revision,
            exhausted: false,
        };
        Ok((watch, read))
    }

    pub(crate) fn snapshot(
        &mut self,
    ) -> Result<nagi_settings_watch_contract::Snapshot, PreferencesError> {
        self.refresh_preferences()?;
        Ok(self.changes.snapshot())
    }

    /// Use only after a successful authorized refresh, so the focus value
    /// and notification preference describe the same observed Profile.
    pub(crate) fn observed_notification_focus(&self) -> Result<bool, PreferencesError> {
        self.store.observed_notification_focus()
    }

    pub(crate) fn changes_since(&mut self, cursor: Cursor) -> Result<Changes, PreferencesError> {
        self.refresh_preferences()?;
        Ok(self.changes.changes_since(cursor))
    }

    pub(crate) fn refresh_preferences(&mut self) -> Result<ReadPreferences, PreferencesError> {
        self.refresh_confirmed(&[])
    }

    pub(crate) fn refresh_confirmed(
        &mut self,
        commits: &[ConfirmedSettingsCommit],
    ) -> Result<ReadPreferences, PreferencesError> {
        let exhausted = PreferencesError::Invalid(DecodeError::RevisionExhausted);
        if self.exhausted {
            return Err(exhausted);
        }
        let read = self.store.reload()?;
        let effective = self.store.observed_profile_settings(self.fallback_locale)?;
        let revision = self.store.observed_storage_revision();
        // A fallback language cannot confirm a queued write. Replay only
        // when the owner's newest snapshot supplies the same stored language.
        let confirmed = match read {
            ReadPreferences::Restored {
                preferences,
                invalid_locale: false,
                ..
            } => self.confirmed_sequence(commits, revision, preferences.locale)?,
            _ => None,
        };
        let mut fallback_locale = self.fallback_locale;
        let changes = if let Some((sequence, last_locale)) = confirmed {
            fallback_locale = last_locale;
            sequence
                .into_iter()
                .try_for_each(|value| self.apply_observation(value))
        } else if self.storage_revision.checked_add(1) == Some(revision) {
            self.apply_observation(effective)
        } else if revision != self.storage_revision || effective != self.changes.snapshot().settings
        {
            self.changes.replace_after_gap(effective)
        } else {
            Ok(())
        };
        if changes.is_err() {
            self.exhausted = true;
            return Err(exhausted);
        }
        self.storage_revision = revision;
        self.fallback_locale = stored_locale(read, fallback_locale);
        Ok(read)
    }

    fn apply_observation(&mut self, effective: Settings) -> Result<(), RevisionExhausted> {
        [
            Update::Language(effective.language),
            Update::Notifications(effective.notifications),
            Update::Model(effective.model),
        ]
        .into_iter()
        .try_for_each(|update| self.changes.apply(update).map(|_| ()))
    }

    fn confirmed_sequence(
        &self,
        commits: &[ConfirmedSettingsCommit],
        final_revision: u64,
        saved_locale: Locale,
    ) -> Result<Option<(Vec<Settings>, Locale)>, PreferencesError> {
        if !commits
            .last()
            .is_some_and(|commit| commit.locale == Some(saved_locale))
        {
            return Ok(None);
        }
        let mut revision = self.storage_revision;
        let mut locale = self.fallback_locale;
        let mut updates = Vec::with_capacity(commits.len());
        for commit in commits {
            if revision.checked_add(1) != Some(commit.revision) {
                return Ok(None);
            }
            revision = commit.revision;
            locale = commit.locale.unwrap_or(locale);
            updates.push(Settings {
                language: watch_language(locale),
                notifications: commit.notifications,
                model: commit.model,
            });
        }
        // Confirm the journal against an authorized read. If the last record
        // is missing or the owner has restored a different snapshot, publish
        // no intermediate values from the journal.
        if revision == final_revision
            && updates.last() == Some(&self.store.observed_profile_settings(locale)?)
        {
            Ok(Some((updates, locale)))
        } else {
            Ok(None)
        }
    }
}

fn watch_language(locale: Locale) -> Language {
    match locale {
        Locale::EnUs => Language::EnUs,
        Locale::JaJp => Language::JaJp,
    }
}

fn stored_locale(read: ReadPreferences, fallback: Locale) -> Locale {
    match read {
        ReadPreferences::Restored {
            preferences,
            invalid_locale: false,
            ..
        } => preferences.locale,
        _ => fallback,
    }
}

impl<S: SettingsSnapshotScope> SettingsStore<S> {
    pub(crate) fn new(scope: S) -> Self {
        Self {
            scope,
            observed: ObservedPreferences::default(),
        }
    }

    pub(crate) fn reload(&mut self) -> Result<ReadPreferences, PreferencesError> {
        self.observed.current = None;
        let observed = &mut self.observed;
        self.scope
            .with_settings_storage(|key, storage| observed.reload(key, storage))
            .map_err(|_| PreferencesError::Unavailable)?
    }

    /// A conflict requires a fresh observation. An unknown publication also
    /// fences the underlying S4 writer, so reacquire a capability before the
    /// next save and use reload only to observe the canonical value.
    pub(crate) fn save(&mut self, preferences: Preferences) -> Result<Revision, PreferencesError> {
        let observed = &mut self.observed;
        self.scope
            .with_settings_storage(|key, storage| observed.save(key, storage, preferences, None))
            .map_err(|_| PreferencesError::Unavailable)?
    }

    pub(crate) fn save_profile_choice(
        &mut self,
        missing_locale: Locale,
        update: ProfileChoiceUpdate,
    ) -> Result<Revision, PreferencesError> {
        let observed = &mut self.observed;
        self.scope
            .with_settings_storage(|key, storage| {
                let preferences = Preferences {
                    locale: missing_locale,
                    theme: ThemeMode::Light,
                };
                observed.save(key, storage, preferences, Some(update))
            })
            .map_err(|_| PreferencesError::Unavailable)?
    }

    /// Reauthorize the owner scope and read effective values from its object.
    pub(crate) fn read_profile_settings(
        &mut self,
        missing_locale: Locale,
    ) -> Result<Settings, PreferencesError> {
        self.reload()?;
        self.observed_profile_settings(missing_locale)
    }

    pub(crate) fn observed_profile_settings(
        &self,
        fallback_locale: Locale,
    ) -> Result<Settings, PreferencesError> {
        let saved = self.observed_payload()?;
        let locale = saved
            .as_ref()
            .filter(|value| !value.invalid_locale)
            .map_or(fallback_locale, |value| value.preferences.locale);
        Ok(Settings {
            language: watch_language(locale),
            notifications: saved
                .as_ref()
                .and_then(|value| value.preferences.notifications_enabled)
                .unwrap_or(false),
            model: saved
                .and_then(|value| value.preferences.model_preference)
                .unwrap_or(ModelPreference::Automatic),
        })
    }

    pub(crate) fn observed_notification_focus(&self) -> Result<bool, PreferencesError> {
        Ok(self
            .observed_payload()?
            .is_some_and(|value| value.preferences.notification_focus))
    }

    fn observed_payload(
        &self,
    ) -> Result<Option<super::codec::DecodedSettings<'_>>, PreferencesError> {
        let (_, snapshot) = self
            .observed
            .current
            .as_ref()
            .ok_or(PreferencesError::ReloadRequired)?;
        snapshot
            .as_ref()
            .map(|value| decode(&value.bytes))
            .transpose()
            .map_err(PreferencesError::Invalid)
    }

    // A missing object precedes the first persisted revision (1). Callers use
    // this only after an authorized reload and successful settings decode.
    fn observed_storage_revision(&self) -> u64 {
        self.observed
            .current
            .as_ref()
            .and_then(|(_, snapshot)| snapshot.as_ref())
            .map_or(0, |snapshot| snapshot.revision.get())
    }
}

#[cfg(all(target_os = "linux", linux_task24_initial_login_runtime))]
impl SettingsSnapshotScope for crate::profile_volume_notes_owner::AuthorizedProfileSnapshot {
    type StorageError = crate::profile_volume_notes_owner::SingleObjectSnapshotStorageError<
        crate::profile_volume_notes_owner::SnapshotStorageError,
    >;
    type ScopeError = ();

    fn with_settings_storage<R, F>(&mut self, operation: F) -> Result<R, Self::ScopeError>
    where
        F: FnOnce(ObjectId, &mut dyn SnapshotStorage<Error = Self::StorageError>) -> R,
    {
        Self::with_storage(self, operation).map_err(|_| ())
    }
}

#[cfg(test)]
#[path = "preferences/tests.rs"]
mod tests;
