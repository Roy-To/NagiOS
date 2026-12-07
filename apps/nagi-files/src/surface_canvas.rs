//! Small app-owned RGBA8 painter for the Files C2 surface adapter.

use nagi_ui::{color, ColorRole, ThemeMode, TypeRole};

use crate::{FilesCanvas, FilesCanvasRect, FilesRgba8Canvas};

const DEFAULT_WIDTH: u16 = 640;
const DEFAULT_HEIGHT: u16 = 480;

// The shared generated module contains glyph sets that this consumer does not use.
#[allow(dead_code)]
#[path = "../../../user/nagi-init/src/font_japanese_generated.rs"]
mod generated_font;

pub(crate) struct FilesSurfaceCanvas {
    width: u16,
    height: u16,
    pixels: Vec<u8>,
}

impl FilesSurfaceCanvas {
    pub(crate) fn for_assignment(max_width: u16, max_height: u16) -> Option<Self> {
        let width = max_width.min(DEFAULT_WIDTH);
        let height = max_height.min(DEFAULT_HEIGHT);
        if width == 0 || height == 0 {
            return None;
        }
        let byte_len = usize::from(width)
            .checked_mul(usize::from(height))?
            .checked_mul(4)?;
        Some(Self {
            width,
            height,
            pixels: vec![0; byte_len],
        })
    }

    fn paint_pixel(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if x < 0 || y < 0 || x >= i32::from(self.width) || y >= i32::from(self.height) {
            return;
        }
        let offset = (y as usize * usize::from(self.width) + x as usize) * 4;
        self.pixels[offset..offset + 4].copy_from_slice(&rgba);
    }

    fn paint_glyph(
        &mut self,
        x: i32,
        y: i32,
        clip: FilesCanvasRect,
        glyph: Glyph,
        scale: i32,
        rgba: [u8; 4],
    ) {
        for (row_index, row) in glyph
            .rows
            .iter()
            .enumerate()
            .take(usize::from(glyph.height))
        {
            for column in 0..glyph.width {
                let mask = 1_u16 << (glyph.width - 1 - column);
                if row & mask == 0 {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let pixel_x = x + i32::from(column) * scale + dx;
                        let pixel_y = y + row_index as i32 * scale + dy;
                        if pixel_x >= clip.x
                            && pixel_x < clip.x.saturating_add(clip.width)
                            && pixel_y >= clip.y
                            && pixel_y < clip.y.saturating_add(clip.height)
                        {
                            self.paint_pixel(pixel_x, pixel_y, rgba);
                        }
                    }
                }
            }
        }
    }
}

impl FilesCanvas for FilesSurfaceCanvas {
    fn fill_rect(&mut self, bounds: FilesCanvasRect, role: ColorRole) {
        if bounds.width <= 0 || bounds.height <= 0 {
            return;
        }
        let rgba = rgba(role);
        let left = bounds.x.max(0);
        let top = bounds.y.max(0);
        let right = bounds
            .x
            .saturating_add(bounds.width)
            .min(i32::from(self.width));
        let bottom = bounds
            .y
            .saturating_add(bounds.height)
            .min(i32::from(self.height));
        for y in top..bottom {
            for x in left..right {
                self.paint_pixel(x, y, rgba);
            }
        }
    }

    fn frame_rect(&mut self, bounds: FilesCanvasRect, role: ColorRole) {
        if bounds.width <= 0 || bounds.height <= 0 {
            return;
        }
        self.fill_rect(
            FilesCanvasRect::new(bounds.x, bounds.y, bounds.width, 1),
            role,
        );
        if bounds.height > 1 {
            self.fill_rect(
                FilesCanvasRect::new(
                    bounds.x,
                    bounds.y.saturating_add(bounds.height).saturating_sub(1),
                    bounds.width,
                    1,
                ),
                role,
            );
        }
        self.fill_rect(
            FilesCanvasRect::new(bounds.x, bounds.y, 1, bounds.height),
            role,
        );
        if bounds.width > 1 {
            self.fill_rect(
                FilesCanvasRect::new(
                    bounds.x.saturating_add(bounds.width).saturating_sub(1),
                    bounds.y,
                    1,
                    bounds.height,
                ),
                role,
            );
        }
    }

