//! Draws the Search screen with the shared colors and the shared app font.
//!
//! This only turns a [`SearchFrame`] into pixels. It opens no window, reads no
//! input device and calls no provider; a host presents the image and passes
//! key presses to [`SearchScreen::handle_key`](crate::SearchScreen::handle_key).

use std::ops::Range;

use nagi_ui::interaction::ComponentKind;
use nagi_ui::text::MessageKey;
use nagi_ui::{
    color, role_for_component, AccessibleNode, AccessibleState, ColorRole, KeyboardOperation,
    ThemeMode,
};

use crate::screen::{CategoryTab, SearchFrame, SearchRow, EVERYTHING};
use crate::search::SearchCategory;

mod home;
mod items;
#[cfg(all(unix, feature = "linux-product-entry"))]
pub(crate) use home::draw_home_with_targets;
pub(crate) use home::home_items_with_refusal;
pub use home::{draw_home, home_items};
pub use items::{search_items, ScreenItem};

#[path = "../../nagi-init/src/font_japanese_generated.rs"]
mod generated_font;

const GLYPH_HEIGHT: i32 = 9;
const LINE_PITCH: i32 = GLYPH_HEIGHT + 2;
const MARGIN: i32 = 8;
const FIELD_HEIGHT: i32 = 18;
const FIELD_TEXT_LEFT: i32 = MARGIN + 5;
/// Two lines of text inside the selection frame.
const ROW_HEIGHT: i32 = 26;
/// One line of text inside the frame of the selected category.
const STRIP_HEIGHT: i32 = 17;
/// Room for both marks and a shortened name.
const STRIP_MIN_WIDTH: i32 = 60;
/// Space between a category name and its frame.
const TAB_PADDING: i32 = 4;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchImage {
    pub width: u16,
    pub height: u16,
    pub rgba8: Vec<u8>,
    /// Whether the selected row and at least the start of its title are on the
    /// image. A surface may be too small for that; the host then must not pass
    /// Enter for this selection.
    pub shows_selection: bool,
}

#[cfg(all(unix, feature = "linux-product-entry"))]
pub(crate) fn draw_local_ai(
    (width, height): (u16, u16),
    title: &str,
    label: &str,
    prompt: &str,
    body: &str,
    keys: &str,
    first_line: &mut usize,
) -> SearchImage {
    let mut canvas = Canvas::new(width, height);
    let (w, h) = (i32::from(width), i32::from(height));
    let room = w - 2 * MARGIN;
    canvas.fill(0, 0, w, h, ColorRole::Canvas);
    canvas.text(
        MARGIN,
        7,
        fitting_start(title, room),
        ColorRole::TextPrimary,
    );
    canvas.text(
        MARGIN,
        24,
        fitting_start(label, room),
        ColorRole::TextSecondary,
    );
    canvas.frame(MARGIN, 38, room, 19, ColorRole::TextSecondary);
    canvas.text(
        MARGIN + 4,
        43,
        fitting_end(prompt, room - 8),
        ColorRole::TextPrimary,
    );
    let start = 66;
    let bottom = h - 24;
    let lines: Vec<_> = body.lines().flat_map(|line| wrap(line, room)).collect();
    let visible_lines = ((bottom - start) / LINE_PITCH).max(1) as usize;
    *first_line = (*first_line).min(lines.len().saturating_sub(visible_lines));
    draw_lines(
        &mut canvas,
        &lines[*first_line..],
        start,
        bottom,
        room,
        ColorRole::TextPrimary,
    );
    canvas.text(
        MARGIN,
        h - 17,
        fitting_start(keys, room),
        ColorRole::TextSecondary,
    );
    SearchImage {
        width,
        height,
        rgba8: canvas.rgba8,
        shows_selection: false,
    }
}

