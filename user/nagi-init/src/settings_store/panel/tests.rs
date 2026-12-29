use super::super::{
    codec::{decode, encode_replacement, DecodeError},
    preferences::{PreferencesError, ReadPreferences},
    runtime::{PasswordResult, PreferencesPersistence, SettingsRuntime, SettingsSession},
};
use super::*;
use nagi_persistence_contract::Revision;
use std::{cell::RefCell, rc::Rc};

const INITIAL: Preferences = Preferences {
    locale: Locale::EnUs,
    theme: ThemeMode::Light,
};

fn press(code: u16) -> InputEvent {
    InputEvent {
        event_type: INPUT_EVENT_KEY,
        code,
        value: 1,
    }
}

#[derive(Default)]
struct PersistedSnapshot {
    bytes: Option<Vec<u8>>,
    writes: usize,
}

struct SnapshotStore(Rc<RefCell<PersistedSnapshot>>);

impl PreferencesPersistence for SnapshotStore {
    fn reload(&mut self) -> Result<ReadPreferences, PreferencesError> {
        let bytes = self.0.borrow().bytes.clone();
        let Some(bytes) = bytes else {
            return Ok(ReadPreferences::Missing);
        };
        let snapshot = decode(&bytes).map_err(PreferencesError::Invalid)?;
        Ok(ReadPreferences::Restored {
            preferences: Preferences {
                locale: snapshot.preferences.locale,
                theme: snapshot.preferences.theme,
            },
            invalid_locale: snapshot.invalid_locale,
            invalid_theme: snapshot.invalid_theme,
        })
    }

    fn save(&mut self, preferences: Preferences) -> Result<Revision, PreferencesError> {
        let mut persisted = self.0.borrow_mut();
        persisted.writes += 1;
        let (revision, bytes) = encode_replacement(
            persisted.bytes.as_deref(),
            preferences.locale,
            preferences.theme,
        )
        .map_err(PreferencesError::Invalid)?;
        persisted.bytes = Some(bytes);
        Ok(Revision::new(revision.get()).unwrap())
    }
}

fn unavailable_password(_current: &[u8], _next: &[u8]) -> PasswordResult {
    PasswordResult::Unavailable
}

#[test]
fn keyboard_cycles_and_only_requests_a_change() {
    let mut panel = SettingsPanel::new(INITIAL);
    for _ in panel.rows() {
        assert_eq!(panel.on_key(press(INPUT_KEY_TAB)), SettingsAction::Redraw);
    }
    assert_eq!(
        panel.on_key(press(INPUT_KEY_ENTER)),
        SettingsAction::Save(INITIAL)
    );
    panel.on_key(press(INPUT_KEY_DOWN));
    let japanese = Preferences {
        locale: Locale::JaJp,
        ..INITIAL
    };
    assert_eq!(
        panel.on_key(press(INPUT_KEY_SPACE)),
        SettingsAction::Save(japanese)
    );
    panel.on_key(press(INPUT_KEY_DOWN));
    assert_eq!(
        panel.on_key(press(INPUT_KEY_ENTER)),
        SettingsAction::Save(INITIAL)
    );
    panel.show_preferences(japanese);
    panel.on_key(press(INPUT_KEY_DOWN));
    assert_eq!(
        panel.on_key(press(INPUT_KEY_ENTER)),
        SettingsAction::Save(Preferences {
            theme: ThemeMode::Dark,
            ..japanese
        })
    );
    assert_eq!(panel.on_key(press(INPUT_KEY_ESCAPE)), SettingsAction::Close);
}

