//! Backend-neutral drawing contract for the three-pane Files view.
//!
//! A Shell adapter maps the semantic color and type roles to its existing
//! Nagi palette and text painter. This module owns Files layout only; it does
//! not create a window, read input, or access a filesystem.

use nagi_ui::{ColorRole, TypeRole};

use crate::{
    localization::{self, Locale},
    EntryKind, FileEntry, FilesLayout, InspectorTab, ResourceId,
};

const OUTER_INSET: i32 = 5;
const PANE_GAP: i32 = 4;
const BREADCRUMB_HEIGHT: i32 = 22;
const PANE_TITLE_HEIGHT: i32 = 22;
const ROW_HEIGHT: i32 = 18;
// Row and text padding, the kind marker, an ellipsis, and one wide glyph.
const MIN_RESOURCE_PANE_WIDTH: i32 = 14 + 21 + 10 + 10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FilesCanvasRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl FilesCanvasRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Minimal drawing surface implemented by a Shell's existing Painter.
///
/// `text` draws one line at the top-left of `bounds`, applies the supplied
/// Nagi typography and color roles, and clips the line to those bounds.
pub trait FilesCanvas {
    fn fill_rect(&mut self, bounds: FilesCanvasRect, color: ColorRole);
    fn frame_rect(&mut self, bounds: FilesCanvasRect, color: ColorRole);
    fn text(
        &mut self,
        bounds: FilesCanvasRect,
        value: &str,
        typography: TypeRole,
        color: ColorRole,
    );
}

/// Draw a `FilesLayout` using a Shell-provided canvas and the shared Nagi UI
/// color/typography roles. `bounds` is the component's allotted pixel area.
pub fn draw_three_pane(
    canvas: &mut impl FilesCanvas,
    bounds: FilesCanvasRect,
    layout: &FilesLayout,
    empty_message: &str,
    locale: Locale,
) {
    draw_three_pane_at(canvas, bounds, layout, empty_message, locale, None);
}

pub(crate) fn draw_three_pane_at(
    canvas: &mut impl FilesCanvas,
    bounds: FilesCanvasRect,
    layout: &FilesLayout,
    empty_message: &str,
    locale: Locale,
    resource_scroll: Option<usize>,
) {
    if bounds.width <= 0 || bounds.height <= 0 {
        return;
    }

    canvas.fill_rect(bounds, ColorRole::Canvas);

    let breadcrumb_top = 2.min(bounds.height);
    let breadcrumb = FilesCanvasRect::new(
        bounds.x + OUTER_INSET.min(bounds.width),
        bounds.y.saturating_add(breadcrumb_top),
        (bounds.width - OUTER_INSET * 2).max(0),
        (BREADCRUMB_HEIGHT - 2).min(bounds.height - breadcrumb_top),
    );
    if breadcrumb.width > 0 && breadcrumb.height > 0 {
        canvas.text(
            breadcrumb,
            &breadcrumb_text(layout, locale, breadcrumb.width),
            TypeRole::Caption,
            ColorRole::TextSecondary,
        );
    }

    let [sidebar, resources, inspector] = pane_bounds(bounds);

    draw_pane(canvas, sidebar, localized(locale, "files.pane.locations"));
    draw_pane(canvas, resources, localized(locale, "files.pane.resources"));
    draw_pane(canvas, inspector, localized(locale, "files.pane.inspector"));

    draw_sidebar(canvas, sidebar, layout, locale);
    draw_resources(canvas, resources, layout, empty_message, resource_scroll);
    draw_inspector(canvas, inspector, layout, locale);
}

/// Resolves a pointer position to the visible resource row that is actually
/// drawn at that position. Coordinates use the same pixel space as `bounds`;
/// this is an app-local hit test and does not interpret transport events.
pub(crate) fn hit_test_resource(
    bounds: FilesCanvasRect,
    layout: &FilesLayout,
    x: i32,
    y: i32,
) -> Option<ResourceId> {
    hit_test_scrolled_resource(bounds, layout, x, y, None)
}

