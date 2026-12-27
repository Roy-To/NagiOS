//! Home app list state shared by any surface that shows Home.
//!
//! The screen owns the listed apps, the selection and the reason an app could
//! not be started. It never reads a registry and never starts anything: the
//! host passes in a [`HomeSnapshot`] and dispatches the typed action.

use nagi_model::AppId;
use nagi_ui::interaction::KeyCode;

use crate::actions::{ActionAvailability, TypedAction};
use crate::home::{HomeApp, HomeError, HomeSnapshot};
use crate::localization::{Locale, LocalizationCatalog, MESSAGE_KEYS};

/// What the host does after a key press.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HomeKeyAction {
    Ignored,
    Redraw,
    /// Take a new snapshot, pass it to [`HomeScreen::receive`] and draw.
    Reload,
    /// Dispatch the action of the selected app with the host's own checks.
    Launch(TypedAction),
    /// Dispatch the action the same way. Home stays as it is for the way back.
    OpenSearch(TypedAction),
    Close,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HomePhase {
    /// Waiting for a snapshot.
    Loading,
    Ready,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HomeRow {
    pub app_id: AppId,
    pub name: String,
    /// Whether Enter starts the app.
    pub can_launch: bool,
    /// How the app can be started, or why it cannot.
    pub availability: String,
    pub selected: bool,
}

/// Localized text for one drawing of the screen.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HomeFrame {
    pub phase: HomePhase,
    pub title: String,
    pub status: String,
    /// Some apps could not be read and are not in `rows`.
    pub incomplete: bool,
    pub rows: Vec<HomeRow>,
    /// The keys that do something in this state.
    pub keys: Vec<String>,
    /// The key that opens Search. It gives way first where room is short.
    pub search_key: String,
}

pub struct HomeScreen {
    locale: Locale,
    phase: HomePhase,
    apps: Vec<HomeApp>,
    /// The last list lacks apps that could not be read.
    incomplete: bool,
    /// Kept by identity, so a new list can never move it to another app.
    selected: Option<AppId>,
    /// Enter was pressed on the selected app, which cannot be started.
    refused: bool,
    /// PID 1 refused to open the app that Home sent, so Home stays visible.
    open_refused: bool,
}