#[test]
fn profile_page_uses_typed_choices_and_keeps_existing_rows_in_place() {
    let mut panel = SettingsPanel::new(INITIAL);
    panel.show_profile_choices(Some(ProfileChoices {
        notification_focus: false,
        notifications: false,
        model: ModelPreference::Automatic,
    }));
    assert_eq!(
        panel.on_primary_pointer_button(20, 145),
        SettingsAction::Close
    );
    assert_eq!(
        panel.on_primary_pointer_button(20, 165),
        SettingsAction::Redraw
    );
    assert_eq!(panel.focus(), 0);
    assert_eq!(
        panel.visible_rows().map(|(key, _)| key).collect::<Vec<_>>(),
        [
            "settings.profile.notifications-off",
            "settings.profile.model-automatic",
            "settings.profile.notification-focus-off",
            "settings.profile.back",
        ],
    );
    assert_eq!(
        panel.on_key(press(INPUT_KEY_ENTER)),
        SettingsAction::SaveProfileChoice(ProfileChoiceUpdate::Notifications(true))
    );
    assert_eq!(
        panel.on_primary_pointer_button(20, 45),
        SettingsAction::SaveProfileChoice(ProfileChoiceUpdate::Model(ModelPreference::Standard))
    );
    assert_eq!(
        panel.on_primary_pointer_button(20, 65),
        SettingsAction::SaveProfileChoice(ProfileChoiceUpdate::NotificationFocus(true))
    );
    panel.show_profile_choices(Some(ProfileChoices {
        notification_focus: true,
        notifications: true,
        model: ModelPreference::Standard,
    }));
    assert_eq!(
        panel.visible_rows().nth(2).unwrap().0,
        "settings.profile.notification-focus-on"
    );
    assert_eq!(
        panel.on_key(press(INPUT_KEY_ENTER)),
        SettingsAction::SaveProfileChoice(ProfileChoiceUpdate::NotificationFocus(false))
    );
    panel.show_save_error(SettingsStatus::ReloadRequired);
    assert_eq!(
        panel.on_key(press(INPUT_KEY_ENTER)),
        SettingsAction::Ignored
    );
    assert_eq!(
        panel.on_primary_pointer_button(20, 85),
        SettingsAction::Redraw
    );
    assert_eq!(
        panel.on_primary_pointer_button(20, 145),
        SettingsAction::Close
    );
    assert_eq!(panel.on_key(press(INPUT_KEY_ESCAPE)), SettingsAction::Close);
}

#[test]
fn settings_focus_wraps_within_currently_visible_rows() {
    let mut panel = SettingsPanel::new(INITIAL);
    let choices = ProfileChoices {
        notification_focus: false,
        notifications: false,
        model: ModelPreference::Automatic,
    };
    assert_eq!(panel.on_key(press(INPUT_KEY_UP)), SettingsAction::Redraw);
    assert_eq!(panel.focus(), 6);
    assert_eq!(panel.on_key(press(INPUT_KEY_TAB)), SettingsAction::Redraw);
    assert_eq!(panel.focus(), 0);

    panel.show_profile_choices(Some(choices));
    assert_eq!(panel.on_key(press(INPUT_KEY_UP)), SettingsAction::Redraw);
    assert_eq!(panel.focus(), 7);
    assert_eq!(panel.on_key(press(INPUT_KEY_ENTER)), SettingsAction::Redraw);
    assert_eq!(panel.focus(), 0);
    assert_eq!(panel.on_key(press(INPUT_KEY_UP)), SettingsAction::Redraw);
    assert_eq!(panel.focus(), panel.rows().len() - 1);
    assert_eq!(panel.on_key(press(INPUT_KEY_ENTER)), SettingsAction::Redraw);
    assert_eq!(panel.focus(), 7);

    panel.show_profile_choices(None);
    assert_eq!(panel.focus(), 6);
    assert_eq!(
        panel.on_primary_pointer_button(20, 165),
        SettingsAction::Ignored
    );
    assert_eq!(panel.on_key(press(INPUT_KEY_ENTER)), SettingsAction::Close);
}

#[test]
fn reload_required_blocks_preference_writes() {
    let mut panel = SettingsPanel::new(INITIAL);
    panel.show_save_error(SettingsStatus::ReloadRequired);
    assert_eq!(
        panel.on_key(press(INPUT_KEY_ENTER)),
        SettingsAction::Ignored
    );
    panel.on_key(press(INPUT_KEY_UP));
    panel.on_key(press(INPUT_KEY_UP));
    assert_eq!(panel.on_key(press(INPUT_KEY_ENTER)), SettingsAction::Reload);
    panel.show_preferences(INITIAL);
    panel.on_key(press(INPUT_KEY_DOWN));
    panel.on_key(press(INPUT_KEY_DOWN));
    assert_eq!(
        panel.on_key(press(INPUT_KEY_ENTER)),
        SettingsAction::Save(INITIAL)
    );
}

