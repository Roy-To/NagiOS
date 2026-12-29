use nagi_localization::Locale;
use nagi_ui::{ColorRole, ThemeMode, TypeRole};

use super::*;
use crate::settings_store::{
    preferences::{PreferencesError, ReadPreferences},
    runtime::{PasswordResult, PreferencesPersistence},
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Debug, Eq, PartialEq)]
enum DrawCommand {
    Fill(ProductCanvasRect, ColorRole),
    Frame(ProductCanvasRect, ColorRole),
    Text(ProductCanvasRect, String, TypeRole, ColorRole),
}

#[derive(Default)]
struct RecordingCanvas {
    commands: Vec<DrawCommand>,
}

impl ProductSettingsCanvas for RecordingCanvas {
    fn fill_rect(&mut self, bounds: ProductCanvasRect, color: ColorRole) {
        self.commands.push(DrawCommand::Fill(bounds, color));
    }

    fn frame_rect(&mut self, bounds: ProductCanvasRect, color: ColorRole) {
        self.commands.push(DrawCommand::Frame(bounds, color));
    }

    fn text(
        &mut self,
        bounds: ProductCanvasRect,
        value: &str,
        typography: TypeRole,
        color: ColorRole,
    ) {
        self.commands.push(DrawCommand::Text(
            bounds,
            value.to_owned(),
            typography,
            color,
        ));
    }
}

fn preferences(locale: Locale, theme: ThemeMode) -> Preferences {
    Preferences { locale, theme }
}

fn presentation(
    locale: Locale,
    theme: ThemeMode,
    focus: usize,
    status: SettingsStatus,
) -> ProductSettingsPresentation {
    let preferences = preferences(locale, theme);
    let mut panel = SettingsPanel::new(preferences);
    for _ in 0..focus {
        panel.on_key(InputEvent {
            event_type: INPUT_EVENT_KEY,
            code: INPUT_KEY_TAB,
            value: 1,
        });
    }
    ProductSettingsPresentation {
        preferences,
        status,
        notice: None,
        panel,
    }
}

fn draw(state: ProductSettingsPresentation) -> RecordingCanvas {
    let mut canvas = RecordingCanvas::default();
    draw_product_settings(&mut canvas, state);
    canvas
}

fn text_commands(canvas: &RecordingCanvas) -> Vec<(ProductCanvasRect, &str, ColorRole)> {
    canvas
        .commands
        .iter()
        .filter_map(|command| match command {
            DrawCommand::Text(bounds, value, _, color) => Some((*bounds, value.as_str(), *color)),
            _ => None,
        })
        .collect()
}

#[test]
fn japanese_selected_state_and_focus_are_drawn_with_localized_text() {
    let canvas = draw(presentation(
        Locale::JaJp,
        ThemeMode::Dark,
        3,
        SettingsStatus::Idle,
    ));
    let texts = text_commands(&canvas);

    assert!(texts.iter().any(|(_, value, _)| *value == "Minagi 設定"));
    assert!(texts.iter().any(|(_, value, _)| *value == "パスワード設定"));
    assert!(texts.iter().any(|(_, value, _)| *value == "選択中"));
    assert!(texts.iter().any(|(_, value, _)| *value == "ライトテーマ"));
    assert!(texts.iter().any(|(_, value, _)| *value == "ダークテーマ"));
    assert!(texts.iter().any(|(_, value, _)| *value == "閉じる"));
    assert!(!texts
        .iter()
        .any(|(_, value, _)| matches!(*value, "Light" | "Dark" | "Esc")));
    for (bounds, value, _) in &texts {
        assert!(bounds.x >= 0 && bounds.y >= 0);
        assert!(bounds.x + display_width(value) <= PRODUCT_SETTINGS_WIDTH);
        assert!(bounds.y + bounds.height <= PRODUCT_SETTINGS_HEIGHT);
    }
    assert!(canvas.commands.iter().any(|command| matches!(
        command,
        DrawCommand::Frame(bounds, ColorRole::Focus)
            if bounds.y == ROWS_TOP + 3 * ROW_STEP
    )));
}

