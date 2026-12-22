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
    ProductSettingsPresentation {
        preferences: preferences(locale, theme),
        status,
        focus,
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
fn direct_pointer_press_redraws_a_focus_change_while_reload_is_required() {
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
}
