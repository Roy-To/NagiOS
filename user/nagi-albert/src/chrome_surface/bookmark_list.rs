//! Drawing of the list of saved pages.

use super::*;
use crate::bookmark_list::{BookmarkList, BookmarkListLayout};
use crate::bookmarks::{Bookmark, BookmarkStore};
use crate::file_picker::PICKER_ROW_HEIGHT;
use nagi_localization::{text, Locale};

/// Draw the list as an opaque first-party modal, like the file picker.
pub fn render_bookmark_list(
    frame: &mut [u8],
    width: u32,
    height: u32,
    stride: usize,
    list: &BookmarkList,
    store: &BookmarkStore,
    locale: Locale,
) -> Result<(), ChromeRenderError> {
    let Some(layout) = BookmarkListLayout::new(width, height) else {
        return Err(ChromeRenderError::InvalidDimensions);
    };
    validate_frame(frame, width, height, stride)?;
    let page = Rect {
        x: 0,
        y: 0,
        width,
        height,
    };
    fill(frame, width, height, stride, page, PROMPT_SCRIM);
    let card = Rect {
        x: layout.card.card_x,
        y: layout.card.card_y,
        width: layout.card.card_width,
        height: layout.card.card_height,
    };
    fill(frame, width, height, stride, card, PROMPT_BG);

    let left = card.x + 8;
    let room = card.width - 16;
    let mut line = |x: u32, y: u32, value: &str, color: [u8; 3]| {
        let room = left + room - x;
        let value = shortened(value, room);
        draw_text(frame, width, height, stride, x, y, &value, color, room);
    };
    let title = text(locale, "albert.bookmarks.title");
    line(left, card.y + 7, title, PROMPT_TEXT);
    let selected = list.selected_index(store);
    let Some(position) = selected else {
        let empty = text(locale, "albert.bookmarks.empty");
        line(left, layout.card.rows_y + 2, empty, PROMPT_TEXT);
        let close = text(locale, "albert.bookmarks.key_close");
        line(left, layout.footer_y + 14, close, PROMPT_CANCEL);
        return Ok(());
    };
    let total = store.entries().len();
    let count = format!("{}/{total}", position + 1);
    let count_x = left + room - text_pixel_width(&count);
    if total > layout.visible_rows() && left + text_pixel_width(title) + 6 <= count_x {
        line(count_x, card.y + 7, &count, PROMPT_TEXT);
    }

    // The address tells pages with the same title apart.
    let address = list.selected(store).map_or("", |page| page.url.as_str());
    line(left, layout.footer_y + 4, address, PROMPT_CANCEL);
    if list.is_confirming() {
        let confirm = text(locale, "albert.bookmarks.confirm_remove");
        line(left, layout.footer_y + 14, confirm, PROMPT_DENY);
    } else {
        let mut x = left;
        for key in ["key_close", "key_open", "key_remove"] {
            let hint = text(locale, &format!("albert.bookmarks.{key}"));
            if x + text_pixel_width(hint) > left + room {
                break;
            }
            line(x, layout.footer_y + 14, hint, PROMPT_CANCEL);
            x += text_pixel_width(hint) + 12;
        }
    }

    let first = layout.first_row(selected);
    let rows = BookmarkList::listed(store).enumerate().skip(first);
    for (row, (index, bookmark)) in (0..).zip(rows.take(layout.visible_rows())) {
        let y = layout.card.rows_y + row * PICKER_ROW_HEIGHT;
        let mut color = PROMPT_TEXT;
        if selected == Some(index) {
            color = ADDRESS_BG;
            let highlight = Rect {
                x: card.x + 4,
                y,
                width: card.width - 8,
                height: PICKER_ROW_HEIGHT - 1,
            };
            fill(frame, width, height, stride, highlight, ACCENT);
        }
        let label = shortened(bookmark_label(bookmark), room);
        draw_text(
            frame,
            width,
            height,
            stride,
            left,
            y + 2,
            &label,
            color,
            room,
        );
    }
    Ok(())
}

/// The title of a page, or its address where it has none.
fn bookmark_label(bookmark: &Bookmark) -> &str {
    if bookmark.title.trim().is_empty() {
        crate::ui::address_label(&bookmark.url)
    } else {
        &bookmark.title
    }
}

/// `value`, ending in an ellipsis when it is wider than `room` pixels.
fn shortened(value: &str, room: u32) -> String {
    if text_pixel_width(value) <= room {
        return value.to_owned();
    }
    let mut left = room.saturating_sub(text_pixel_width("…"));
    let fits = |character: &char| {
        let cell = glyph_metrics(*character).2;
        let fits = cell <= left;
        left = left.saturating_sub(cell);
        fits
    };
    let mut start: String = value.chars().take_while(fits).collect();
    start.push('…');
    start
}

/// The bookmark button: filled for a saved page, an outline for another one.
const STAR_SAVED: [u16; 11] = [
    0x020, 0x020, 0x070, 0x070, 0x7ff, 0x3fe, 0x1fc, 0x1fc, 0x1dc, 0x306, 0x202,
];
const STAR_ABSENT: [u16; 11] = [
    0x020, 0x050, 0x050, 0x088, 0x78f, 0x202, 0x104, 0x124, 0x2da, 0x306, 0x202,
];

pub(super) fn draw_bookmark_buttons(
    frame: &mut [u8],
    width: u32,
    height: u32,
    stride: usize,
    view: &BrowserChromeView,
) {
    if let Some(x) = bookmark_button_x(view, width) {
        let (star, color) = match view.page_bookmark {
            PageBookmark::Unavailable => (STAR_ABSENT, DISABLED_ICON),
            PageBookmark::Absent => (STAR_ABSENT, ICON),
            PageBookmark::Saved(_) => (STAR_SAVED, ACCENT),
        };
        for (row, bits) in (0..).zip(star) {
            for column in (0..11).filter(|column| bits & (0x400 >> column) != 0) {
                let cell = Rect {
                    x: x + 3 + column,
                    y: 28 + row,
                    width: 1,
                    height: 1,
                };
                fill(frame, width, height, stride, cell, color);
            }
        }
    }
    if let Some(x) = bookmark_list_button_x(view, width) {
        for y in [29, 33, 37] {
            for (offset, length) in [(3, 2), (7, 8)] {
                let bar = Rect {
                    x: x + offset,
                    y,
                    width: length,
                    height: 2,
                };
                fill(frame, width, height, stride, bar, ICON);
            }
        }
    }
}