pub(crate) fn hit_test_scrolled_resource(
    bounds: FilesCanvasRect,
    layout: &FilesLayout,
    x: i32,
    y: i32,
    scroll: Option<usize>,
) -> Option<ResourceId> {
    if bounds.width <= 0 || bounds.height <= 0 {
        return None;
    }
    let resources = pane_bounds(bounds)[1];
    let rows_top = resources.y + PANE_TITLE_HEIGHT;
    if y < rows_top {
        return None;
    }
    let row_index = ((y - rows_top) / ROW_HEIGHT) as usize;
    let entry = drawn_resources(bounds, layout, scroll).get(row_index)?;
    let row = resource_row_bounds(resources, row_index)?;
    (x >= row.x && x < row.x + row.width && y >= row.y && y < row.y + row.height)
        .then_some(entry.id)
}

/// The same resource slice is used by the renderer, click targets and actions.
pub(crate) fn drawn_resources(
    bounds: FilesCanvasRect,
    layout: &FilesLayout,
    scroll: Option<usize>,
) -> &[FileEntry] {
    resource_slice(pane_bounds(bounds)[1], layout, scroll)
}

fn resource_slice(
    resources: FilesCanvasRect,
    layout: &FilesLayout,
    scroll: Option<usize>,
) -> &[FileEntry] {
    let rows = visible_row_count(resources);
    if !resource_rows_are_drawn(resources) || rows == 0 {
        return &[];
    }
    let first = scroll
        .map(|scroll| scroll.min(layout.resources.len().saturating_sub(rows)))
        .unwrap_or_else(|| first_visible_resource(resources, layout));
    &layout.resources[first..first.saturating_add(rows).min(layout.resources.len())]
}

pub(crate) fn resource_wheel_scroll(
    bounds: FilesCanvasRect,
    x: u16,
    y: u16,
    entries: usize,
) -> Option<usize> {
    let resources = pane_bounds(bounds)[1];
    let rows = visible_row_count(resources);
    let first = resource_row_bounds(resources, 0)?;
    let (x, y) = (i32::from(x), i32::from(y));
    ((first.x..first.x + first.width).contains(&x)
        && (first.y..first.y + rows as i32 * ROW_HEIGHT).contains(&y))
    .then_some(entries.saturating_sub(rows))
}

pub(crate) fn focused_resource_scroll(bounds: FilesCanvasRect, layout: &FilesLayout) -> usize {
    first_visible_resource(pane_bounds(bounds)[1], layout)
}

fn pane_bounds(bounds: FilesCanvasRect) -> [FilesCanvasRect; 3] {
    let content_x = bounds.x + OUTER_INSET.min(bounds.width);
    let content_top = BREADCRUMB_HEIGHT.min(bounds.height);
    let content_y = bounds.y.saturating_add(content_top);
    let content_width = (bounds.width - OUTER_INSET * 2 - PANE_GAP * 2).max(0);
    let content_height = (bounds.height - OUTER_INSET)
        .max(content_top)
        .saturating_sub(content_top);
    let sidebar_width = content_width * 26 / 100;
    let resources_width = content_width * 44 / 100;
    let inspector_width = content_width - sidebar_width - resources_width;

    [
        FilesCanvasRect::new(content_x, content_y, sidebar_width, content_height),
        FilesCanvasRect::new(
            content_x + sidebar_width + PANE_GAP,
            content_y,
            resources_width,
            content_height,
        ),
        FilesCanvasRect::new(
            content_x + sidebar_width + PANE_GAP + resources_width + PANE_GAP,
            content_y,
            inspector_width,
            content_height,
        ),
    ]
}

fn visible_row_count(bounds: FilesCanvasRect) -> usize {
    ((bounds.height - PANE_TITLE_HEIGHT).max(0) / ROW_HEIGHT) as usize
}

