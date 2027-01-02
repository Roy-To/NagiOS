//! What the release Desktop takes from the owner's saved Settings.

use std::io;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

use crate::desktop_shell_model::AppId;
use nagi_localization::Locale;

#[cfg(any(test, feature = "linux-home-app"))]
use nagi_settings_watch_contract::Snapshot;

use crate::profile_volume_notes_owner::AuthorizedProfileSnapshot;
use crate::settings_store::preferences::{
    ConfirmedSettingsCommit, Preferences, PreferencesError, ProfileSettingsWatch, ReadPreferences,
    SettingsSnapshotScope,
};

// Cursors live only inside the authenticated Desktop owner process. Within
// that process a closed or revoked owner never reuses its stream identity.
static NEXT_STREAM: AtomicU64 = AtomicU64::new(1);

pub(super) struct SessionSettings<S: SettingsSnapshotScope = AuthorizedProfileSnapshot> {
    current: Preferences,
    watch: Option<ProfileSettingsWatch<S>>,
    committed: Receiver<ConfirmedSettingsCommit>,
    publisher: SyncSender<ConfirmedSettingsCommit>,
    #[cfg(any(test, feature = "linux-home-app"))]
    home_settings: Option<Snapshot>,
}

impl<S: SettingsSnapshotScope> SessionSettings<S> {
    pub(super) fn new(locale: Locale) -> Self {
        let (publisher, committed) = sync_channel(32);
        Self {
            current: Preferences {
                locale,
                theme: nagi_ui::ThemeMode::Light,
            },
            watch: None,
            committed,
            publisher,
            #[cfg(any(test, feature = "linux-home-app"))]
            home_settings: None,
        }
    }

    #[cfg(all(feature = "linux-home-app", feature = "linux-notification-owner"))]
    pub(super) fn home_focus_allows_notifications(&self) -> bool {
        self.watch
            .as_ref()
            .is_some_and(|watch| watch.observed_notification_focus() == Ok(false))
    }

    pub(super) fn publisher_for_app(&mut self, app: AppId) -> SyncSender<ConfirmedSettingsCommit> {
        if app == AppId::Settings {
            #[cfg(any(test, feature = "linux-home-app"))]
            clear_subscription(&mut self.watch, &mut self.home_settings);
            #[cfg(not(any(test, feature = "linux-home-app")))]
            clear_subscription(&mut self.watch);
        }
        self.publisher()
    }

    pub(super) fn publisher(&self) -> SyncSender<ConfirmedSettingsCommit> {
        self.publisher.clone()
    }

    pub(super) fn refresh(
        &mut self,
        issue_scope: impl FnOnce() -> Option<S>,
        login_locale: impl FnOnce() -> Option<Locale>,
        mirror: impl FnOnce(Locale) -> io::Result<()>,
    ) -> Preferences {
        let commits: Vec<_> = self.committed.try_iter().collect();
        let saved = if let Some(watch) = self.watch.as_mut() {
            let observed = watch.refresh_confirmed(&commits);
            if observed.is_err() {
                self.watch = None;
            }
            Some(observed)
        } else {
            issue_scope().map(|scope| self.open_watch(scope))
        };
        #[cfg(feature = "linux-home-app")]
        if self.watch.is_none() {
            self.home_settings = None;
        }
        self.current = apply(self.current, saved, login_locale, mirror);
        self.current
    }

    #[cfg(feature = "linux-home-app")]
    pub(super) fn home_notifications_enabled(&mut self) -> bool {
        let Some(watch) = self.watch.as_mut() else {
            return false;
        };
        match refresh_subscriber(watch, self.home_settings) {
            Ok(snapshot) => {
                self.home_settings = Some(snapshot);
                snapshot.settings.notifications
            }
            Err(_) => {
                self.watch = None;
                self.home_settings = None;
                false
            }
        }
    }