#[test]
fn password_change_unavailable_keeps_settings_open_and_renders_reason() {
    for (locale, expected_reason) in [
        (
            Locale::EnUs,
            "Password cannot be changed from here in this version.",
        ),
        (Locale::JaJp, "ここからはまだパスワードを変えられません。"),
    ] {
        let mut open = || Ok(UnavailableStore);
        let mut mirror = |_locale| Ok(());
        let mut change_password = |_current: &[u8], _next: &[u8]| PasswordResult::Unavailable;
        let runtime = SettingsRuntime {
            pre_login_locale: locale,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change_password,
        };
        let mut settings = ProductSettings::open(runtime);

        for _ in 0..4 {
            assert!(matches!(
                settings.handle_input(ProductSettingsInput::FocusNext),
                ProductSettingsAction::Redraw(_)
            ));
        }
        assert_eq!(settings.presentation().focus(), 4);
        assert_eq!(
            settings.handle_input(ProductSettingsInput::Activate),
            ProductSettingsAction::PasswordChangeRequested
        );

        settings.show_password_change_unavailable();
        assert_eq!(
            settings.presentation().notice,
            Some(ProductSettingsNotice::PasswordChangeUnavailable)
        );
        let canvas = draw(settings.presentation());
        let notice_lines: Vec<_> = text_commands(&canvas)
            .into_iter()
            .filter(|(_, _, color)| *color == ColorRole::Danger)
            .collect();
        assert!(!notice_lines.is_empty());
        assert_eq!(
            notice_lines
                .iter()
                .map(|(_, value, _)| *value)
                .collect::<String>(),
            expected_reason
        );
        assert_eq!(
            notice_lines
                .iter()
                .map(|(_, value, _)| *value)
                .collect::<String>(),
            text(locale, "settings.password.unavailable")
        );
        for (bounds, value, _) in notice_lines {
            assert!(bounds.y >= STATUS_TOP);
            assert!(bounds.y + bounds.height <= PRODUCT_SETTINGS_HEIGHT);
            assert!(display_width(value) <= bounds.width);
        }

        for (x, y) in [(0, 0), (ROW_LEFT + 2, ROWS_TOP + 4 * ROW_STEP + 2)] {
            assert_eq!(
                settings.handle_pointer_motion(x as u16, y as u16),
                ProductSettingsAction::Ignored
            );
            assert_eq!(
                settings.presentation().notice,
                Some(ProductSettingsNotice::PasswordChangeUnavailable)
            );
        }
        assert_eq!(
            settings.handle_input(ProductSettingsInput::FocusNext),
            ProductSettingsAction::Redraw(settings.preferences())
        );
        assert_eq!(settings.presentation().focus(), 5);
        assert_eq!(settings.presentation().notice, None);

        settings.show_password_change_unavailable();
        assert_eq!(
            settings
                .handle_pointer_motion((ROW_LEFT + 2) as u16, (ROWS_TOP + 4 * ROW_STEP + 2) as u16),
            ProductSettingsAction::Redraw(settings.preferences())
        );
        assert_eq!(settings.presentation().focus(), 4);
        assert_eq!(settings.presentation().notice, None);
    }
}

#[test]
fn long_english_status_wraps_inside_the_surface_without_overlapping_rows() {
    let state = presentation(
        Locale::EnUs,
        ThemeMode::Light,
        6,
        SettingsStatus::LocaleSyncFailed,
    );
    let canvas = draw(state);
    let status_lines: Vec<_> = text_commands(&canvas)
        .into_iter()
        .filter(|(_, _, color)| *color == ColorRole::Danger)
        .collect();
    let expected = text(Locale::EnUs, "settings.preferences.locale-sync-failed");

    assert!(status_lines.len() >= 2);
    for (_, line, _) in &status_lines[..status_lines.len() - 1] {
        assert!(
            line.ends_with(' '),
            "an English status must wrap between words: {line}"
        );
    }
    assert_eq!(
        status_lines
            .iter()
            .map(|(_, value, _)| *value)
            .collect::<String>(),
        expected
    );
    for (bounds, value, _) in &status_lines {
        assert!(bounds.x + display_width(value) <= PRODUCT_SETTINGS_WIDTH);
        assert!(bounds.y >= STATUS_TOP);
    }
    let focused_row = canvas
        .commands
        .iter()
        .find_map(|command| match command {
            DrawCommand::Frame(bounds, ColorRole::Focus) => Some(*bounds),
            _ => None,
        })
        .expect("focused row is drawn");
    assert!(focused_row.y + focused_row.height <= STATUS_TOP);
}

#[test]
fn japanese_long_status_stays_complete_within_the_three_line_area() {
    let canvas = draw(presentation(
        Locale::JaJp,
        ThemeMode::Dark,
        6,
        SettingsStatus::LocaleSyncFailed,
    ));
    let status_lines: Vec<_> = text_commands(&canvas)
        .into_iter()
        .filter(|(_, _, color)| *color == ColorRole::Danger)
        .collect();
    let expected = text(Locale::JaJp, "settings.preferences.locale-sync-failed");

    assert!((1..=3).contains(&status_lines.len()));
    assert_eq!(
        status_lines
            .iter()
            .map(|(_, value, _)| *value)
            .collect::<String>(),
        expected
    );
    for (bounds, value, _) in status_lines {
        assert!(bounds.y >= STATUS_TOP);
        assert!(bounds.y + bounds.height <= PRODUCT_SETTINGS_HEIGHT);
        assert!(display_width(value) <= bounds.width);
    }
}

struct RejectedStore;

impl PreferencesPersistence for RejectedStore {
    fn reload(&mut self) -> Result<ReadPreferences, PreferencesError> {
        Ok(ReadPreferences::Missing)
    }

    fn save(
        &mut self,
        _preferences: Preferences,
    ) -> Result<nagi_persistence_contract::Revision, PreferencesError> {
        Err(PreferencesError::Unavailable)
    }
}

struct UnavailableStore;

impl PreferencesPersistence for UnavailableStore {
    fn reload(&mut self) -> Result<ReadPreferences, PreferencesError> {
        Err(PreferencesError::Unavailable)
    }

    fn save(
        &mut self,
        _preferences: Preferences,
    ) -> Result<nagi_persistence_contract::Revision, PreferencesError> {
        Err(PreferencesError::Unavailable)
    }
}