/// Index of the first drawn resource. A list longer than the pane scrolls just
/// far enough to keep the focused row visible.
fn first_visible_resource(bounds: FilesCanvasRect, layout: &FilesLayout) -> usize {
    layout
        .focused
        .and_then(|id| layout.resources.iter().position(|entry| entry.id == id))
        .map_or(0, |row| (row + 1).saturating_sub(visible_row_count(bounds)))
}

/// Bounds of the drawn row `index`, counted from the first visible resource.
fn resource_row_bounds(bounds: FilesCanvasRect, index: usize) -> Option<FilesCanvasRect> {
    if !resource_rows_are_drawn(bounds) {
        return None;
    }
    let rows_top = bounds.y + PANE_TITLE_HEIGHT;
    if index >= visible_row_count(bounds) {
        return None;
    }
    Some(FilesCanvasRect::new(
        bounds.x + 3,
        rows_top + index as i32 * ROW_HEIGHT,
        (bounds.width - 6).max(0),
        ROW_HEIGHT,
    ))
}

fn resource_rows_are_drawn(bounds: FilesCanvasRect) -> bool {
    bounds.width >= MIN_RESOURCE_PANE_WIDTH && bounds.height > 1
}

fn draw_pane(canvas: &mut impl FilesCanvas, bounds: FilesCanvasRect, title: &str) {
    if bounds.width <= 0 || bounds.height <= 0 {
        return;
    }
    canvas.fill_rect(bounds, ColorRole::Surface);
    canvas.frame_rect(bounds, ColorRole::Border);
    if bounds.width <= 8 || bounds.height <= 1 {
        return;
    }
    let title_bounds = FilesCanvasRect::new(
        bounds.x + 4,
        bounds.y + 1,
        (bounds.width - 8).max(0),
        (PANE_TITLE_HEIGHT - 2).min(bounds.height - 1),
    );
    canvas.text(title_bounds, title, TypeRole::Label, ColorRole::TextPrimary);
}

fn draw_sidebar(
    canvas: &mut impl FilesCanvas,
    bounds: FilesCanvasRect,
    layout: &FilesLayout,
    locale: Locale,
) {
    if bounds.width <= 8 || bounds.height <= 1 {
        return;
    }
    let mut row_y = bounds.y + PANE_TITLE_HEIGHT;
    for item in &layout.sidebar {
        if row_y + ROW_HEIGHT > bounds.y + bounds.height {
            break;
        }
        let row = FilesCanvasRect::new(bounds.x + 4, row_y, (bounds.width - 8).max(0), ROW_HEIGHT);
        canvas.text(
            row,
            localized(locale, item.label_key),
            TypeRole::Caption,
            ColorRole::TextSecondary,
        );
        row_y += ROW_HEIGHT;
    }
}

fn draw_resources(
    canvas: &mut impl FilesCanvas,
    bounds: FilesCanvasRect,
    layout: &FilesLayout,
    empty_message: &str,
    resource_scroll: Option<usize>,
) {
    if !resource_rows_are_drawn(bounds) {
        return;
    }
    let rows_top = bounds.y + PANE_TITLE_HEIGHT;
    if layout.resources.is_empty() {
        let empty = FilesCanvasRect::new(
            bounds.x + 6,
            rows_top + 2,
            (bounds.width - 12).max(0),
            ROW_HEIGHT,
        );
        if empty.y < bounds.y || empty.y + empty.height > bounds.y + bounds.height {
            return;
        }
        canvas.text(
            empty,
            empty_message,
            TypeRole::Caption,
            ColorRole::TextSecondary,
        );
        return;
    }

    for (index, entry) in resource_slice(bounds, layout, resource_scroll)
        .iter()
        .enumerate()
    {
        let Some(row) = resource_row_bounds(bounds, index) else {
            continue;
        };
        let selected = layout.selected.contains(&entry.id);
        if selected {
            canvas.fill_rect(row, ColorRole::Selection);
        }
        if layout.focused == Some(entry.id) {
            canvas.frame_rect(row, ColorRole::Focus);
        }
        let text_bounds = FilesCanvasRect::new(row.x + 4, row.y, row.width - 8, row.height);
        let marker = kind_marker(entry.kind);
        let name = fit_caption_tail(
            entry.name.as_str(),
            text_bounds.width - caption_width(marker) - caption_advance(' '),
        );
        let value = format!("{marker} {name}");
        canvas.text(
            text_bounds,
            &value,
            TypeRole::Caption,
            ColorRole::TextPrimary,
        );
    }
}