    fn open_watch(&mut self, scope: S) -> Result<ReadPreferences, PreferencesError> {
        let stream = NEXT_STREAM
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |last| {
                last.checked_add(1)
            })
            .ok()
            .and_then(NonZeroU64::new)
            .ok_or(PreferencesError::Unavailable)?;
        let (watch, saved) = ProfileSettingsWatch::open(scope, stream, self.current.locale)?;
        self.watch = Some(watch);
        Ok(saved)
    }
}

fn clear_subscription<S: crate::settings_store::preferences::SettingsSnapshotScope>(
    watch: &mut Option<ProfileSettingsWatch<S>>,
    #[cfg(any(test, feature = "linux-home-app"))] home_settings: &mut Option<Snapshot>,
) {
    *watch = None;
    #[cfg(any(test, feature = "linux-home-app"))]
    {
        *home_settings = None;
    }
}

#[cfg(any(test, feature = "linux-home-app"))]
pub(super) fn refresh_subscriber<S: crate::settings_store::preferences::SettingsSnapshotScope>(
    watch: &mut ProfileSettingsWatch<S>,
    previous: Option<Snapshot>,
) -> Result<Snapshot, PreferencesError> {
    if let Some(mut view) = previous {
        let changes = watch.changes_since(view.cursor)?;
        if view.apply_changes(changes) {
            return Ok(view);
        }
    }
    watch.snapshot()
}

/// Read the saved Settings after sign-in or after Settings closed. Anything
/// missing or unreadable leaves the matching value in `current`.
///
/// The login screen reads its own copy of the language. If that copy differs
/// from the saved language, as after a failed copy, write it again.
fn apply(
    current: Preferences,
    saved: Option<Result<ReadPreferences, PreferencesError>>,
    login_locale: impl FnOnce() -> Option<Locale>,
    mirror: impl FnOnce(Locale) -> io::Result<()>,
) -> Preferences {
    let (preferences, invalid_locale, invalid_theme) = match saved {
        Some(Ok(ReadPreferences::Restored {
            preferences,
            invalid_locale,
            invalid_theme,
        })) => (preferences, invalid_locale, invalid_theme),
        Some(Ok(ReadPreferences::Missing)) => return current,
        Some(Err(_)) | None => {
            log("saved Settings unavailable; keeping the current ones");
            return current;
        }
    };
    if !invalid_locale
        && login_locale() != Some(preferences.locale)
        && mirror(preferences.locale).is_err()
    {
        log("login screen language copy failed");
    }
    Preferences {
        locale: if invalid_locale {
            current.locale
        } else {
            preferences.locale
        },
        theme: if invalid_theme {
            current.theme
        } else {
            preferences.theme
        },
    }
}