/// The text field. Up and Down move the selection in the list below it without
/// taking its focus. The name is a key of this crate's catalog.
pub fn field_node(frame: &SearchFrame) -> AccessibleNode {
    AccessibleNode {
        role: role_for_component(ComponentKind::SearchField),
        name: MessageKey::new("search.search_placeholder"),
        description: Some(MessageKey::new("search.empty_prompt")),
        state: AccessibleState {
            focused: !frame.categories_focused,
            ..AccessibleState::new()
        },
        focusable: true,
        keyboard: KeyboardOperation::EditText,
    }
}

/// The category strip, or `None` while there is nothing to choose between.
pub fn category_list_node(frame: &SearchFrame) -> Option<AccessibleNode> {
    (!frame.categories.is_empty()).then(|| AccessibleNode {
        role: role_for_component(ComponentKind::Tabs),
        name: MessageKey::new("search.category_list_label"),
        description: None,
        state: AccessibleState::new(),
        focusable: false,
        keyboard: KeyboardOperation::RovingFocus,
    })
}

/// One node per category of the strip, in the drawn order. Only the selected
/// one takes the focus.
pub fn category_nodes(frame: &SearchFrame) -> Vec<AccessibleNode> {
    let node = |tab: &CategoryTab| AccessibleNode {
        role: role_for_component(ComponentKind::TabSegment),
        name: MessageKey::new(
            tab.category
                .map_or(EVERYTHING, SearchCategory::localization_key),
        ),
        description: None,
        state: AccessibleState {
            selected: tab.selected,
            focused: tab.selected && frame.categories_focused,
            ..AccessibleState::new()
        },
        focusable: tab.selected,
        keyboard: KeyboardOperation::RovingFocus,
    };
    frame.categories.iter().map(node).collect()
}

/// Whether a surface of this size shows the strip along with a result. The
/// answer does not depend on which category is chosen, so choosing one cannot
/// take away the strip that leads back.
pub(crate) fn strip_fits(tabs: &[CategoryTab], status: &str, width: u16, height: u16) -> bool {
    let text_width = i32::from(width) - 2 * MARGIN;
    if tabs.is_empty() || text_width < STRIP_MIN_WIDTH {
        return false;
    }
    let statuses = tabs.iter().map(|tab| tab.status.as_str()).chain([status]);
    let lines = statuses.map(|status| wrap(status, text_width).len()).max();
    let status_height = lines.unwrap_or(0) as i32 * LINE_PITCH;
    FIELD_HEIGHT + 4 + status_height + ROW_HEIGHT + STRIP_HEIGHT <= i32::from(height)
}

/// Draws one frame at any size, which the screen should know from
/// [`set_surface`](crate::SearchScreen::set_surface). Lines that do not fit are left out whole: the
/// title first, then the keys, then the categories. The text field and the
/// status stay longest; the status names the chosen category.
pub fn draw(frame: &SearchFrame, width: u16, height: u16) -> SearchImage {
    draw_with_targets(frame, width, height, None).0
}

#[derive(Default)]
pub(crate) struct SearchTargets {
    pub(crate) rows: Vec<RowTarget<u64>>,
    pub(crate) categories: Vec<CategoryTarget>,
    pub(crate) field: Option<SearchFieldTarget>,
    pub(crate) footer: Option<FooterTarget>,
}

