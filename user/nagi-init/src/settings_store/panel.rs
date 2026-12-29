//! Settings input and presentation for the Linux desktop.

use super::{codec::ProfileChoiceUpdate, preferences::Preferences};
use libnagi::{
    InputEvent, INPUT_EVENT_KEY, INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE,
    INPUT_KEY_SPACE, INPUT_KEY_TAB, INPUT_KEY_UP,
};
use nagi_localization::Locale;
use nagi_settings_watch_contract::ModelPreference;
use nagi_ui::focus::{FocusDirection, FocusManager, FocusTarget};
use nagi_ui::ThemeMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsAction {
    Ignored,
    Redraw,
    Save(Preferences),
    SaveProfileChoice(ProfileChoiceUpdate),
    ChangePassword,
    Reload,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsStatus {
    Idle,
    SaveFailed,
    ReloadRequired,
    LocaleSyncFailed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    English,
    Japanese,
    Light,
    Dark,
    Password,
    Reload,
    Close,
    Profile,
    Notifications,
    NotificationFocus,
    Model,
    Back,
}

const ROWS: [Row; 8] = [
    Row::English,
    Row::Japanese,
    Row::Light,
    Row::Dark,
    Row::Password,
    Row::Reload,
    Row::Close,
    Row::Profile,
];
const PROFILE_ROWS: [Row; 4] = [
    Row::Notifications,
    Row::Model,
    Row::NotificationFocus,
    Row::Back,
];

pub(crate) const ROWS_TOP: i32 = 24;
pub(crate) const ROW_LEFT: i32 = 8;
pub(crate) const ROW_WIDTH: i32 = 304;
pub(crate) const ROW_HEIGHT: i32 = 18;
pub(crate) const ROW_STEP: i32 = 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProfileChoices {
    pub(crate) notifications: bool,
    pub(crate) model: ModelPreference,
    pub(crate) notification_focus: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SettingsPanel {
    focus: FocusManager<{ ROWS.len() }>,
    preferences: Preferences,
    status: SettingsStatus,
    profile_choices: Option<ProfileChoices>,
    profile_page: bool,
}

impl SettingsPanel {
    pub(crate) fn new(preferences: Preferences) -> Self {
        Self {
            focus: row_focus(ROWS.len() - 1, 0),
            preferences,
            status: SettingsStatus::Idle,
            profile_choices: None,
            profile_page: false,
        }
    }

    /// Called after the owner observes preferences or confirms their save.
    pub(crate) fn show_preferences(&mut self, preferences: Preferences) {
        self.preferences = preferences;
        self.status = SettingsStatus::Idle;
    }

    pub(crate) fn show_profile_choices(&mut self, choices: Option<ProfileChoices>) {
        self.profile_choices = choices;
        if choices.is_none() {
            self.profile_page = false;
        }
        let visible = self.rows().len();
        self.focus = row_focus(visible, self.focus().min(visible - 1));
    }

    fn rows(&self) -> &'static [Row] {
        if self.profile_page {
            &PROFILE_ROWS
        } else if self.profile_choices.is_some() {
            &ROWS
        } else {
            &ROWS[..ROWS.len() - 1]
        }
    }

    pub(crate) fn focus(&self) -> usize {
        usize::from(self.focus.focused().unwrap_or(0))
    }

    pub(crate) fn pointer_row(&self, x: u16, y: u16) -> Option<usize> {
        row_at(x, y, self.rows().len())
    }

    pub(crate) fn visible_rows(&self) -> impl ExactSizeIterator<Item = (&'static str, bool)> + '_ {
        self.rows().iter().map(|row| match row {
            Row::English => (
                "desktop.settings.option.en-US",
                self.preferences.locale == Locale::EnUs,
            ),
            Row::Japanese => (
                "desktop.settings.option.ja-JP",
                self.preferences.locale == Locale::JaJp,
            ),
            Row::Light => (
                "settings.theme.light",
                self.preferences.theme == ThemeMode::Light,
            ),
            Row::Dark => (
                "settings.theme.dark",
                self.preferences.theme == ThemeMode::Dark,
            ),
            Row::Password => ("settings.password.title", false),
            Row::Reload => ("settings.preferences.reload", false),
            Row::Close => ("settings.preferences.close", false),
            Row::Profile => ("settings.profile.title", false),
            Row::Back => ("settings.profile.back", false),
            Row::Notifications
                if self
                    .profile_choices
                    .is_some_and(|value| value.notifications) =>
            {
                ("settings.profile.notifications-on", false)
            }
            Row::Notifications => ("settings.profile.notifications-off", false),
            Row::NotificationFocus => (
                if self
                    .profile_choices
                    .is_some_and(|value| value.notification_focus)
                {
                    "settings.profile.notification-focus-on"
                } else {
                    "settings.profile.notification-focus-off"
                },
                false,
            ),
            Row::Model => (
                match self.profile_choices.map(|value| value.model) {
                    Some(ModelPreference::Standard) => "settings.profile.model-standard",
                    Some(ModelPreference::Lite) => "settings.profile.model-lite",
                    _ => "settings.profile.model-automatic",
                },
                false,
            ),
        })
    }

    pub(crate) fn show_save_error(&mut self, status: SettingsStatus) {
        self.status = status;
    }

    pub(crate) fn on_key(&mut self, event: InputEvent) -> SettingsAction {
        if event.event_type != INPUT_EVENT_KEY || event.value != 1 {
            return SettingsAction::Ignored;
        }
        match event.code {
            INPUT_KEY_TAB | INPUT_KEY_DOWN => {
                self.focus.advance(FocusDirection::Forward);
                SettingsAction::Redraw
            }
            INPUT_KEY_UP => {
                self.focus.advance(FocusDirection::Backward);
                SettingsAction::Redraw
            }
            INPUT_KEY_ENTER | INPUT_KEY_SPACE => self.activate(self.rows()[self.focus()]),
            INPUT_KEY_ESCAPE => SettingsAction::Close,
            _ => SettingsAction::Ignored,
        }
    }

    pub(crate) fn on_pointer_motion(&mut self, x: u16, y: u16) -> SettingsAction {
        let Some(index) = self.pointer_row(x, y) else {
            return SettingsAction::Ignored;
        };
        if self.focus() == index {
            return SettingsAction::Ignored;
        }
        self.focus.focus(index as u16);
        SettingsAction::Redraw
    }

    pub(crate) fn on_primary_pointer_button(&mut self, x: u16, y: u16) -> SettingsAction {
        let Some(index) = self.pointer_row(x, y) else {
            return SettingsAction::Ignored;
        };
        self.focus.focus(index as u16);
        self.activate(self.rows()[index])
    }

    fn activate(&mut self, row: Row) -> SettingsAction {
        if self.status == SettingsStatus::ReloadRequired
            && matches!(
                row,
                Row::Notifications | Row::NotificationFocus | Row::Model
            )
        {
            return SettingsAction::Ignored;
        }
        let mut preferences = self.preferences;
        match row {
            Row::English => preferences.locale = Locale::EnUs,
            Row::Japanese => preferences.locale = Locale::JaJp,
            Row::Light => preferences.theme = ThemeMode::Light,
            Row::Dark => preferences.theme = ThemeMode::Dark,
            Row::Password => return SettingsAction::ChangePassword,
            Row::Reload => return SettingsAction::Reload,
            Row::Close => return SettingsAction::Close,
            Row::Profile => {
                self.profile_page = true;
                self.focus = row_focus(self.rows().len(), 0);
                return SettingsAction::Redraw;
            }
            Row::Back => {
                self.profile_page = false;
                self.focus = row_focus(self.rows().len(), ROWS.len() - 1);
                return SettingsAction::Redraw;
            }
            Row::Notifications => {
                return match self.profile_choices {
                    Some(settings) => SettingsAction::SaveProfileChoice(
                        ProfileChoiceUpdate::Notifications(!settings.notifications),
                    ),
                    None => SettingsAction::Ignored,
                };
            }
            Row::NotificationFocus => {
                return match self.profile_choices {
                    Some(settings) => SettingsAction::SaveProfileChoice(
                        ProfileChoiceUpdate::NotificationFocus(!settings.notification_focus),
                    ),
                    None => SettingsAction::Ignored,
                };
            }
            Row::Model => {
                return match self.profile_choices {
                    Some(settings) => {
                        let next = match settings.model {
                            ModelPreference::Automatic => ModelPreference::Standard,
                            ModelPreference::Standard => ModelPreference::Lite,
                            ModelPreference::Lite => ModelPreference::Automatic,
                        };
                        SettingsAction::SaveProfileChoice(ProfileChoiceUpdate::Model(next))
                    }
                    None => SettingsAction::Ignored,
                };
            }
        }
        if self.status == SettingsStatus::ReloadRequired {
            SettingsAction::Ignored
        } else {
            SettingsAction::Save(preferences)
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "m10-desktop"))]
    pub(crate) fn render(&self, painter: &mut crate::ui::Painter<'_>) {
        use crate::ui::Rect;
        use nagi_localization::text;
        use nagi_ui::{color, ColorRole};

        let Preferences { locale, theme } = self.preferences;
        let pixel = |role| color(theme, role).to_pixel();
        let label = |key| text(locale, key).as_bytes();
        painter.fill(Rect::new(0, 0, 320, 200), pixel(ColorRole::Canvas));
        painter.fill(Rect::new(0, 0, 320, 20), pixel(ColorRole::SurfaceSunken));
        painter.text(
            8,
            6,
            label("settings.app.title"),
            pixel(ColorRole::TextPrimary),
        );

        for (index, (key, selected)) in self.visible_rows().enumerate() {
            let y = ROWS_TOP + index as i32 * ROW_STEP;
            let bounds = Rect::new(ROW_LEFT, y, ROW_WIDTH, ROW_HEIGHT);
            painter.fill(bounds, pixel(ColorRole::Surface));
            if index == self.focus() {
                painter.frame(bounds, pixel(ColorRole::Focus));
            }
            if selected {
                painter.text(14, y + 5, b"*", pixel(ColorRole::TextPrimary));
            }
            painter.text(25, y + 5, label(key), pixel(ColorRole::TextPrimary));
        }

        let error = match self.status {
            SettingsStatus::Idle => return,
            SettingsStatus::SaveFailed => "settings.preferences.save-failed",
            SettingsStatus::ReloadRequired => "settings.preferences.reload-required",
            SettingsStatus::LocaleSyncFailed => "settings.preferences.locale-sync-failed",
        };
        let status_top = if self.profile_choices.is_some() {
            187
        } else {
            173
        };
        painter.text(8, status_top, label(error), pixel(ColorRole::Danger));
    }
}

/// Rows use visible positions as focus IDs and rebuild the scope on a page change.
fn row_focus(visible: usize, focused: usize) -> FocusManager<{ ROWS.len() }> {
    let mut focus = FocusManager::new(std::array::from_fn(|index| {
        FocusTarget::new(index as u16, index < visible)
    }));
    focus.focus(focused as u16);
    focus
}

fn row_at(x: u16, y: u16, rows: usize) -> Option<usize> {
    let (x, y) = (i32::from(x), i32::from(y));
    if !(ROW_LEFT..ROW_LEFT + ROW_WIDTH).contains(&x) || y < ROWS_TOP {
        return None;
    }
    let offset = y - ROWS_TOP;
    let index = (offset / ROW_STEP) as usize;
    if index >= rows || offset % ROW_STEP >= ROW_HEIGHT {
        None
    } else {
        Some(index)
    }
}

#[cfg(test)]
#[path = "panel/tests.rs"]
mod tests;
