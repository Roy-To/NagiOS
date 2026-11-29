use super::*;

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

#[test]
fn keyboard_cycles_and_only_requests_a_change() {
    let mut panel = SettingsPanel::new(INITIAL);
    for _ in ROWS {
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
