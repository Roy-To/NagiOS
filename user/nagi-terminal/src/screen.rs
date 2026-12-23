//! Lays out and draws Terminal for the NIPC v1 surface (design §4.1, §4.2).
//! Text is drawn in fixed cells; non-ASCII text takes two cells. Every row
//! starts with a marker for its kind, so shown output can never look like an
//! error, a notice or typed input, and kinds do not rely on color alone.

use crate::scrollback::LineKind;
use crate::{Terminal, PROMPT};

#[path = "../../nagi-init/src/font_japanese_generated.rs"]
mod generated_font;

pub const CELL_WIDTH: usize = 7;
pub const CELL_HEIGHT: usize = 12;
const MARGIN: usize = 4;
const MAX_WIDTH: u16 = 1024;
const MAX_HEIGHT: u16 = 768;

pub const BACKGROUND: [u8; 4] = [0x16, 0x18, 0x1d, 0xff];
pub const FOREGROUND: [u8; 4] = [0xe6, 0xe6, 0xe6, 0xff];
pub const MUTED: [u8; 4] = [0x9a, 0xa4, 0xb2, 0xff];
pub const ERROR: [u8; 4] = [0xff, 0x8a, 0x80, 0xff];
pub const NOTICE: [u8; 4] = [0xf2, 0xc7, 0x6e, 0xff];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Input,
    Output,
    Error,
    Notice,
    Prompt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenRow {
    pub kind: RowKind,
    pub text: String,
    /// The cursor's cell on the prompt row.
    pub cursor: Option<usize>,
}

pub struct Screen {
    width: u16,
    height: u16,
}