#[test]
fn keyboard_and_pointer_focus_match_the_drawn_rows_and_keep_session_actions() {
    let mut open = || Ok(RejectedStore);
    let mut mirror = |_locale| Ok(());
    let mut change_password = |_current: &[u8], _next: &[u8]| PasswordResult::Unavailable;
    let runtime = SettingsRuntime {
        pre_login_locale: Locale::EnUs,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    };
    let mut settings = ProductSettings::open(runtime);

    assert_eq!(
        settings.handle_input(ProductSettingsInput::FocusPrevious),
        ProductSettingsAction::Redraw(settings.preferences())
    );
    assert_eq!(settings.presentation().focus(), 6);
    assert_eq!(
        settings.handle_input(ProductSettingsInput::FocusNext),
        ProductSettingsAction::Redraw(settings.preferences())
    );
    assert_eq!(settings.presentation().focus(), 0);
    assert_eq!(
        settings.handle_pointer_motion(ROW_LEFT as u16 + 4, (ROWS_TOP + ROW_STEP) as u16 + 2),
        ProductSettingsAction::Redraw(settings.preferences())
    );
    assert_eq!(settings.presentation().focus(), 1);
    assert_eq!(
        settings.handle_input(ProductSettingsInput::Activate),
        ProductSettingsAction::Redraw(settings.preferences())
    );
    assert_eq!(settings.preferences().locale, Locale::EnUs);
    assert_eq!(settings.presentation().status, SettingsStatus::SaveFailed);
    assert_eq!(
        settings.handle_input(ProductSettingsInput::Cancel),
        ProductSettingsAction::Close
    );
}

struct ReloadRequiredStore {
    writes: Rc<Cell<usize>>,
}

#[derive(Default)]
struct PointerSettingsStore {
    saved: Cell<Option<Preferences>>,
    writes: Cell<u64>,
    next_save_error: Cell<Option<PreferencesError>>,
}

impl PreferencesPersistence for Rc<PointerSettingsStore> {
    fn reload(&mut self) -> Result<ReadPreferences, PreferencesError> {
        Ok(match self.saved.get() {
            Some(preferences) => ReadPreferences::Restored {
                preferences,
                invalid_locale: false,
                invalid_theme: false,
            },
            None => ReadPreferences::Missing,
        })
    }

    fn save(
        &mut self,
        preferences: Preferences,
    ) -> Result<nagi_persistence_contract::Revision, PreferencesError> {
        let count = self.writes.get() + 1;
        self.writes.set(count);
        if let Some(error) = self.next_save_error.take() {
            if error == PreferencesError::OutcomeUnknown {
                self.saved.set(Some(preferences));
            }
            return Err(error);
        }
        self.saved.set(Some(preferences));
        Ok(nagi_persistence_contract::Revision::new(count).unwrap())
    }
}

fn pointer_press(row: i32) -> nagi_desktop_surface_contract::SurfaceInputKind {
    nagi_desktop_surface_contract::SurfaceInputKind::PointerButton {
        button: 1,
        pressed: true,
        x: (ROW_LEFT + 4) as u16,
        y: (ROWS_TOP + row * ROW_STEP + 2) as u16,
    }
}

#[test]
fn product_profile_choices_are_visible_and_operable_with_both_inputs() {
    use crate::settings_store::{codec::ProfileChoiceUpdate, panel::ProfileChoices};
    use nagi_settings_watch_contract::ModelPreference;

    struct ProfileStore(ProfileChoices);
    impl PreferencesPersistence for ProfileStore {
        fn reload(&mut self) -> Result<ReadPreferences, PreferencesError> {
            Ok(ReadPreferences::Missing)
        }

        fn save(
            &mut self,
            _: Preferences,
        ) -> Result<nagi_persistence_contract::Revision, PreferencesError> {
            unreachable!("these rows only write Profile choices")
        }

        fn profile_choices(&self, _: Locale) -> Option<ProfileChoices> {
            Some(self.0)
        }

        fn save_profile_choice(
            &mut self,
            _: Locale,
            update: ProfileChoiceUpdate,
        ) -> Result<nagi_persistence_contract::Revision, PreferencesError> {
            match update {
                ProfileChoiceUpdate::Notifications(value) => self.0.notifications = value,
                ProfileChoiceUpdate::NotificationFocus(value) => self.0.notification_focus = value,
                ProfileChoiceUpdate::Model(value) => self.0.model = value,
            }
            Ok(nagi_persistence_contract::Revision::new(1).unwrap())
        }
    }

    for locale in [Locale::EnUs, Locale::JaJp] {
        for pointer in [false, true] {
            let mut open = || {
                Ok(ProfileStore(ProfileChoices {
                    notification_focus: false,
                    notifications: false,
                    model: ModelPreference::Automatic,
                }))
            };
            let mut mirror = |_| Ok(());
            let mut change_password = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
            let mut settings = ProductSettings::open(SettingsRuntime {
                pre_login_locale: locale,
                open: &mut open,
                mirror_locale: &mut mirror,
                change_password: &mut change_password,
            });
            let assert_label = |settings: &ProductSettings<'_, ProfileStore>, key| {
                let frame = draw(settings.presentation());
                assert!(
                    text_commands(&frame)
                        .iter()
                        .any(|(_, value, _)| *value == text(locale, key)),
                    "missing {key} for {locale:?}"
                );
            };
            assert_label(&settings, "settings.profile.title");
            let mut keyboard = ProductSettingsKeyboard::default();
            let mut activate_row =
                |settings: &mut ProductSettings<'_, ProfileStore>, row, direction| {
                    if pointer {
                        settings.handle_surface_input(&mut keyboard, pointer_press(row))
                    } else {
                        if let Some(direction) = direction {
                            settings.handle_input(direction);
                        }
                        settings.handle_input(ProductSettingsInput::Activate)
                    }
                };
            activate_row(&mut settings, 7, Some(ProductSettingsInput::FocusPrevious));
            assert_label(&settings, "settings.profile.notifications-off");
            assert_label(&settings, "settings.profile.model-automatic");
            assert_label(&settings, "settings.profile.notification-focus-off");
            assert_eq!(settings.presentation().focus(), 0);
            activate_row(&mut settings, 0, None);
            assert_label(&settings, "settings.profile.notifications-on");
            activate_row(&mut settings, 1, Some(ProductSettingsInput::FocusNext));
            assert_label(&settings, "settings.profile.model-standard");
            activate_row(&mut settings, 2, Some(ProductSettingsInput::FocusNext));
            assert_label(&settings, "settings.profile.notification-focus-on");
            assert_label(&settings, "settings.profile.notifications-on");
            activate_row(&mut settings, 2, None);
            assert_label(&settings, "settings.profile.notification-focus-off");
            activate_row(&mut settings, 3, Some(ProductSettingsInput::FocusNext));
            assert_label(&settings, "settings.profile.title");
            assert_eq!(settings.presentation().focus(), 7);
        }
    }
}