impl HomeScreen {
    pub fn new(locale: Locale) -> Self {
        Self {
            locale,
            phase: HomePhase::Loading,
            apps: Vec::new(),
            incomplete: false,
            selected: None,
            refused: false,
            open_refused: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn apps_mut(&mut self) -> &mut [HomeApp] {
        &mut self.apps
    }

    pub fn phase(&self) -> HomePhase {
        self.phase
    }

    /// Replaces the list. After an error no app of the earlier list stays, as
    /// it may be gone or no longer allowed to start. The selection is kept for
    /// the next list; until then no app is listed, so none can be started.
    pub fn receive(&mut self, outcome: Result<HomeSnapshot, HomeError>) {
        self.refused = false;
        self.open_refused = false;
        (self.phase, self.apps, self.incomplete) = match outcome {
            Ok(snapshot) => (HomePhase::Ready, snapshot.apps, snapshot.apps_incomplete),
            Err(_) => (HomePhase::Failed, Vec::new(), false),
        };
        // The selected app may be one of those that could not be read.
        let known = self.phase == HomePhase::Ready && !self.incomplete;
        if known && self.selected_index().is_none() {
            self.selected = None;
        }
    }

    /// Keep the list and the selected app, and show that the owner did not
    /// accept opening it. The next selection or accepted open clears the state.
    pub fn receive_open_refused(&mut self, app_id: AppId) {
        if self.apps.iter().any(|app| app.descriptor.app_id == app_id) {
            self.selected = Some(app_id);
        }
        self.refused = false;
        self.open_refused = true;
    }

    pub fn handle_key(&mut self, key: KeyCode) -> HomeKeyAction {
        match key {
            KeyCode::Escape => HomeKeyAction::Close,
            // Search does not depend on the app list, so this always works.
            KeyCode::Tab => HomeKeyAction::OpenSearch(TypedAction::OpenSearch),
            KeyCode::ArrowDown | KeyCode::ArrowUp | KeyCode::Home | KeyCode::End => {
                self.move_to(key)
            }
            KeyCode::Enter if self.can_reload() => {
                self.phase = HomePhase::Loading;
                self.apps.clear();
                self.incomplete = false;
                HomeKeyAction::Reload
            }
            KeyCode::Enter => match self.selected_index().map(|index| &self.apps[index]) {
                None => HomeKeyAction::Ignored,
                Some(app) if can_launch(app) => {
                    HomeKeyAction::Launch(app.descriptor.launch_action.clone())
                }
                Some(_) if self.refused => HomeKeyAction::Ignored,
                Some(_) => {
                    self.refused = true;
                    HomeKeyAction::Redraw
                }
            },
            _ => HomeKeyAction::Ignored,
        }
    }

    /// Whether Enter asks for the list again: there is none, or it lacks apps
    /// and there is no selected row for Enter to start.
    fn can_reload(&self) -> bool {
        self.phase == HomePhase::Failed || (self.incomplete && self.selected_index().is_none())
    }

    /// The first arrow press selects the first app; the ends do not wrap.
    fn move_to(&mut self, key: KeyCode) -> HomeKeyAction {
        let Some(last) = self.apps.len().checked_sub(1) else {
            return HomeKeyAction::Ignored;
        };
        let target = match (key, self.selected_index()) {
            (KeyCode::Home, _) => 0,
            (KeyCode::End, _) => last,
            (_, None) => 0,
            (KeyCode::ArrowDown, Some(index)) => (index + 1).min(last),
            (_, Some(index)) => index.saturating_sub(1),
        };
        let target = Some(self.apps[target].descriptor.app_id);
        if target == self.selected && !self.refused && !self.open_refused {
            return HomeKeyAction::Ignored;
        }
        self.selected = target;
        self.refused = false;
        self.open_refused = false;
        HomeKeyAction::Redraw
    }

    #[cfg(all(unix, feature = "linux-product-entry"))]
    pub(crate) fn select_app(&mut self, id: AppId) -> bool {
        if !self.apps.iter().any(|app| app.descriptor.app_id == id) {
            return false;
        }
        if self.selected != Some(id) {
            self.selected = Some(id);
            self.refused = false;
            self.open_refused = false;
        }
        true
    }

    #[cfg(all(unix, feature = "linux-product-entry"))]
    pub(crate) fn scroll_wheel(
        &mut self,
        wheel: &mut nagi_desktop_surface_contract::VerticalWheel,
        focus_generation: u64,
        vertical: i16,
    ) -> bool {
        let Some(last) = self.apps.len().checked_sub(1) else {
            return false;
        };
        let current = self.selected_index().unwrap_or(0);
        let next = wheel.scroll_position(focus_generation, vertical, current, last);
        next != current && self.select_app(self.apps[next].descriptor.app_id)
    }

    fn selected_index(&self) -> Option<usize> {
        let selected = self.selected?;
        self.apps
            .iter()
            .position(|app| app.descriptor.app_id == selected)
    }

    pub fn frame(&self) -> HomeFrame {
        let text = |key: &str| LocalizationCatalog.resolve(key, self.locale);
        let selected = self.selected_index();
        let rows: Vec<_> = self
            .apps
            .iter()
            .enumerate()
            .map(|(index, app)| {
                let can_launch = can_launch(app);
                let availability = if can_launch {
                    app.action_availability.localization_key()
                } else {
                    refusal_key(app)
                };
                HomeRow {
                    app_id: app.descriptor.app_id,
                    name: app
                        .descriptor
                        .display_name(&LocalizationCatalog, self.locale),
                    can_launch,
                    availability: text(availability),
                    selected: selected == Some(index),
                }
            })
            .collect();
        let chosen = selected.map(|index| &rows[index]);
        let status = match (self.phase, chosen) {
            (_, _) if self.open_refused => text("home.open_refused"),
            (_, Some(row)) if self.refused => row.availability.clone(),
            (HomePhase::Loading, _) => text("home.loading"),
            (HomePhase::Failed, _) => text("home.apps_error"),
            (HomePhase::Ready, _) if rows.is_empty() && self.incomplete => {
                text("home.apps_incomplete")
            }
            (HomePhase::Ready, _) if rows.is_empty() => text("home.no_apps"),
            (HomePhase::Ready, _) => {
                let count = format!("{} {}", text("home.apps_section"), rows.len());
                if self.incomplete {
                    format!("{count} {}", text("home.apps_incomplete"))
                } else {
                    count
                }
            }
        };
        let mut keys = Vec::new();
        if self.can_reload() {
            keys.push(text("home.key_reload"));
        }
        // An arrow does nothing on the only row, once chosen, unless it clears a refusal.
        if rows.len() > 1
            || (rows.len() == 1 && (chosen.is_none() || self.refused || self.open_refused))
        {
            keys.push(text("search.key_select"));
        }
        if chosen.is_some_and(|row| row.can_launch) {
            keys.push(text("search.key_open"));
        }
        keys.push(text("search.key_close"));
        HomeFrame {
            phase: self.phase,
            title: text("home.title"),
            status,
            incomplete: self.incomplete,
            rows,
            keys,
            search_key: text("home.key_search"),
        }
    }

    /// Accessibility items for the current frame. Unlike the frame-only
    /// helper in the surface module, this includes the owner's refusal as an
    /// alert while the list remains visible.
    pub fn items(&self) -> Vec<crate::surface::ScreenItem> {
        crate::surface::home_items_with_refusal(&self.frame(), self.open_refused)
    }
}

/// An action that names another app is never offered, whatever the registry says.
fn can_launch(app: &HomeApp) -> bool {
    let id = app.descriptor.app_id;
    app.action_availability.is_enabled()
        && matches!(app.descriptor.launch_action, TypedAction::LaunchApp { app_id } if app_id == id)
}

/// The registry's own reason where the catalog has a text for it, or else the
/// general one for the state.
fn refusal_key(app: &HomeApp) -> &str {
    match &app.action_availability {
        ActionAvailability::ComingSoon { reason_key }
        | ActionAvailability::Unavailable { reason_key }
        | ActionAvailability::Unlaunchable { reason_key }
            if MESSAGE_KEYS.contains(&reason_key.as_str()) =>
        {
            reason_key
        }
        availability if availability.is_enabled() => "availability.unavailable",
        availability => availability.localization_key(),
    }
}