fn draw_inspector(
    canvas: &mut impl FilesCanvas,
    bounds: FilesCanvasRect,
    layout: &FilesLayout,
    locale: Locale,
) {
    if bounds.width <= 12 || bounds.height <= 1 {
        return;
    }
    let Some(entry) = layout.inspector.as_ref() else {
        let value = localized(locale, "files.inspector.no_selection");
        draw_inspector_text(
            canvas,
            bounds,
            bounds.y + PANE_TITLE_HEIGHT + 2,
            value,
            TypeRole::SecondaryBody,
            ColorRole::TextSecondary,
        );
        return;
    };

    let mut row_y = bounds.y + PANE_TITLE_HEIGHT + 2;
    if !draw_inspector_text(
        canvas,
        bounds,
        row_y,
        entry.name.as_str(),
        TypeRole::Label,
        ColorRole::TextPrimary,
    ) {
        return;
    }
    row_y += ROW_HEIGHT + 2;

    let tab = inspector_tab_text(locale, layout.inspector_tab);
    if !draw_inspector_text(
        canvas,
        bounds,
        row_y,
        tab,
        TypeRole::Caption,
        ColorRole::TextSecondary,
    ) {
        return;
    }
    row_y += ROW_HEIGHT;

    let kind = format!(
        "{}: {}",
        localized(locale, "files.inspector.kind"),
        entry_kind_text(locale, entry.kind)
    );
    if !draw_inspector_text(
        canvas,
        bounds,
        row_y,
        &kind,
        TypeRole::Caption,
        ColorRole::TextSecondary,
    ) {
        return;
    }
    row_y += ROW_HEIGHT;

    let size = entry
        .size_bytes
        .map_or_else(|| "—".to_owned(), |bytes| format!("{bytes} B"));
    if !draw_inspector_pair(
        canvas,
        bounds,
        row_y,
        localized(locale, "files.inspector.size"),
        &size,
    ) {
        return;
    }
    row_y += ROW_HEIGHT * 2;

    let location = fit_caption_tail(
        &inspector_location(entry, locale),
        (bounds.width - 12).max(0),
    );
    draw_inspector_pair(
        canvas,
        bounds,
        row_y,
        localized(locale, "files.inspector.location"),
        &location,
    );
}

fn draw_inspector_pair(
    canvas: &mut impl FilesCanvas,
    bounds: FilesCanvasRect,
    row_y: i32,
    label: &str,
    value: &str,
) -> bool {
    let value_y = row_y.saturating_add(ROW_HEIGHT);
    if !inspector_row_fits(bounds, row_y) || !inspector_row_fits(bounds, value_y) {
        return false;
    }
    let width = (bounds.width - 12).max(0);
    canvas.text(
        FilesCanvasRect::new(bounds.x + 6, row_y, width, ROW_HEIGHT),
        label,
        TypeRole::Caption,
        ColorRole::TextSecondary,
    );
    canvas.text(
        FilesCanvasRect::new(bounds.x + 6, value_y, width, ROW_HEIGHT),
        value,
        TypeRole::Caption,
        ColorRole::TextPrimary,
    );
    true
}

fn inspector_row_fits(bounds: FilesCanvasRect, row_y: i32) -> bool {
    row_y >= bounds.y && row_y.saturating_add(ROW_HEIGHT) <= bounds.y.saturating_add(bounds.height)
}

fn draw_inspector_text(
    canvas: &mut impl FilesCanvas,
    bounds: FilesCanvasRect,
    row_y: i32,
    value: &str,
    typography: TypeRole,
    color: ColorRole,
) -> bool {
    if !inspector_row_fits(bounds, row_y) {
        return false;
    }
    canvas.text(
        FilesCanvasRect::new(bounds.x + 6, row_y, (bounds.width - 12).max(0), ROW_HEIGHT),
        value,
        typography,
        color,
    );
    true
}

