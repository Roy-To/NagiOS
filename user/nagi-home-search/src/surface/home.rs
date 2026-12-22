//! Draws the Home app list with the rows, keys and text of the Search surface.

use nagi_ui::interaction::ComponentKind;
use nagi_ui::text::MessageKey;
use nagi_ui::{role_for_component, AccessibleNode, AccessibleState, ColorRole, KeyboardOperation};

use super::{
    draw_keys, draw_lines, draw_rows, wrap, wrap_keys, Canvas, ListRow, SearchImage, LINE_PITCH,
    MARGIN, ROW_HEIGHT,
};
use crate::home_screen::{HomeFrame, HomePhase, HomeRow};

/// Shared metadata plus the text that is not a catalog message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HomeItem {
    pub node: AccessibleNode,
    /// The name of an app and how it can be started, or why it cannot.
    pub text: Option<String>,
}

/// The state of the list, then the list and each app in the drawn order. Apps
/// that cannot be started stay reachable, so their reason can be read.
pub fn home_items(frame: &HomeFrame) -> Vec<HomeItem> {
    let node = |kind, name| AccessibleNode {
        role: role_for_component(kind),
        name: MessageKey::new(name),
        description: None,
        state: AccessibleState::new(),
        focusable: false,
        keyboard: KeyboardOperation::None,
    };
    let (kind, name) = match frame.phase {
        HomePhase::Loading => (ComponentKind::ProgressIndicator, "home.loading"),
        HomePhase::Failed => (ComponentKind::ErrorState, "home.apps_error"),
        HomePhase::Ready if frame.rows.is_empty() => (ComponentKind::EmptyState, "home.no_apps"),
        HomePhase::Ready => (ComponentKind::List, "home.apps_section"),
    };
    let mut state = node(kind, name);
    state.state.busy = frame.phase == HomePhase::Loading;
    let mut items = vec![HomeItem {
        node: state,
        text: None,
    }];
    for row in &frame.rows {
        let mut app = node(ComponentKind::ListItem, "home.app_item");
        app.focusable = true;
        app.keyboard = KeyboardOperation::NavigateAndActivate;
        app.state.disabled = !row.can_launch;
        app.state.selected = row.selected;
        app.state.focused = row.selected;
        items.push(HomeItem {
            node: app,
            text: Some(format!("{}: {}", row.name, row.availability)),
        });
    }
    items
}

/// Draws one frame at any size. Lines that do not fit are left out whole: the
/// title first, then the keys, then the status. A row, which has its own reason
/// text, stays longest.
pub fn draw_home(frame: &HomeFrame, width: u16, height: u16) -> SearchImage {
    let mut canvas = Canvas::new(width, height);
    let (surface_width, surface_height) = (i32::from(width), i32::from(height));
    canvas.fill(0, 0, surface_width, surface_height, ColorRole::Canvas);
    let text_width = surface_width - 2 * MARGIN;

    let status = wrap(&frame.status, text_width);
    let keys = wrap_keys(&frame.keys, text_width);
    let keys_height = keys.len() as i32 * LINE_PITCH + 5;
    let list_height = if frame.rows.is_empty() { 0 } else { ROW_HEIGHT };
    let needed = 2 + status.len() as i32 * LINE_PITCH + list_height;
    let show_title = 18 + needed + keys_height <= surface_height;
    let show_keys = needed + keys_height <= surface_height;

    let mut y = 2;
    if show_title {
        canvas.text(MARGIN, 7, &frame.title, ColorRole::TextPrimary);
        y = 20;
    }
    let mut bottom = surface_height;
    if show_keys {
        bottom -= keys_height;
        draw_keys(&mut canvas, &keys, bottom);
    }
    let role = if frame.phase == HomePhase::Failed {
        ColorRole::Danger
    } else {
        ColorRole::TextSecondary
    };
    y = draw_lines(
        &mut canvas,
        &status,
        y,
        bottom - list_height,
        text_width,
        role,
    );
    let rows: Vec<_> = frame.rows.iter().map(list_row).collect();
    let shows_selection = draw_rows(&mut canvas, &rows, y, bottom, text_width);
    SearchImage {
        width,
        height,
        rgba8: canvas.rgba8,
        shows_selection,
    }
}

fn list_row(row: &HomeRow) -> ListRow<'_> {
    ListRow {
        title: &row.name,
        detail: row.availability.clone(),
        enabled: row.can_launch,
        selected: row.selected,
    }
}