#[test]
fn corrupt_reload_keeps_displayed_preferences_and_snapshot_without_writing() {
    let displayed = Preferences {
        locale: Locale::JaJp,
        theme: ThemeMode::Dark,
    };
    let (_, valid_bytes) = encode_replacement(None, displayed.locale, displayed.theme).unwrap();
    let persisted = Rc::new(RefCell::new(PersistedSnapshot {
        bytes: Some(valid_bytes),
        writes: 0,
    }));
    let open_state = persisted.clone();
    let mut open = move || Ok(SnapshotStore(open_state.clone()));
    let mut mirror = |_| Ok(());
    let mut change_password = unavailable_password;
    let mut session = SettingsSession::open(SettingsRuntime {
        pre_login_locale: Locale::EnUs,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    });
    let mut panel = session.panel();

    assert_eq!(session.preferences(), displayed);
    assert_eq!(panel.preferences, displayed);
    assert_eq!(panel.status, SettingsStatus::Idle);

    // Model an external corrupt snapshot arriving after the valid view opened.
    let corrupt_bytes = b"corrupt settings snapshot".to_vec();
    persisted.borrow_mut().bytes = Some(corrupt_bytes.clone());
    for _ in 0..5 {
        assert_eq!(panel.on_key(press(INPUT_KEY_TAB)), SettingsAction::Redraw);
    }
    let reload = panel.on_key(press(INPUT_KEY_ENTER));
    assert_eq!(reload, SettingsAction::Reload);
    session.update(reload, &mut panel);

    assert_eq!(session.preferences(), displayed);
    assert_eq!(panel.preferences, displayed);
    assert_eq!(session.status(), SettingsStatus::ReloadRequired);
    assert_eq!(panel.status, SettingsStatus::ReloadRequired);
    let persisted = persisted.borrow();
    assert_eq!(persisted.bytes.as_deref(), Some(corrupt_bytes.as_slice()));
    assert_eq!(persisted.writes, 0);
    assert!(matches!(decode(&corrupt_bytes), Err(DecodeError::Corrupt)));
}

#[test]
fn save_failed_preferences_remain_retryable_until_successful_readback() {
    let mut panel = SettingsPanel::new(INITIAL);
    panel.show_save_error(SettingsStatus::SaveFailed);
    assert_eq!(
        panel.on_key(press(INPUT_KEY_ENTER)),
        SettingsAction::Save(INITIAL)
    );

    let restored = Preferences {
        locale: Locale::JaJp,
        theme: ThemeMode::Dark,
    };
    panel.show_preferences(restored);
    assert_eq!(panel.preferences, restored);
    assert_eq!(panel.status, SettingsStatus::Idle);
}

#[test]
fn pointer_motion_focuses_rows_and_primary_press_activates_only_hit_targets() {
    let mut panel = SettingsPanel::new(INITIAL);
    let dark_y = 24 + 3 * 20 + 1;

    assert_eq!(panel.on_pointer_motion(12, dark_y), SettingsAction::Redraw);
    assert_eq!(panel.on_pointer_motion(12, dark_y), SettingsAction::Ignored);
    assert_eq!(
        panel.on_primary_pointer_button(12, dark_y),
        SettingsAction::Save(Preferences {
            theme: ThemeMode::Dark,
            ..INITIAL
        })
    );
    assert_eq!(
        panel.on_primary_pointer_button(12, dark_y + 18),
        SettingsAction::Ignored
    );
    assert_eq!(
        panel.on_primary_pointer_button(312, dark_y),
        SettingsAction::Ignored
    );

    let password_y = 24 + 4 * 20 + 1;
    assert_eq!(
        panel.on_primary_pointer_button(12, password_y),
        SettingsAction::ChangePassword
    );
}