    fn text(
        &mut self,
        bounds: FilesCanvasRect,
        value: &str,
        typography: TypeRole,
        role: ColorRole,
    ) {
        if bounds.width <= 0 || bounds.height <= 0 {
            return;
        }
        let tokens = nagi_ui::typography(typography);
        let scale = if tokens.size_px >= 20 { 2 } else { 1 };
        let mut cursor_x = bounds.x;
        let rgba = rgba(role);
        for character in value.chars() {
            let glyph = glyph(character);
            if cursor_x >= bounds.x.saturating_add(bounds.width) {
                break;
            }
            self.paint_glyph(cursor_x, bounds.y, bounds, glyph, scale, rgba);
            cursor_x = cursor_x.saturating_add(i32::from(glyph.advance) * scale);
        }
    }
}

impl FilesRgba8Canvas for FilesSurfaceCanvas {
    fn raster_size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    fn rgba8_pixels(&self) -> &[u8] {
        &self.pixels
    }
}

#[derive(Clone, Copy)]
struct Glyph {
    rows: [u16; 9],
    width: u16,
    height: u16,
    advance: u16,
}

fn glyph(character: char) -> Glyph {
    if character.is_ascii() {
        let byte = character as u8;
        if let Ok(index) = generated_font::APP_SMALL_ASCII_GLYPHS_7X9
            .binary_search_by_key(&byte, |(value, _)| *value)
        {
            let bitmap = generated_font::APP_SMALL_ASCII_GLYPHS_7X9[index].1;
            return Glyph {
                // The shared table stores row 0 at the top; preserve that order.
                rows: bitmap,
                width: 7,
                height: 9,
                advance: 7,
            };
        }
    } else if let Ok(index) = generated_font::JAPANESE_GLYPHS
        .binary_search_by_key(&(character as u32), |(value, _)| *value)
    {
        return Glyph {
            rows: generated_font::JAPANESE_GLYPHS[index].1,
            width: 9,
            height: 9,
            advance: 10,
        };
    }

    Glyph {
        rows: [0x1f, 0x11, 0x15, 0x11, 0x15, 0x11, 0x1f, 0, 0],
        width: 5,
        height: 7,
        advance: 7,
    }
}

fn rgba(role: ColorRole) -> [u8; 4] {
    let color = color(ThemeMode::Light, role);
    [color.red, color.green, color.blue, color.alpha]
}

#[cfg(test)]
mod tests {
    use super::FilesSurfaceCanvas;
    use crate::{FilesCanvas, FilesCanvasRect, FilesRgba8Canvas};
    use nagi_ui::{ColorRole, TypeRole};

    #[test]
    fn japanese_text_renders_inside_its_clipped_rect() {
        let mut canvas = FilesSurfaceCanvas::for_assignment(40, 20).unwrap();
        let bounds = FilesCanvasRect::new(2, 3, 13, 10);
        canvas.text(bounds, "こ", TypeRole::Caption, ColorRole::TextPrimary);

        let outside_has_ink = (0..20).any(|y| {
            (0..40).any(|x| {
                let inside = (2..15).contains(&x) && (3..13).contains(&y);
                let offset = (y * 40 + x) * 4;
                !inside && canvas.rgba8_pixels()[offset..offset + 4] != [0, 0, 0, 0]
            })
        });
        let inside_has_ink = (3..13).any(|y| {
            (2..15).any(|x| {
                let offset = (y * 40 + x) * 4;
                canvas.rgba8_pixels()[offset..offset + 4] != [0, 0, 0, 0]
            })
        });
        assert!(inside_has_ink);
        assert!(!outside_has_ink);
    }
}