fn log(message: &str) {
    super::super::log_pid1_stderr(format_args!("nagi-init: release Desktop {message}"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_store::codec::encode_replacement;
    use crate::settings_store::preferences::{SettingsSnapshotScope, SettingsStore};
    use nagi_model::ObjectId;
    use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, Snapshot, SnapshotStorage};
    use nagi_ui::ThemeMode;
    use std::cell::Cell;

    const CURRENT: Preferences = Preferences {
        locale: Locale::EnUs,
        theme: ThemeMode::Light,
    };
    const SAVED: Preferences = Preferences {
        locale: Locale::JaJp,
        theme: ThemeMode::Dark,
    };

    fn refresh<Scope: SettingsSnapshotScope>(
        current: Preferences,
        scope: Option<Scope>,
        login_locale: impl FnOnce() -> Option<Locale>,
        mirror: impl FnOnce(Locale) -> io::Result<()>,
    ) -> Preferences {
        let saved = scope.map(|scope| SettingsStore::new(scope).reload());
        apply(current, saved, login_locale, mirror)
    }

    struct Stored(Result<Option<Vec<u8>>, ()>);

    impl SettingsSnapshotScope for Stored {
        type StorageError = ();
        type ScopeError = ();

        fn with_settings_storage<R, F>(&mut self, operation: F) -> Result<R, ()>
        where
            F: FnOnce(ObjectId, &mut dyn SnapshotStorage<Error = ()>) -> R,
        {
            Ok(operation(ObjectId(7), self))
        }
    }

    impl SnapshotStorage for Stored {
        type Error = ();

        fn read(&self, _: ObjectId) -> Result<Option<Snapshot>, ()> {
            let bytes = self.0.clone()?;
            Ok(bytes.map(|bytes| Snapshot::new(Revision::new(1).unwrap(), bytes)))
        }

        fn compare_and_replace(
            &mut self,
            _: ObjectId,
            _: Option<Revision>,
            _: &[u8],
        ) -> ConditionalWriteOutcome<()> {
            panic!("the Desktop never writes Settings");
        }
    }

    fn saved() -> Vec<u8> {
        encode_replacement(None, SAVED.locale, SAVED.theme)
            .unwrap()
            .1
    }

    /// Valid English and Light settings with `from` replaced by `to`.
    fn saved_with(from: &str, to: &str) -> Vec<u8> {
        let mut bytes = encode_replacement(None, CURRENT.locale, CURRENT.theme)
            .unwrap()
            .1;
        let payload = String::from_utf8(bytes.split_off(32)).unwrap();
        let payload = payload.replace(from, to);
        let checksum = !payload.bytes().fold(!0_u32, |crc, byte| {
            (0..8).fold(crc ^ u32::from(byte), |crc, _| {
                (crc >> 1) ^ (0x82f6_3b78 & 0_u32.wrapping_sub(crc & 1))
            })
        });
        bytes[24..28].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes[28..32].copy_from_slice(&checksum.to_le_bytes());
        bytes.extend_from_slice(payload.as_bytes());
        bytes
    }

    #[test]
    fn fresh_home_settings_owner_replaces_the_previous_subscriber_view() {
        let (mut old_watch, _) = ProfileSettingsWatch::open(
            Stored(Ok(Some(saved()))),
            NonZeroU64::new(1).unwrap(),
            CURRENT.locale,
        )
        .unwrap();
        let old_view = refresh_subscriber(&mut old_watch, None).unwrap();
        assert_eq!(
            old_view.settings.language,
            nagi_settings_watch_contract::Language::JaJp
        );

        let mut settings = SessionSettings::<Stored>::new(CURRENT.locale);
        settings.watch = Some(old_watch);
        settings.home_settings = Some(old_view.clone());

        let _ = settings.publisher_for_app(AppId::Notes);
        assert!(settings.watch.is_some());
        assert_eq!(settings.home_settings, Some(old_view.clone()));

        let _ = settings.publisher_for_app(AppId::Settings);
        assert!(settings.watch.is_none());
        assert!(settings.home_settings.is_none());

        settings.refresh(|| Some(Stored(Ok(None))), || None, |_| Ok(()));
        assert!(settings.watch.is_some());
        let restarted_view =
            refresh_subscriber(settings.watch.as_mut().unwrap(), settings.home_settings).unwrap();
        settings.home_settings = Some(restarted_view.clone());
        assert_ne!(restarted_view.cursor, old_view.cursor);
        assert_eq!(
            restarted_view.settings.language,
            nagi_settings_watch_contract::Language::EnUs
        );
        assert!(!restarted_view.settings.notifications);
    }

    #[test]
    fn home_settings_subscriber_replaces_all_three_values_at_the_same_storage_revision() {
        use crate::settings_store::codec::{encode_update, ProfileChoiceUpdate};
        use nagi_settings_watch_contract::{Language, ModelPreference, Settings};

        let (old_revision, old_bytes) = encode_update(
            None,
            Locale::JaJp,
            ThemeMode::Dark,
            Some(ProfileChoiceUpdate::Notifications(true)),
        )
        .unwrap();
        let (mut old_owner, _) = ProfileSettingsWatch::open(
            Stored(Ok(Some(old_bytes))),
            NonZeroU64::new(1).unwrap(),
            Locale::EnUs,
        )
        .unwrap();
        let old = refresh_subscriber(&mut old_owner, None).unwrap();
        assert_eq!(
            old.settings,
            Settings {
                language: Language::JaJp,
                notifications: true,
                model: ModelPreference::Automatic,
            }
        );

        for model in [ModelPreference::Standard, ModelPreference::Lite] {
            let (new_revision, new_bytes) = encode_update(
                None,
                Locale::EnUs,
                ThemeMode::Light,
                Some(ProfileChoiceUpdate::Model(model)),
            )
            .unwrap();
            assert_eq!(old_revision, new_revision);
            let (mut restarted_owner, _) = ProfileSettingsWatch::open(
                Stored(Ok(Some(new_bytes))),
                NonZeroU64::new(2).unwrap(),
                Locale::JaJp,
            )
            .unwrap();

            let fresh = refresh_subscriber(&mut restarted_owner, Some(old)).unwrap();
            assert_ne!(fresh.cursor, old.cursor);
            assert_eq!(
                fresh.settings,
                Settings {
                    language: Language::EnUs,
                    notifications: false,
                    model,
                }
            );
            assert_eq!(
                refresh_subscriber(&mut restarted_owner, Some(fresh)).unwrap(),
                fresh
            );
        }
    }

    #[test]
    fn saved_language_and_theme_replace_the_current_ones() {
        let applied = refresh(
            CURRENT,
            Some(Stored(Ok(Some(saved())))),
            || Some(SAVED.locale),
            |_| panic!("the login screen already has this language"),
        );
        assert_eq!(applied, SAVED);
    }

    #[test]
    fn missing_or_unreadable_settings_keep_the_current_ones() {
        let mut damaged = saved();
        *damaged.last_mut().unwrap() ^= 1;
        for (name, scope) in [
            ("not issued", None),
            ("missing", Some(Stored(Ok(None)))),
            ("unreadable", Some(Stored(Err(())))),
            ("damaged", Some(Stored(Ok(Some(damaged))))),
        ] {
            let kept = refresh(
                SAVED,
                scope,
                || panic!("{name}: nothing to compare"),
                |_| panic!("{name}: nothing to copy"),
            );
            assert_eq!(kept, SAVED, "{name}");
        }
    }

    #[test]
    fn an_unknown_value_keeps_only_its_own_current_value() {
        // Start from values other than the decoder's English and Light.
        let theme_only = refresh(
            SAVED,
            Some(Stored(Ok(Some(saved_with("en-US", "xx-XX"))))),
            || panic!("an unknown language is never compared"),
            |_| panic!("an unknown language is never copied"),
        );
        assert_eq!(
            theme_only,
            Preferences {
                locale: SAVED.locale,
                theme: CURRENT.theme
            }
        );
        let locale_only = refresh(
            SAVED,
            Some(Stored(Ok(Some(saved_with("light", "blue"))))),
            || Some(CURRENT.locale),
            |_| panic!("the login screen already has this language"),
        );
        assert_eq!(
            locale_only,
            Preferences {
                locale: CURRENT.locale,
                theme: SAVED.theme
            }
        );
    }

    #[test]
    fn a_failed_login_screen_copy_is_written_again_until_it_succeeds() {
        let copy = Cell::new(Some(Locale::EnUs));
        let attempts = Cell::new(0);
        let mut current = CURRENT;
        // The second refresh starts from the applied language, so comparing
        // with that instead of the copy itself would never retry.
        for (works, expected) in [(false, 1), (true, 2), (true, 2)] {
            current = refresh(
                current,
                Some(Stored(Ok(Some(saved())))),
                || copy.get(),
                |locale| {
                    attempts.set(attempts.get() + 1);
                    if !works {
                        return Err(io::ErrorKind::StorageFull.into());
                    }
                    copy.set(Some(locale));
                    Ok(())
                },
            );
            assert_eq!(current, SAVED);
            assert_eq!(attempts.get(), expected);
        }
        assert_eq!(copy.get(), Some(SAVED.locale));

        copy.set(None);
        refresh(
            current,
            Some(Stored(Ok(Some(saved())))),
            || copy.get(),
            |locale| {
                copy.set(Some(locale));
                Ok(())
            },
        );
        assert_eq!(copy.get(), Some(SAVED.locale), "a missing copy");
    }
}