#[test]
fn settings_pointer_saves_the_visible_language_and_theme_choices() {
    let store = Rc::new(PointerSettingsStore::default());
    let mirrors = Cell::new(0);
    let mut open = || Ok(Rc::clone(&store));
    let mut mirror = |locale| {
        assert_eq!(locale, Locale::JaJp);
        mirrors.set(mirrors.get() + 1);
        Ok(())
    };
    let mut change_password = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
    let mut settings = ProductSettings::open(SettingsRuntime {
        pre_login_locale: Locale::EnUs,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    });
    let mut keyboard = ProductSettingsKeyboard::default();
    for (row, theme, writes) in [(1, ThemeMode::Light, 1), (3, ThemeMode::Dark, 2)] {
        let expected = preferences(Locale::JaJp, theme);
        assert_eq!(
            settings.handle_surface_input(&mut keyboard, pointer_press(row)),
            ProductSettingsAction::Redraw(expected)
        );
        let shown = settings.presentation();
        assert_eq!(shown.status, SettingsStatus::Idle);
        assert_eq!(shown.focus(), row as usize);
        assert_eq!(store.saved.get(), Some(expected));
        assert_eq!(store.writes.get(), writes);
        assert_eq!(mirrors.get(), writes);
    }
}

#[test]
fn settings_pointer_displays_a_save_failure_and_retries_the_same_choice() {
    let store = Rc::new(PointerSettingsStore::default());
    let initial = preferences(Locale::JaJp, ThemeMode::Light);
    store.saved.set(Some(initial));
    store
        .next_save_error
        .set(Some(PreferencesError::Unavailable));
    let mirrored = Cell::new(None);
    let mut open = || Ok(Rc::clone(&store));
    let mut mirror = |locale| {
        mirrored.set(Some(locale));
        Ok(())
    };
    let mut change_password = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
    let mut settings = ProductSettings::open(SettingsRuntime {
        pre_login_locale: Locale::JaJp,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    });
    let mut keyboard = ProductSettingsKeyboard::default();
    mirrored.set(None);

    assert_eq!(
        settings.handle_surface_input(&mut keyboard, pointer_press(3)),
        ProductSettingsAction::Redraw(initial)
    );
    assert_eq!(settings.presentation().status, SettingsStatus::SaveFailed);
    let frame = draw(settings.presentation());
    let failure = text_commands(&frame)
        .into_iter()
        .filter(|(_, _, color)| *color == ColorRole::Danger)
        .map(|(_, label, _)| label)
        .collect::<String>();
    assert_eq!(
        failure,
        text(Locale::JaJp, "settings.preferences.save-failed")
    );
    assert_eq!(store.saved.get(), Some(initial));
    assert_eq!(store.writes.get(), 1);
    assert_eq!(mirrored.get(), None);

    let updated = preferences(Locale::JaJp, ThemeMode::Dark);
    assert_eq!(
        settings.handle_surface_input(&mut keyboard, pointer_press(3)),
        ProductSettingsAction::Redraw(updated)
    );
    assert_eq!(settings.presentation().status, SettingsStatus::Idle);
    assert_eq!(store.saved.get(), Some(updated));
    assert_eq!(store.writes.get(), 2);
    assert_eq!(mirrored.get(), Some(Locale::JaJp));
}

#[test]
fn settings_pointer_reads_the_current_snapshot_before_retrying_a_conflicting_save() {
    let store = Rc::new(PointerSettingsStore::default());
    store.next_save_error.set(Some(PreferencesError::Conflict));
    let mut open = || Ok(Rc::clone(&store));
    let mut mirror = |_| Ok(());
    let mut change_password = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
    let mut settings = ProductSettings::open(SettingsRuntime {
        pre_login_locale: Locale::EnUs,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    });
    let mut keyboard = ProductSettingsKeyboard::default();
    let earlier = preferences(Locale::EnUs, ThemeMode::Light);
    assert_eq!(
        settings.handle_surface_input(&mut keyboard, pointer_press(3)),
        ProductSettingsAction::Redraw(earlier)
    );
    assert_eq!(
        settings.presentation().status,
        SettingsStatus::ReloadRequired
    );
    assert_eq!(store.saved.get(), None);
    assert_eq!(
        settings.handle_surface_input(&mut keyboard, pointer_press(3)),
        ProductSettingsAction::Ignored
    );
    assert_eq!(store.writes.get(), 1);

    let current = preferences(Locale::JaJp, ThemeMode::Light);
    store.saved.set(Some(current));
    assert_eq!(
        settings.handle_surface_input(&mut keyboard, pointer_press(5)),
        ProductSettingsAction::Redraw(current)
    );
    assert_eq!(settings.presentation().status, SettingsStatus::Idle);
    assert_eq!(store.writes.get(), 1);

    let updated = preferences(Locale::JaJp, ThemeMode::Dark);
    assert_eq!(
        settings.handle_surface_input(&mut keyboard, pointer_press(3)),
        ProductSettingsAction::Redraw(updated)
    );
    assert_eq!(store.saved.get(), Some(updated));
    assert_eq!(store.writes.get(), 2);
}