pub(crate) fn breadcrumb_text(layout: &FilesLayout, locale: Locale, max_width: i32) -> String {
    let value = if layout.breadcrumbs.is_empty() {
        localized(locale, "files.title").to_owned()
    } else {
        let labels = layout
            .breadcrumbs
            .iter()
            .map(|item| {
                if item.location.is_root() {
                    localized(locale, "files.sidebar.home")
                } else {
                    item.label.as_str()
                }
            })
            .collect::<Vec<_>>();
        if labels.len() <= 3 {
            labels.join(" - ")
        } else {
            [
                labels[0],
                "…",
                labels[labels.len() - 2],
                labels[labels.len() - 1],
            ]
            .join(" - ")
        }
    };
    fit_caption_tail(&value, max_width)
}

const ELLIPSIS: char = '…';

fn fit_caption_tail(value: &str, max_width: i32) -> String {
    if caption_width(value) <= max_width {
        return value.to_owned();
    }
    let ellipsis_width = caption_advance(ELLIPSIS);
    if max_width < ellipsis_width {
        return String::new();
    }

    let mut used = ellipsis_width;
    let mut start = value.len();
    for (index, character) in value.char_indices().rev() {
        let advance = caption_advance(character);
        if used.saturating_add(advance) > max_width {
            break;
        }
        used += advance;
        start = index;
    }

    let mut fitted = String::with_capacity(1 + value.len() - start);
    fitted.push(ELLIPSIS);
    fitted.push_str(&value[start..]);
    fitted
}

fn caption_width(value: &str) -> i32 {
    value.chars().map(caption_advance).sum()
}

fn caption_advance(character: char) -> i32 {
    // These advances match the Files Caption glyph table closely enough to
    // keep the tail visible in the actual RGBA8 painter. Unknown non-ASCII
    // glyphs fall back to a narrower glyph, so charging them the Japanese
    // advance is conservative.
    if character.is_ascii() {
        7
    } else {
        10
    }
}

fn inspector_location(entry: &FileEntry, locale: Locale) -> String {
    if entry.location.is_root() {
        return localized(locale, "files.sidebar.home").to_owned();
    }
    let components: Vec<_> = entry
        .location
        .as_str()
        .split('/')
        .filter(|component| !component.is_empty())
        .collect();
    match components.as_slice() {
        [] => localized(locale, "files.sidebar.home").to_owned(),
        [value] => (*value).to_owned(),
        values if values.len() <= 3 => values.join(" - "),
        values => format!(
            "… - {} - {}",
            values[values.len() - 2],
            values[values.len() - 1]
        ),
    }
}

fn localized<'a>(locale: Locale, key: &'a str) -> &'a str {
    localization::text(locale, key).unwrap_or(key)
}

fn inspector_tab_text(locale: Locale, tab: InspectorTab) -> &'static str {
    let key = match tab {
        InspectorTab::Preview => "files.inspector.preview",
        InspectorTab::Metadata => "files.inspector.metadata",
        InspectorTab::Activity => "files.inspector.activity",
        InspectorTab::Versions => "files.inspector.versions",
        InspectorTab::Provenance => "files.inspector.provenance",
    };
    localized(locale, key)
}

fn entry_kind_text(locale: Locale, kind: EntryKind) -> &'static str {
    let key = match kind {
        EntryKind::Folder => "files.kind.folder",
        EntryKind::File => "files.kind.file",
        EntryKind::Symlink => "files.kind.symlink",
        EntryKind::Unsupported => "files.kind.unsupported",
    };
    localized(locale, key)
}

fn kind_marker(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Folder => "D:",
        EntryKind::File => "F:",
        EntryKind::Symlink => "L:",
        EntryKind::Unsupported => "U:",
    }
}

#[cfg(test)]
#[path = "canvas_tests.rs"]
mod tests;