pub(crate) fn draw_with_targets(
    frame: &SearchFrame,
    width: u16,
    height: u16,
    close_label: Option<&str>,
) -> (SearchImage, SearchTargets) {
    let mut canvas = Canvas::new(width, height);
    let (surface_width, surface_height) = (i32::from(width), i32::from(height));
    canvas.fill(0, 0, surface_width, surface_height, ColorRole::Canvas);
    let text_width = surface_width - 2 * MARGIN;

    let status = wrap(&frame.status, text_width);
    let keys = wrap_keys(&frame.keys, text_width);
    let status_height = status.len() as i32 * LINE_PITCH;
    let keys_height = keys.len() as i32 * LINE_PITCH + 5;
    let list_height = if frame.rows.is_empty() { 0 } else { ROW_HEIGHT };
    let needed = FIELD_HEIGHT + 4 + status_height + list_height;
    let show_strip = strip_fits(&frame.categories, &frame.status, width, height);
    let needed = needed + if show_strip { STRIP_HEIGHT } else { 0 };
    let title_fits = width_of(&frame.title) <= text_width;
    let (show_title, show_keys) = if title_fits && 20 + needed + keys_height <= surface_height {
        (true, true)
    } else {
        (false, needed + keys_height <= surface_height)
    };

    if show_title {
        canvas.text(MARGIN, 7, &frame.title, ColorRole::TextPrimary);
    }
    let field_y = if show_title { 20 } else { 0 };
    // Typing goes to the field from anywhere, so without a strip on the image
    // the field keeps the focus frame.
    let strip_focused = show_strip && frame.categories_focused;
    let visible_query = draw_field(&mut canvas, frame, field_y, text_width, !strip_focused);

    let mut bottom = surface_height;
    let mut targets = SearchTargets {
        field: (text_width > 0 && field_y < surface_height).then_some(SearchFieldTarget {
            top: field_y,
            bottom: (field_y + FIELD_HEIGHT).min(surface_height),
            width: text_width,
            visible_query,
        }),
        ..SearchTargets::default()
    };
    if show_keys {
        bottom -= keys_height;
        targets.footer = close_label
            .and_then(|label| draw_footer_button(&mut canvas, &keys, bottom, text_width, label));
        draw_keys(&mut canvas, &keys, bottom);
    }

    let mut y = field_y + FIELD_HEIGHT + 4;
    for line in &status {
        if y + GLYPH_HEIGHT <= bottom {
            canvas.text(
                MARGIN,
                y,
                fitting_start(line, text_width),
                ColorRole::TextSecondary,
            );
            y += LINE_PITCH;
        }
    }
    if show_strip {
        draw_strip(&mut canvas, frame, y, text_width, &mut targets.categories);
        y += STRIP_HEIGHT;
    }
    // Problems go above the results but leave room for one of them.
    let issues: Vec<String> = frame
        .issues
        .iter()
        .flat_map(|issue| wrap(&issue.text, text_width))
        .collect();
    let list_top = bottom - list_height;
    y = draw_lines(
        &mut canvas,
        &issues,
        y,
        list_top,
        text_width,
        ColorRole::Danger,
    );
    let rows: Vec<_> = frame.rows.iter().map(list_row).collect();
    let shows_selection = draw_rows(&mut canvas, &rows, y, bottom, text_width, |index, top| {
        targets.rows.push(RowTarget {
            id: frame.rows[index].result_id,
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
    )
}

fn draw_field(
    canvas: &mut Canvas,
    frame: &SearchFrame,
    y: i32,
    width: i32,
    focused: bool,
) -> Range<usize> {
    canvas.fill(MARGIN, y, width, FIELD_HEIGHT, ColorRole::Surface);
    let border = if focused {
        ColorRole::Focus
    } else {
        ColorRole::Border
    };
    canvas.frame(MARGIN, y, width, FIELD_HEIGHT, border);
    let (x, room) = (FIELD_TEXT_LEFT, width - 12);
    let text_y = y + 5;
    let (caret_offset, before, after) = around_caret(&frame.query, frame.caret, room);
    let caret = x + width_of(before);
    canvas.text(x, text_y, before, ColorRole::TextPrimary);
    canvas.text(caret, text_y, after, ColorRole::TextPrimary);
    if frame.query.is_empty() {
        let placeholder = fitting_start(&frame.placeholder, room - 3);
        canvas.text(x + 3, text_y, placeholder, ColorRole::TextSecondary);
    }
    if focused && room > 0 {
        canvas.fill(caret, y + 4, 1, FIELD_HEIGHT - 8, ColorRole::TextPrimary);
    }
    (caret_offset - before.len())..(caret_offset + after.len())
}

/// Draws the categories on one line. Where they do not all fit, the line starts
/// late enough to show the selected one, and marks tell where the others are.
fn draw_strip(
    canvas: &mut Canvas,
    frame: &SearchFrame,
    y: i32,
    width: i32,
    targets: &mut Vec<CategoryTarget>,
) {
    let tabs = &frame.categories;
    let tab_width = |tab: &CategoryTab| width_of(&tab.label) + 2 * TAB_PADDING;
    let selected = tabs.iter().position(|tab| tab.selected).unwrap_or(0);
    let total: i32 = tabs.iter().map(tab_width).sum();
    let (mut left, mut room, mut first) = (MARGIN, width, 0);
    if total > width {
        let mark = width_of("<") + 2;
        left += mark;
        room -= 2 * mark;
        let mut used = tab_width(&tabs[selected]);
        first = selected;
        while first > 0 && used + tab_width(&tabs[first - 1]) <= room {
            first -= 1;
            used += tab_width(&tabs[first]);
        }
    }
    let text_y = y + 3;
    if first > 0 {
        canvas.text(MARGIN, text_y, "<", ColorRole::TextSecondary);
    }
    let end = left + room;
    let mut x = left;
    for (index, tab) in tabs.iter().enumerate().skip(first) {
        if x + tab_width(tab) > end && index != selected {
            canvas.text(end + 2, text_y, ">", ColorRole::TextSecondary);
            break;
        }
        let label = shortened(&tab.label, room - 2 * TAB_PADDING);
        let label_width = width_of(&label) + 2 * TAB_PADDING;
        let mut color = ColorRole::TextSecondary;
        if tab.selected {
            color = ColorRole::TextPrimary;
            let border = if frame.categories_focused {
                ColorRole::Focus
            } else {
                ColorRole::Border
            };
            canvas.fill(x, y, label_width, STRIP_HEIGHT - 2, ColorRole::Surface);
            canvas.frame(x, y, label_width, STRIP_HEIGHT - 2, border);
        }
        canvas.text(x + TAB_PADDING, text_y, &label, color);
        targets.push(CategoryTarget {
            category: tab.category,
            left: x,
            top: y,
            width: label_width,
        });
        x += label_width;
    }
}

/// One tab actually drawn in the last Search frame.
#[cfg_attr(not(all(unix, feature = "linux-product-entry")), allow(dead_code))]
pub(crate) struct CategoryTarget {
    pub(crate) category: Option<SearchCategory>,
    left: i32,
    top: i32,
    width: i32,
}

#[cfg(all(unix, feature = "linux-product-entry"))]
impl CategoryTarget {
    pub(crate) fn contains(&self, x: u16, y: u16) -> bool {
        (self.left..self.left + self.width).contains(&i32::from(x))
            && (self.top..self.top + STRIP_HEIGHT - 2).contains(&i32::from(y))
    }
}

/// The visible bounds of the search field, excluding its surrounding margins.
#[cfg_attr(not(all(unix, feature = "linux-product-entry")), allow(dead_code))]
pub(crate) struct SearchFieldTarget {
    top: i32,
    bottom: i32,
    width: i32,
    visible_query: Range<usize>,
}

#[cfg(all(unix, feature = "linux-product-entry"))]
impl SearchFieldTarget {
    pub(crate) fn caret_at(&self, query: &str, x: u16, y: u16) -> Option<usize> {
        let (x, y) = (i32::from(x), i32::from(y));
        if !(MARGIN..MARGIN + self.width).contains(&x) || !(self.top..self.bottom).contains(&y) {
            return None;
        }

        let visible = query.get(self.visible_query.clone())?;
        let mut left = FIELD_TEXT_LEFT;
        for (offset, character) in visible.char_indices() {
            let advance = glyph(character).advance;
            if x < left + advance / 2 {
                return Some(self.visible_query.start + offset);
            }
            left += advance;
        }
        Some(self.visible_query.end)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct FooterTarget {
    left: i32,
    top: i32,
    width: i32,
}

impl FooterTarget {
    const PADDING: i32 = 2;
    const HEIGHT: i32 = GLYPH_HEIGHT + 2 * Self::PADDING;

    #[cfg(all(unix, feature = "linux-product-entry"))]
    pub(crate) fn contains(self, x: u16, y: u16) -> bool {
        (self.left..self.left + self.width).contains(&i32::from(x))
            && (self.top..self.top + Self::HEIGHT).contains(&i32::from(y))
    }
}

/// Adds a button around the complete final hint, before drawing the footer text.
fn draw_footer_button(
    canvas: &mut Canvas,
    lines: &[String],
    top: i32,
    text_width: i32,
    label: &str,
) -> Option<FooterTarget> {
    let final_line = lines.last()?;
    let prefix = final_line.strip_suffix(label)?;
    if label.is_empty() || width_of(final_line) > text_width {
        return None;
    }

    let padding = FooterTarget::PADDING;
    let target = FooterTarget {
        left: MARGIN + width_of(prefix) - padding,
        top: top + (lines.len() as i32 - 1) * LINE_PITCH,
        width: width_of(label) + 2 * padding,
    };
    canvas.fill(
        target.left,
        target.top,
        target.width,
        FooterTarget::HEIGHT,
        ColorRole::Surface,
    );
    canvas.frame(
        target.left,
        target.top,
        target.width,
        FooterTarget::HEIGHT,
        ColorRole::Border,
    );
    Some(target)
}

fn draw_keys(canvas: &mut Canvas, lines: &[String], top: i32) {
    for (index, line) in (0..).zip(lines) {
        let y = top + 2 + index * LINE_PITCH;
        canvas.text(MARGIN, y, line, ColorRole::TextSecondary);
    }
}

/// Draws the lines that fit above `bottom` and marks the last one if there are
/// more. Returns where the next thing goes.
fn draw_lines(
    canvas: &mut Canvas,
    lines: &[String],
    mut y: i32,
    bottom: i32,
    width: i32,
    role: ColorRole,
) -> i32 {
    let room = ((bottom - y) / LINE_PITCH).max(0) as usize;
    for (index, line) in lines.iter().take(room).enumerate() {
        if index + 1 == room && lines.len() > room && width >= width_of("...") {
            let line = format!("{}...", fitting_start(line, width - width_of("...")));
            canvas.text(MARGIN, y, &line, role);
        } else {
            canvas.text(MARGIN, y, fitting_start(line, width), role);
        }
        y += LINE_PITCH;
    }
    y
}

/// One row of a list: a title and one line of detail.
struct ListRow<'a> {
    title: &'a str,
    detail: String,
    enabled: bool,
    selected: bool,
}

fn list_row(row: &SearchRow) -> ListRow<'_> {
    let mut detail = row.category_label.clone();
    // Say why a row cannot be opened before anything that may be cut off.
    let reason = row.availability_label.as_ref().filter(|_| !row.can_open);
    for part in reason.into_iter().chain(&row.subtitle) {
        detail.push_str("  ");
        detail.push_str(part);
    }
    ListRow {
        title: &row.title,
        detail,
        enabled: row.can_open,
        selected: row.selected,
    }
}

/// A readable row from the last drawn frame.
pub(crate) struct RowTarget<Id> {
    pub(crate) id: Id,
    top: i32,
    width: i32,
}

impl<Id> RowTarget<Id> {
    pub(crate) fn contains(&self, x: u16, y: u16) -> bool {
        (MARGIN..MARGIN + self.width).contains(&i32::from(x))
            && (self.top..self.top + ROW_HEIGHT - 1).contains(&i32::from(y))
    }
}

/// Draws the rows that fit, late enough to show the selected one. Returns
/// whether that row and at least the start of its title are on the image.
fn draw_rows(
    canvas: &mut Canvas,
    rows: &[ListRow],
    y: i32,
    bottom: i32,
    width: i32,
    mut target: impl FnMut(usize, i32),
) -> bool {
    let visible = ((bottom - y) / ROW_HEIGHT).max(0) as usize;
    let selected = rows.iter().position(|row| row.selected);
    let first = selected.map_or(0, |index| (index + 1).saturating_sub(visible));
    let mut shows_selection = false;
    for (index, row) in rows.iter().enumerate().skip(first).take(visible) {
        let top = y + (index - first) as i32 * ROW_HEIGHT;
        if draw_row(canvas, row, top, width) {
            shows_selection |= row.selected;
            target(index, top);
        }
    }
    shows_selection
}

/// Room for text inside the selection frame of a row.
fn row_text_width(width: i32) -> i32 {
    width - 10
}

fn draw_row(canvas: &mut Canvas, row: &ListRow, y: i32, width: i32) -> bool {
    let (x, room) = (MARGIN + 5, row_text_width(width));
    let Some(title) = visible_title(row.title, room) else {
        return false;
    };
    if row.selected {
        canvas.fill(MARGIN, y, width, ROW_HEIGHT - 1, ColorRole::Surface);
        canvas.frame(MARGIN, y, width, ROW_HEIGHT - 1, ColorRole::Focus);
    }
    let title_role = if row.enabled {
        ColorRole::TextPrimary
    } else {
        ColorRole::TextSecondary
    };
    canvas.text(x, y + 3, &title, title_role);
    let detail = shortened(&row.detail, room);
    canvas.text(x, y + 14, &detail, ColorRole::TextSecondary);
    true
}

/// Break text at spaces, or anywhere in text without them.
fn wrap(value: &str, width: i32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut rest = value.trim();
    while !rest.is_empty() {
        let mut end = fitting_start(rest, width).len();
        if end < rest.len() {
            // Take one character even where none fits, so this always ends.
            end = end.max(rest.chars().next().map_or(0, char::len_utf8));
            if rest[end..].starts_with(|next: char| next.is_ascii_graphic()) {
                let word = rest[..end].trim_end_matches(|c: char| c.is_ascii_graphic());
                if !word.is_empty() {
                    end = word.len();
                }
            }
        }
        lines.push(rest[..end].trim_end().to_owned());
        rest = rest[end..].trim_start();
    }
    lines
}

/// Put as many keys on a line as fit, without breaking one of them.
fn wrap_keys(keys: &[String], width: i32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for key in keys.iter().filter(|key| width_of(key) <= width) {
        match lines.last_mut() {
            Some(line) if width_of(line) + width_of("  ") + width_of(key) <= width => {
                line.push_str("  ");
                line.push_str(key);
            }
            _ => lines.push(key.clone()),
        }
    }
    lines
}

/// The title as a row shows it. `None` when no letter of it would be drawn.
fn visible_title(title: &str, width: i32) -> Option<String> {
    let whole = width_of(title) <= width;
    let start = if whole {
        title
    } else {
        fitting_start(title, width - width_of("..."))
    };
    (!start.trim().is_empty()).then(|| shortened(title, width))
}

fn shortened(value: &str, width: i32) -> String {
    if width_of(value) <= width {
        return value.to_owned();
    }
    let ellipsis_width = width_of("...");
    if width < ellipsis_width {
        return fitting_start(value, width).to_owned();
    }
    format!("{}...", fitting_start(value, width - ellipsis_width))
}

fn width_of(value: &str) -> i32 {
    value
        .chars()
        .map(|character| glyph(character).advance)
        .sum()
}

/// The longest start of `value` that fits in `width`.
fn fitting_start(value: &str, width: i32) -> &str {
    let mut used = 0;
    for (offset, character) in value.char_indices() {
        used += glyph(character).advance;
        if used > width {
            return &value[..offset];
        }
    }
    value
}

/// The parts of a one-line field to show before and after the caret: as much as
/// fits, with some of the text after the caret where there is any.
fn around_caret(text: &str, caret: usize, room: i32) -> (usize, &str, &str) {
    let mut caret = caret.min(text.len());
    while !text.is_char_boundary(caret) {
        caret -= 1;
    }
    let (before, after) = text.split_at(caret);
    let next_advance = after.chars().next().map_or(0, |next| glyph(next).advance);
    // A wide character may need more than the usual share after the caret.
    let ahead = if next_advance <= room {
        width_of(after).min(room / 3).max(next_advance)
    } else {
        0
    };
    let before = fitting_end(before, room - ahead);
    (caret, before, fitting_start(after, room - width_of(before)))
}

/// The longest end of `value` that fits in `width`.
fn fitting_end(value: &str, width: i32) -> &str {
    let mut used = 0;
    for (offset, character) in value.char_indices().rev() {
        used += glyph(character).advance;
        if used > width {
            return &value[offset + character.len_utf8()..];
        }
    }
    value
}

struct Canvas {
    width: i32,
    height: i32,
    rgba8: Vec<u8>,
}

impl Canvas {
    fn new(width: u16, height: u16) -> Self {
        Self {
            width: i32::from(width),
            height: i32::from(height),
            rgba8: vec![0; usize::from(width) * usize::from(height) * 4],
        }
    }

    /// Everything is drawn through this, so nothing lands outside the image.
    fn fill(&mut self, x: i32, y: i32, width: i32, height: i32, role: ColorRole) {
        let color = rgba(role);
        for row in y.max(0)..(y + height).min(self.height) {
            for column in x.max(0)..(x + width).min(self.width) {
                let offset = (row * self.width + column) as usize * 4;
                self.rgba8[offset..offset + 4].copy_from_slice(&color);
            }
        }
    }

    fn frame(&mut self, x: i32, y: i32, width: i32, height: i32, role: ColorRole) {
        nagi_ui::outline::paint_rect_outline(x, y, width, height, |x, y, width, height| {
            self.fill(x, y, width, height, role);
        });
    }

    fn text(&mut self, mut x: i32, y: i32, value: &str, role: ColorRole) {
        for character in value.chars() {
            if x >= self.width {
                break;
            }
            let glyph = glyph(character);
            for (row, bits) in (0..).zip(glyph.rows) {
                for column in (0..glyph.width).filter(|&column| glyph.is_set(bits, column)) {
                    self.fill(x + column, y + row, 1, 1, role);
                }
            }
            x += glyph.advance;
        }
    }
}

fn rgba(role: ColorRole) -> [u8; 4] {
    let color = color(ThemeMode::Light, role);
    [color.red, color.green, color.blue, color.alpha]
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Glyph {
    rows: [u16; 9],
    width: i32,
    advance: i32,
}

impl Glyph {
    fn is_set(&self, bits: u16, column: i32) -> bool {
        bits & (1 << (self.width - 1 - column)) != 0
    }
}

/// The same tables and spacing as the other first-party app surfaces.
fn glyph(character: char) -> Glyph {
    let code = character as u32;
    let byte = u8::try_from(character).ok().filter(u8::is_ascii);
    if let Some(byte) = byte {
        let latin = &generated_font::APP_SMALL_ASCII_GLYPHS_7X9;
        if let Ok(index) = latin.binary_search_by_key(&byte, |(value, _)| *value) {
            return Glyph {
                rows: latin[index].1,
                width: 7,
                advance: 7,
            };
        }
        let fallback = &generated_font::ASCII_FALLBACK_GLYPHS;
        if let Ok(index) = fallback.binary_search_by_key(&byte, |(value, _)| *value) {
            let bitmap = fallback[index].1;
            return Glyph {
                rows: std::array::from_fn(|row| bitmap.get(row).copied().unwrap_or(0).into()),
                width: 6,
                advance: 7,
            };
        }
    }
    let japanese = generated_font::JAPANESE_GLYPHS;
    if let Ok(index) = japanese.binary_search_by_key(&code, |(value, _)| *value) {
        return Glyph {
            rows: japanese[index].1,
            width: 9,
            advance: 10,
        };
    }
    MISSING_GLYPH
}

/// A box for a character the shared font does not have.
const MISSING_GLYPH: Glyph = Glyph {
    rows: [0x1f, 0x11, 0x15, 0x11, 0x15, 0x11, 0x1f, 0, 0],
    width: 5,
    advance: 7,
};

#[cfg(test)]
mod caret_tests;
#[cfg(test)]
mod category_tests;
#[cfg(test)]
mod home_tests;
#[cfg(test)]
mod item_tests;
#[cfg(test)]
mod retry_tests;
#[cfg(test)]
mod tests;