#[test]
fn settings_pointer_reloads_a_saved_choice_when_the_save_reply_is_lost() {
    let store = Rc::new(PointerSettingsStore::default());
    let initial = preferences(Locale::EnUs, ThemeMode::Light);
    store.saved.set(Some(initial));
    store
        .next_save_error
        .set(Some(PreferencesError::OutcomeUnknown));
    let mirrored = Cell::new(None);
    let mut open = || Ok(Rc::clone(&store));
    let mut mirror = |locale| {
        mirrored.set(Some(locale));
        Ok(())
    };
    let mut change_password = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
    let mut settings = ProductSettings::open(SettingsRuntime {
        pre_login_locale: Locale::EnUs,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    });
    let mut keyboard = ProductSettingsKeyboard::default();

    let committed = preferences(Locale::JaJp, ThemeMode::Light);
    assert_eq!(
        settings.handle_surface_input(&mut keyboard, pointer_press(1)),
        ProductSettingsAction::Redraw(initial)
    );
    assert_eq!(
        settings.presentation().status,
        SettingsStatus::ReloadRequired
    );
    assert_eq!(store.saved.get(), Some(committed));
    assert_eq!(mirrored.get(), None);
    assert_eq!(
        settings.handle_surface_input(&mut keyboard, pointer_press(1)),
        ProductSettingsAction::Ignored
    );
    assert_eq!(
        settings.handle_surface_input(&mut keyboard, pointer_press(5)),
        ProductSettingsAction::Redraw(committed)
    );
    assert_eq!(settings.presentation().status, SettingsStatus::Idle);
    assert_eq!(store.writes.get(), 1);
    assert_eq!(mirrored.get(), Some(Locale::JaJp));
}

#[test]
fn settings_reload_button_retries_language_sync_without_saving_again() {
    let store = Rc::new(PointerSettingsStore::default());
    let mirrors = Cell::new(0);
    let mut open = || Ok(Rc::clone(&store));
    let mut mirror = |locale| {
        assert_eq!(locale, Locale::JaJp);
        let attempts = mirrors.get() + 1;
        mirrors.set(attempts);
        if attempts == 1 {
            Err(std::io::Error::other("fixture mirror unavailable"))
        } else {
            Ok(())
        }
    };
    let mut change_password = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
    let mut settings = ProductSettings::open(SettingsRuntime {
        pre_login_locale: Locale::EnUs,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    });
    let mut keyboard = ProductSettingsKeyboard::default();
    let saved = preferences(Locale::JaJp, ThemeMode::Light);
    assert_eq!(
        settings.handle_surface_input(&mut keyboard, pointer_press(1)),
        ProductSettingsAction::Redraw(saved)
    );
    assert_eq!(
        settings.presentation().status,
        SettingsStatus::LocaleSyncFailed
    );
    assert_eq!(store.saved.get(), Some(saved));
    assert_eq!(store.writes.get(), 1);

    assert_eq!(
        settings.handle_surface_input(&mut keyboard, pointer_press(5)),
        ProductSettingsAction::Redraw(saved)
    );
    assert_eq!(settings.presentation().status, SettingsStatus::Idle);
    assert_eq!(settings.presentation().focus(), 5);
    assert_eq!(mirrors.get(), 2);
    assert_eq!(store.writes.get(), 1);
}

impl PreferencesPersistence for ReloadRequiredStore {
    fn reload(&mut self) -> Result<ReadPreferences, PreferencesError> {
        Err(PreferencesError::Conflict)
    }

    fn save(
        &mut self,
        _preferences: Preferences,
    ) -> Result<nagi_persistence_contract::Revision, PreferencesError> {
        self.writes.set(self.writes.get() + 1);
        Err(PreferencesError::Unavailable)
    }
}