impl Screen {
    /// A screen of the given pixel size, clamped to the surface contract's
    /// 1024×768 and to at least one column and two rows.
    pub fn new(width: u16, height: u16) -> Self {
        let min_width = (2 * MARGIN + CELL_WIDTH) as u16;
        let min_height = (2 * MARGIN + 2 * CELL_HEIGHT) as u16;
        Self {
            width: width.clamp(min_width, MAX_WIDTH),
            height: height.clamp(min_height, MAX_HEIGHT),
        }
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    pub fn columns(&self) -> usize {
        (usize::from(self.width) - 2 * MARGIN) / CELL_WIDTH
    }

    pub fn rows(&self) -> usize {
        (usize::from(self.height) - 2 * MARGIN) / CELL_HEIGHT
    }

    /// Tells `terminal` how many scrollback rows fit above the prompt.
    pub fn fit(&self, terminal: &mut Terminal) {
        terminal.set_view_rows(self.rows() - 1);
    }

    /// Cells taken by `text`: one per ASCII character, two otherwise.
    pub fn width_of(&self, text: &str) -> usize {
        text.chars().map(cells).sum()
    }

    pub fn layout(&self, terminal: &Terminal) -> Vec<ScreenRow> {
        let columns = self.columns();
        let room = self.rows() - 1;
        let mut rows = Vec::new();
        for line in terminal.scrollback().visible(room) {
            let (kind, marker) = match line.kind {
                LineKind::Input => (RowKind::Input, ""),
                LineKind::Output => (RowKind::Output, "  "),
                LineKind::Error => (RowKind::Error, "! "),
                LineKind::Notice => (RowKind::Notice, "* "),
            };
            let continuation = if marker.is_empty() { "  " } else { marker };
            let mut row = marker.to_owned();
            let mut used = marker.len();
            for ch in line.text.chars() {
                if used + cells(ch) > columns && used > continuation.len() {
                    rows.push(ScreenRow {
                        kind,
                        text: std::mem::take(&mut row),
                        cursor: None,
                    });
                    row.push_str(continuation);
                    used = continuation.len();
                }
                row.push(ch);
                used += cells(ch);
            }
            rows.push(ScreenRow {
                kind,
                text: row,
                cursor: None,
            });
        }
        let skip = rows.len().saturating_sub(room);
        let mut rows: Vec<ScreenRow> = rows.into_iter().skip(skip).collect();
        // The prompt and input are ASCII, so one character is one cell.
        let input = terminal.input();
        let full = format!("{PROMPT}{}", input.text());
        let cursor = PROMPT.len() + input.cursor();
        let start = (cursor + 1).saturating_sub(columns);
        let end = (start + columns).min(full.len());
        rows.push(ScreenRow {
            kind: RowKind::Prompt,
            text: full[start..end].to_owned(),
            cursor: Some(cursor - start),
        });
        rows
    }

    /// RGBA8 pixels, row by row, for a surface frame of this size.
    pub fn render(&self, terminal: &Terminal) -> Vec<u8> {
        let (width, height) = (usize::from(self.width), usize::from(self.height));
        let mut pixels = BACKGROUND.repeat(width * height);
        for (index, row) in self.layout(terminal).iter().enumerate() {
            let color = match row.kind {
                RowKind::Input => MUTED,
                RowKind::Output | RowKind::Prompt => FOREGROUND,
                RowKind::Error => ERROR,
                RowKind::Notice => NOTICE,
            };
            let y = MARGIN + index * CELL_HEIGHT;
            let mut cell = 0;
            for ch in row.text.chars() {
                draw_glyph(&mut pixels, width, MARGIN + cell * CELL_WIDTH, y, ch, color);
                cell += cells(ch);
            }
            if let Some(cursor) = row.cursor {
                // A block under the cursor cell, drawn as an underline bar.
                for dy in CELL_HEIGHT - 2..CELL_HEIGHT {
                    for dx in 0..CELL_WIDTH {
                        put(
                            &mut pixels,
                            width,
                            MARGIN + cursor * CELL_WIDTH + dx,
                            y + dy,
                            FOREGROUND,
                        );
                    }
                }
            }
        }
        pixels
    }
}

fn cells(ch: char) -> usize {
    if ch.is_ascii() {
        1
    } else {
        2
    }
}

fn put(pixels: &mut [u8], width: usize, x: usize, y: usize, color: [u8; 4]) {
    let start = (y * width + x) * 4;
    if x < width {
        if let Some(pixel) = pixels.get_mut(start..start + 4) {
            pixel.copy_from_slice(&color);
        }
    }
}

fn draw_glyph(pixels: &mut [u8], width: usize, x: usize, y: usize, ch: char, color: [u8; 4]) {
    let (rows, glyph_width): ([u16; 9], u16) = glyph(ch);
    for (dy, bits) in rows.iter().enumerate() {
        for dx in 0..glyph_width {
            if bits & (1 << (glyph_width - 1 - dx)) != 0 {
                put(pixels, width, x + usize::from(dx), y + dy, color);
            }
        }
    }
}

/// The shared bitmap font of the 0.1 Linux apps (read only, not changed here).
fn glyph(ch: char) -> ([u16; 9], u16) {
    use generated_font::{APP_SMALL_ASCII_GLYPHS_7X9, ASCII_FALLBACK_GLYPHS, JAPANESE_GLYPHS};
    if let Ok(byte) = u8::try_from(ch) {
        if let Ok(i) = APP_SMALL_ASCII_GLYPHS_7X9.binary_search_by_key(&byte, |(b, _)| *b) {
            return (APP_SMALL_ASCII_GLYPHS_7X9[i].1, 7);
        }
        if let Ok(i) = ASCII_FALLBACK_GLYPHS.binary_search_by_key(&byte, |(b, _)| *b) {
            let bitmap = ASCII_FALLBACK_GLYPHS[i].1;
            return (
                std::array::from_fn(|r| bitmap.get(r).copied().unwrap_or(0).into()),
                6,
            );
        }
    } else if let Ok(i) = JAPANESE_GLYPHS.binary_search_by_key(&u32::from(ch), |(c, _)| *c) {
        return (JAPANESE_GLYPHS[i].1, 9);
    }
    // A hollow box for characters the font does not have.
    ([0x1f, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1f, 0, 0], 5)
}
