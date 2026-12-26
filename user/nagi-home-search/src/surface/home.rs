//! Draws the Home app list with the rows, keys and text of the Search surface.

use nagi_model::AppId;
use nagi_ui::interaction::ComponentKind;
use nagi_ui::{ColorRole, KeyboardOperation};

use super::items::{plain_node, ScreenItem};
use super::{
    draw_keys, draw_lines, draw_rows, width_of, wrap, wrap_keys, Canvas, ListRow, RowTarget,
    SearchImage, GLYPH_HEIGHT, LINE_PITCH, MARGIN, ROW_HEIGHT,
};
use crate::home_screen::{HomeFrame, HomePhase, HomeRow};

/// The state of the list, a warning when apps are missing from it, then each app
/// in the drawn order. Apps
/// that cannot be started stay reachable, so their reason can be read. The text
/// of an app is its name and how it can be started, or why it cannot.
pub fn home_items(frame: &HomeFrame) -> Vec<ScreenItem> {
    home_items_with_refusal(frame, false)
}

/// Accessibility items with the owner refusal known by [`HomeScreen`]. The
/// public frame keeps its existing shape for callers that construct it.
///
/// [`HomeScreen`]: crate::HomeScreen
pub(crate) fn home_items_with_refusal(frame: &HomeFrame, open_refused: bool) -> Vec<ScreenItem> {
    let (kind, name) = match frame.phase {
        HomePhase::Loading => (ComponentKind::ProgressIndicator, "home.loading"),
        HomePhase::Failed => (ComponentKind::ErrorState, "home.apps_error"),
        HomePhase::Ready if frame.rows.is_empty() && frame.incomplete => {
            (ComponentKind::ErrorState, "home.apps_incomplete")
        }
        HomePhase::Ready if frame.rows.is_empty() => (ComponentKind::EmptyState, "home.no_apps"),
        HomePhase::Ready => (ComponentKind::List, "home.apps_section"),
    };
    let mut state = plain_node(kind, name);
    state.state.busy = frame.phase == HomePhase::Loading;
    let mut items = vec![ScreenItem {
        node: state,
        text: None,
    }];
    if open_refused {
        items.push(ScreenItem {
            node: plain_node(ComponentKind::ErrorState, "home.open_refused"),
            text: None,
        });
    }
    if frame.incomplete && !frame.rows.is_empty() {
        items.push(ScreenItem {
            node: plain_node(ComponentKind::ErrorState, "home.apps_incomplete"),
            text: None,
        });
    }
    for row in &frame.rows {
        let mut app = plain_node(ComponentKind::ListItem, "home.app_item");
        app.focusable = true;
        app.keyboard = KeyboardOperation::NavigateAndActivate;
        app.state.disabled = !row.can_launch;
        app.state.selected = row.selected;
        app.state.focused = row.selected;
        items.push(ScreenItem {
            node: app,
            text: Some(format!("{}: {}", row.name, row.availability)),
        });
    }
    items
}

/// Draws one frame at any size. Lines that do not fit are left out whole: the
/// key for Search first, then the title, the other keys and the status. A row,
/// which has its own reason text, stays longest.
pub fn draw_home(frame: &HomeFrame, width: u16, height: u16) -> SearchImage {
    draw_home_with_targets(frame, width, height).0
}

#[derive(Clone, Copy)]
pub(crate) struct SearchEntryTarget {
    left: i32,
    top: i32,
    width: i32,
}

impl SearchEntryTarget {
    const PADDING: i32 = 2;
    const HEIGHT: i32 = GLYPH_HEIGHT + 2 * Self::PADDING;

    #[cfg(all(unix, feature = "linux-product-entry"))]
    pub(crate) fn contains(self, x: u16, y: u16) -> bool {
        (self.left..self.left + self.width).contains(&i32::from(x))
            && (self.top..self.top + Self::HEIGHT).contains(&i32::from(y))
    }
}

pub(crate) fn draw_home_with_targets(
    frame: &HomeFrame,
    width: u16,
    height: u16,
) -> (
    SearchImage,
    Vec<RowTarget<AppId>>,
    Option<SearchEntryTarget>,
) {
    let mut canvas = Canvas::new(width, height);
    let (surface_width, surface_height) = (i32::from(width), i32::from(height));
    canvas.fill(0, 0, surface_width, surface_height, ColorRole::Canvas);
    let text_width = surface_width - 2 * MARGIN;

    let status = wrap(&frame.status, text_width);
    let mut keys = wrap_keys(&frame.keys, text_width);
    let height_of = |keys: &[String]| keys.len() as i32 * LINE_PITCH + 5;
    let list_height = if frame.rows.is_empty() { 0 } else { ROW_HEIGHT };
    let needed = 2 + status.len() as i32 * LINE_PITCH + list_height;
    let all_keys: Vec<_> = frame
        .keys
        .iter()
        .chain([&frame.search_key])
        .cloned()
        .collect();
    let all_keys = wrap_keys(&all_keys, text_width);
    let show_search_entry = !frame.search_key.is_empty()
        && width_of(&frame.search_key) <= text_width
        && 18 + needed + height_of(&all_keys) <= surface_height;
    if show_search_entry {
        keys = all_keys;
    }
    let keys_height = height_of(&keys);
    let show_title = 18 + needed + keys_height <= surface_height;
    let show_keys = needed + keys_height <= surface_height;

    let mut y = 2;
    if show_title {
        canvas.text(MARGIN, 7, &frame.title, ColorRole::TextPrimary);
        y = 20;
    }
    let mut bottom = surface_height;
    let mut search_entry = None;
    if show_keys {
        bottom -= keys_height;
        if show_search_entry {
            if let Some(prefix) = keys
                .last()
                .and_then(|line| line.strip_suffix(&frame.search_key))
            {
                let padding = SearchEntryTarget::PADDING;
                let target = SearchEntryTarget {
                    left: MARGIN + width_of(prefix) - padding,
                    top: bottom + (keys.len() as i32 - 1) * LINE_PITCH,
                    width: width_of(&frame.search_key) + 2 * padding,
                };
                canvas.fill(
                    target.left,
                    target.top,
                    target.width,
                    SearchEntryTarget::HEIGHT,
                    ColorRole::Surface,
                );
                canvas.frame(
                    target.left,
                    target.top,
                    target.width,
                    SearchEntryTarget::HEIGHT,
                    ColorRole::Border,
                );
                search_entry = Some(target);
            }
        }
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
    let mut targets = Vec::new();
    let shows_selection = draw_rows(&mut canvas, &rows, y, bottom, text_width, |index, top| {
        targets.push(RowTarget {
            id: frame.rows[index].app_id,
            top,
            width: text_width,
        });
    });
    (
        SearchImage {
            width,
            height,
            rgba8: canvas.rgba8,
            shows_selection,
        },
        targets,
        search_entry,
    )
}

fn list_row(row: &HomeRow) -> ListRow<'_> {
    ListRow {
        title: &row.name,
        detail: row.availability.clone(),
        enabled: row.can_launch,
        selected: row.selected,
    }
}