#[test]
fn pointer_and_key_redraw_when_dismissing_a_notice_during_reload_required() {
    let writes = Rc::new(Cell::new(0));
    let mut open = || {
        Ok(ReloadRequiredStore {
            writes: Rc::clone(&writes),
        })
    };
    let mut mirror = |_locale| Ok(());
    let mut change_password = |_current: &[u8], _next: &[u8]| PasswordResult::Unavailable;
    let runtime = SettingsRuntime {
        pre_login_locale: Locale::EnUs,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    };
    let mut settings = ProductSettings::open(runtime);

    assert_eq!(
        settings.presentation().status,
        SettingsStatus::ReloadRequired
    );
    assert_eq!(settings.presentation().focus(), 0);
    let x = (ROW_LEFT + 4) as u16;
    let y = (ROWS_TOP + ROW_STEP + 2) as u16;
    assert_eq!(
        settings.handle_pointer_button(x, y),
        ProductSettingsAction::Redraw(settings.preferences())
    );
    assert_eq!(settings.presentation().focus(), 1);
    assert_eq!(
        settings.presentation().status,
        SettingsStatus::ReloadRequired
    );
    assert_eq!(writes.get(), 0);

    assert_eq!(
        settings.handle_pointer_button(x, y),
        ProductSettingsAction::Ignored
    );
    assert_eq!(settings.presentation().focus(), 1);
    assert_eq!(writes.get(), 0);

    settings.show_password_change_unavailable();
    let gap = (ROWS_TOP + ROW_STEP + ROW_HEIGHT) as u16;
    assert_eq!(
        settings.handle_pointer_button(x, gap),
        ProductSettingsAction::Ignored
    );
    assert_eq!(
        settings.presentation().notice,
        Some(ProductSettingsNotice::PasswordChangeUnavailable)
    );
    assert_eq!(
        settings.handle_pointer_button(x, y),
        ProductSettingsAction::Redraw(settings.preferences())
    );
    assert_eq!(settings.presentation().notice, None);
    assert_eq!(
        settings.presentation().status,
        SettingsStatus::ReloadRequired
    );
    assert_eq!(settings.presentation().focus(), 1);
    assert_eq!(writes.get(), 0);

    settings.show_password_change_unavailable();
    assert_eq!(
        settings.handle_input(ProductSettingsInput::Activate),
        ProductSettingsAction::Redraw(settings.preferences())
    );
    assert_eq!(settings.presentation().notice, None);
    assert_eq!(
        settings.presentation().status,
        SettingsStatus::ReloadRequired
    );
    assert_eq!(writes.get(), 0);
}

#[test]
fn settings_pointer_focus_outline_moves_only_at_the_drawn_row_edges() {
    use nagi_desktop_surface_contract::SurfaceInputKind;

    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut open = || Ok(RejectedStore);
        let mut mirror = |_| Ok(());
        let mut change_password = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
        let mut settings = ProductSettings::open(SettingsRuntime {
            pre_login_locale: locale,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change_password,
        });
        let mut keyboard = ProductSettingsKeyboard::default();
        let focus_rects = |settings: &ProductSettings<'_, RejectedStore>| {
            draw(settings.presentation())
                .commands
                .into_iter()
                .filter_map(|command| match command {
                    DrawCommand::Frame(bounds, ColorRole::Focus) => Some(bounds),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        assert_eq!(
            focus_rects(&settings),
            [ProductCanvasRect::new(8, 24, 304, 18)]
        );
        assert_eq!(
            settings.handle_surface_input(
                &mut keyboard,
                SurfaceInputKind::PointerMotion { x: 311, y: 161 }
            ),
            ProductSettingsAction::Redraw(settings.preferences())
        );
        let close_outline = [ProductCanvasRect::new(8, 144, 304, 18)];
        assert_eq!(focus_rects(&settings), close_outline);
        for (x, y) in [(312, 25), (7, 25), (8, 42)] {
            assert_eq!(
                settings
                    .handle_surface_input(&mut keyboard, SurfaceInputKind::PointerMotion { x, y }),
                ProductSettingsAction::Ignored
            );
            assert_eq!(focus_rects(&settings), close_outline);
        }
        assert_eq!(
            settings.handle_surface_input(
                &mut keyboard,
                SurfaceInputKind::PointerButton {
                    button: 1,
                    pressed: true,
                    x: 8,
                    y: 144
                }
            ),
            ProductSettingsAction::Close
        );
    }
}

#[test]
fn settings_pointer_saves_only_when_pressed_inside_the_drawn_preference_row() {
    use nagi_desktop_surface_contract::SurfaceInputKind;

    let store = Rc::new(PointerSettingsStore::default());
    let mut open = || Ok(Rc::clone(&store));
    let mut mirror = |_| Ok(());
    let mut change_password = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
    let mut settings = ProductSettings::open(SettingsRuntime {
        pre_login_locale: Locale::EnUs,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    });
    let mut keyboard = ProductSettingsKeyboard::default();
    let event = |x: i32, y: i32, pressed| SurfaceInputKind::PointerButton {
        button: 1,
        pressed,
        x: x as u16,
        y: y as u16,
    };
    let left = ROW_LEFT;
    let right = ROW_LEFT + ROW_WIDTH;
    let top = ROWS_TOP + 3 * ROW_STEP;
    let bottom = top + ROW_HEIGHT;

    for (x, y) in [
        (left - 1, top),
        (right, top),
        (left, top - 1),
        (left, bottom),
    ] {
        assert_eq!(
            settings.handle_surface_input(&mut keyboard, event(x, y, true)),
            ProductSettingsAction::Ignored,
            "click at ({x}, {y}) outside the Dark row"
        );
    }
    assert_eq!(settings.presentation().focus(), 0);
    assert_eq!(store.writes.get(), 0);

    let expected = preferences(Locale::EnUs, ThemeMode::Dark);
    assert_eq!(
        settings.handle_surface_input(&mut keyboard, event(right - 1, bottom - 1, true)),
        ProductSettingsAction::Redraw(expected)
    );
    assert_eq!(settings.presentation().focus(), 3);
    assert_eq!(
        settings.handle_surface_input(&mut keyboard, event(right - 1, bottom - 1, false)),
        ProductSettingsAction::Ignored
    );
    assert_eq!(store.saved.get(), Some(expected));
    assert_eq!(store.writes.get(), 1);
}

#[test]
fn desktop_primary_press_uses_the_drawn_settings_row_and_preserves_the_action_gate() {
    use nagi_desktop_surface_contract::SurfaceInputKind;

    let writes = Rc::new(Cell::new(0));
    let mut open = || {
        Ok(ReloadRequiredStore {
            writes: Rc::clone(&writes),
        })
    };
    let mut mirror = |_locale| Ok(());
    let mut change_password = |_current: &[u8], _next: &[u8]| PasswordResult::Unavailable;
    let mut settings = ProductSettings::open(SettingsRuntime {
        pre_login_locale: Locale::EnUs,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    });
    let mut keyboard = ProductSettingsKeyboard::default();
    let mut dispatch = |kind| settings.handle_surface_input(&mut keyboard, kind);

    let press = |button, pressed, row| SurfaceInputKind::PointerButton {
        button,
        pressed,
        x: ROW_LEFT as u16 + 4,
        y: (ROWS_TOP + row * ROW_STEP + 2) as u16,
    };
    for event in [press(2, true, 1), press(1, false, 1), press(0x110, true, 1)] {
        assert_eq!(dispatch(event), ProductSettingsAction::Ignored);
    }
    let original = preferences(Locale::EnUs, ThemeMode::Light);
    assert_eq!(
        dispatch(press(1, true, 1)),
        ProductSettingsAction::Redraw(original)
    );
    assert_eq!(
        dispatch(press(1, true, 4)),
        ProductSettingsAction::PasswordChangeRequested
    );
    assert_eq!(dispatch(press(1, true, 6)), ProductSettingsAction::Close);
    assert_eq!(writes.get(), 0);
    assert_eq!(settings.presentation().focus(), 6);
    assert_eq!(
        settings.presentation().status,
        SettingsStatus::ReloadRequired
    );
}

#[cfg(all(
    unix,
    target_os = "linux",
    target_arch = "x86_64",
    feature = "m10-desktop"
))]
#[test]
fn initial_frame_uses_desktop_assigned_correlation_id() {
    use std::os::unix::net::UnixStream;

    use nagi_desktop_surface_contract::{
        InputSecurityMode, SurfaceClientConfig, SurfaceInputKind, SurfaceOwnerBinding,
        SurfaceReady, SurfaceServer,
    };

    #[allow(dead_code)]
    mod focus_outline {
        include!("../../../../tests/fixtures/focus_outline.rs");
    }

    let ready = SurfaceReady {
        surface_id: 9,
        surface_generation: 4,
        max_width: PRODUCT_SETTINGS_WIDTH as u16,
        max_height: PRODUCT_SETTINGS_HEIGHT as u16,
    };
    let config = SurfaceClientConfig {
        app_id: crate::PRODUCT_SETTINGS_APP_ID,
        desktop_id: crate::PRODUCT_DESKTOP_APP_ID,
        correlation_id: ready.correlation_id(),
    };
    let binding = SurfaceOwnerBinding::new("settings-session", 44, 5, 9, 4).unwrap();
    let (app, desktop) = UnixStream::pair().unwrap();
    let mut server = SurfaceServer::new(desktop, binding, config, ready).unwrap();
    server.initialize().unwrap();
    server.focus(1).unwrap();

    let mut open = || Ok(RejectedStore);
    let mut mirror = |_| Ok(());
    let mut change = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
    let mut surface = ProductSettingsClient::connect_from_inherited(
        SettingsRuntime {
            pre_login_locale: Locale::EnUs,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change,
        },
        app,
        crate::PRODUCT_SETTINGS_APP_IDENTIFIER,
    )
    .unwrap();

    let focus_pixel = nagi_ui::color(ThemeMode::Light, ColorRole::Focus)
        .to_pixel()
        .to_le_bytes();
    for row in 0..2 {
        if row == 1 {
            assert!(server
                .dispatch_input(
                    InputSecurityMode::Ordinary,
                    SurfaceInputKind::Key {
                        code: INPUT_KEY_TAB,
                        pressed: true,
                    },
                )
                .unwrap());
            assert!(matches!(
                surface.receive_input().unwrap(),
                Some(ProductSettingsAction::Redraw(_))
            ));
        }
        std::thread::scope(|scope| {
            let frame = scope.spawn(|| {
                while server.receive_frame().unwrap() != Some(true) {}
                let frame = server.presented_frame().unwrap();
                assert_eq!(
                    (frame.width, frame.height),
                    (ready.max_width, ready.max_height)
                );
                let mask = focus_outline::mask(
                    i32::from(frame.width),
                    i32::from(frame.height),
                    (ROW_LEFT, ROWS_TOP + row * ROW_STEP, ROW_WIDTH, ROW_HEIGHT),
                );
                assert!(frame
                    .pixels
                    .chunks_exact(4)
                    .zip(mask)
                    .all(|(pixel, on_outline)| (pixel == focus_pixel) == on_outline));
            });
            surface.present_frame().unwrap();
            frame.join().unwrap();
        });
    }

    let close_button = |pressed| SurfaceInputKind::PointerButton {
        button: 1,
        pressed,
        x: (ROW_LEFT + 4) as u16,
        y: (ROWS_TOP + 6 * ROW_STEP + 2) as u16,
    };
    assert!(!server
        .dispatch_input(InputSecurityMode::Secure, close_button(true))
        .unwrap());
    assert!(server
        .dispatch_input(InputSecurityMode::Ordinary, close_button(false))
        .unwrap());
    assert_eq!(
        surface.receive_input().unwrap(),
        Some(ProductSettingsAction::Ignored)
    );
    assert!(server
        .dispatch_input(InputSecurityMode::Ordinary, close_button(true))
        .unwrap());
    assert_eq!(
        surface.receive_input().unwrap(),
        Some(ProductSettingsAction::Close)
    );
}

#[test]
fn keypad_enter_activates_the_focused_settings_control_only_on_press() {
    use nagi_desktop_surface_contract::SurfaceInputKind;

    let mut open = || Ok(UnavailableStore);
    let mut mirror = |_locale| Ok(());
    let mut change_password = |_current: &[u8], _next: &[u8]| PasswordResult::Unavailable;
    let mut settings = ProductSettings::open(SettingsRuntime {
        pre_login_locale: Locale::EnUs,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    });
    settings.handle_input(ProductSettingsInput::FocusPrevious);
    assert_eq!(settings.presentation().focus(), 6);
    let mut keyboard = ProductSettingsKeyboard::default();
    let mut keypad = |pressed| {
        settings.handle_surface_input(&mut keyboard, SurfaceInputKind::Key { code: 96, pressed })
    };
    assert_eq!(keypad(false), ProductSettingsAction::Ignored);
    assert_eq!(keypad(true), ProductSettingsAction::Close);
}

#[test]
fn shift_tab_moves_focus_backward_and_tracks_both_shift_keys() {
    let mut keyboard = ProductSettingsKeyboard::default();
    assert_eq!(
        keyboard.handle_key(42, true),
        ProductSettingsKeyInput::Ignored
    );
    assert_eq!(
        keyboard.handle_key(42, false),
        ProductSettingsKeyInput::Ignored
    );
    assert_eq!(
        keyboard.handle_key(INPUT_KEY_TAB, true),
        ProductSettingsKeyInput::Apply(ProductSettingsInput::FocusNext)
    );

    for shift in [42, 54] {
        assert_eq!(
            keyboard.handle_key(shift, true),
            ProductSettingsKeyInput::Ignored
        );
    }
    assert_eq!(
        keyboard.handle_key(42, false),
        ProductSettingsKeyInput::Ignored
    );
    assert_eq!(
        keyboard.handle_key(INPUT_KEY_TAB, true),
        ProductSettingsKeyInput::Apply(ProductSettingsInput::FocusPrevious)
    );
    assert_eq!(
        keyboard.handle_key(54, false),
        ProductSettingsKeyInput::Ignored
    );
    assert_eq!(
        keyboard.handle_key(INPUT_KEY_TAB, true),
        ProductSettingsKeyInput::Apply(ProductSettingsInput::FocusNext)
    );
    assert_eq!(
        keyboard.handle_key(INPUT_KEY_TAB, false),
        ProductSettingsKeyInput::Ignored
    );

    let mut open = || Ok(RejectedStore);
    let mut mirror = |_locale| Ok(());
    let mut change_password = |_current: &[u8], _next: &[u8]| PasswordResult::Unavailable;
    let runtime = SettingsRuntime {
        pre_login_locale: Locale::EnUs,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    };
    let mut settings = ProductSettings::open(runtime);
    assert_eq!(
        keyboard.handle_key(42, true),
        ProductSettingsKeyInput::Ignored
    );
    let ProductSettingsKeyInput::Apply(input) = keyboard.handle_key(INPUT_KEY_TAB, true) else {
        panic!("Shift+Tab must be a focus input");
    };
    assert_eq!(
        settings.handle_input(input),
        ProductSettingsAction::Redraw(settings.preferences())
    );
    assert_eq!(settings.presentation().focus(), 6);
    let canvas = draw(settings.presentation());
    assert!(canvas.commands.iter().any(|command| matches!(
        command,
        DrawCommand::Frame(bounds, ColorRole::Focus)
            if bounds.y == ROWS_TOP + 6 * ROW_STEP
    )));
}

#[test]
fn settings_forgets_held_shift_when_surface_focus_changes() {
    use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind};

    let mut open = || Ok(UnavailableStore);
    let mut mirror = |_locale| Ok(());
    let mut change_password = |_current: &[u8], _next: &[u8]| PasswordResult::Unavailable;
    let mut settings = ProductSettings::open(SettingsRuntime {
        pre_login_locale: Locale::EnUs,
        open: &mut open,
        mirror_locale: &mut mirror,
        change_password: &mut change_password,
    });
    let mut keyboard = ProductSettingsKeyboard::default();
    let send_key = |settings: &mut ProductSettings<'_, UnavailableStore>,
                    keyboard: &mut ProductSettingsKeyboard,
                    focus_generation,
                    sequence,
                    code| {
        settings.handle_surface_event(
            keyboard,
            SurfaceInputEvent {
                surface_id: 1,
                surface_generation: 1,
                focus_generation,
                sequence,
                kind: SurfaceInputKind::Key {
                    code,
                    pressed: true,
                },
            },
        )
    };

    assert_eq!(
        send_key(&mut settings, &mut keyboard, 1, 1, 42),
        ProductSettingsAction::Ignored
    );
    send_key(&mut settings, &mut keyboard, 1, 2, INPUT_KEY_TAB);
    assert_eq!(settings.presentation().focus(), 6);

    // The old focus ends before Shift is released. The next focus starts
    // with a plain Tab and advances from the last row back to the first.
    send_key(&mut settings, &mut keyboard, 2, 3, INPUT_KEY_TAB);
    assert_eq!(settings.presentation().focus(), 0);

    assert_eq!(
        send_key(&mut settings, &mut keyboard, 2, 4, 54),
        ProductSettingsAction::Ignored
    );
    send_key(&mut settings, &mut keyboard, 2, 5, INPUT_KEY_TAB);
    assert_eq!(settings.presentation().focus(), 6);
}
