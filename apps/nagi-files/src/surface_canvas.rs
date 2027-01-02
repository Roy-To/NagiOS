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
        nagi_ui::outline::paint_rect_outline(
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            |x, y, width, height| {
                self.fill_rect(FilesCanvasRect::new(x, y, width, height), role);
            },
        );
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
        let scale = text_scale(typography);
        let mut cursor_x = bounds.x;
        let rgba = rgba(role);
        let (shown, ellipsis) = fit_line(value, bounds.width / scale);
        for character in shown.chars().chain(ellipsis) {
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

const ELLIPSIS: char = '\u{2026}';

fn text_scale(typography: TypeRole) -> i32 {
    if nagi_ui::typography(typography).size_px >= 20 {
        2
    } else {
        1
    }
}

/// A clipped path is actionable only if the caption paints part of its
/// basename. The ellipsis appended by the painter is separate from that
/// prefix, so an ellipsis in the actual filename can still be selected.
pub(crate) fn caption_shows_filename(path: &str, width: i32) -> bool {
    let filename_start = path.rfind('/').map_or(0, |slash| slash + 1);
    let (shown, _) = fit_line(path, width / text_scale(TypeRole::Caption));
    shown.get(filename_start..).is_some_and(|filename| {
        filename
            .chars()
            .any(|character| glyph(character).rows.iter().any(|&row| row != 0))
    })
}

/// Returns the part of `value` that fits `max_width` unscaled pixels, and the
/// ellipsis to draw after it when the line had to be shortened. A box too
/// narrow for an ellipsis keeps only the complete glyphs that fit.
pub(crate) fn fit_line(value: &str, max_width: i32) -> (&str, Option<char>) {
    let ellipsis_width = i32::from(glyph(ELLIPSIS).width);
    let mut used = 0;
    let mut shortened = 0;
    for (index, character) in value.char_indices() {
        if used + ellipsis_width <= max_width {
            shortened = index;
        }
        let glyph = glyph(character);
        if used + i32::from(glyph.width) > max_width {
            return if ellipsis_width <= max_width {
                (&value[..shortened], Some(ELLIPSIS))
            } else {
                (&value[..index], None)
            };
        }
        used += i32::from(glyph.advance);
    }
    (value, None)
}

/// Pixels that `value` needs to be drawn whole by `fit_line`'s rule: the
/// advance of every glyph but the last, and the width of the last.
pub(crate) fn caption_text_width(value: &str) -> i32 {
    let mut used = 0;
    let mut needed = 0;
    for character in value.chars() {
        let glyph = glyph(character);
        needed = used + i32::from(glyph.width);
        used += i32::from(glyph.advance);
    }
    needed
}

/// Splits a message into at most `max_rows` caption rows that each fit
/// `max_width`, breaking at spaces where a row has one and between other
/// characters otherwise. A row never starts with closing punctuation while
/// the character before it can go down with it. If the message needs more
/// rows, the rest stays on the last row and the painter ends it with an
/// ellipsis, so text is only shortened where the surface has no more room.
pub(crate) fn wrap_caption(value: &str, max_width: i32, max_rows: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut rest = value.trim();
    while !rest.is_empty() && rows.len() + 1 < max_rows.max(1) {
        if caption_text_width(rest) <= max_width {
            break;
        }
        let mut end = 0;
        let mut last_space = None;
        for (index, character) in rest.char_indices() {
            let next = index + character.len_utf8();
            if caption_text_width(rest[..next].trim_end()) > max_width {
                break;
            }
            if character == ' ' {
                last_space = Some(index);
            }
            end = next;
        }
        if let Some(space) = last_space.filter(|&space| !rest[..space].trim_end().is_empty()) {
            end = space;
        } else if end == 0 {
            // Not even one glyph fits: keep one per row rather than none.
            end = rest.chars().next().map_or(0, char::len_utf8);
        } else if rest[end..].starts_with(['、', '。', '）', '」', ')', ',', '.']) {
            let previous = rest[..end].chars().next_back().map_or(0, char::len_utf8);
            if end > previous {
                end -= previous;
            }
        }
        rows.push(rest[..end].trim_end().to_owned());
        rest = rest[end..].trim_start();
    }
    if !rest.is_empty() || rows.is_empty() {
        rows.push(rest.to_owned());
    }
    rows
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
    use super::{fit_line, FilesSurfaceCanvas};
    use crate::{
        draw_three_pane, localization::Locale, EntryAvailability, EntryKind, FileEntry, FileName,
        FilesCanvas, FilesCanvasRect, FilesRgba8Canvas, FilesViewState, Location, ResourceId,
    };
    use nagi_ui::{ColorRole, TypeRole};

    const SHELL_WIDTH: u16 = nagi_abi::SURFACE_WIDTH as u16;
    const SHELL_HEIGHT: u16 = nagi_abi::SURFACE_HEIGHT as u16;

    mod focus_outline {
        include!("../../../tests/fixtures/focus_outline.rs");
    }

    #[test]
    fn narrow_text_bounds_draw_only_whole_glyphs() {
        for (width, value, expected) in [(6, "AB", ""), (8, "AB", "A"), (7, "A", "A")] {
            assert_eq!(fit_line(value, width), (expected, None));
            let render = |text| {
                let mut canvas = FilesSurfaceCanvas::for_assignment(16, 12).unwrap();
                canvas.text(
                    FilesCanvasRect::new(1, 1, width, 9),
                    text,
                    TypeRole::Caption,
                    ColorRole::TextPrimary,
                );
                canvas
            };
            assert_eq!(
                render(value).rgba8_pixels(),
                render(expected).rgba8_pixels()
            );
        }
    }

    #[test]
    fn files_painter_matches_the_shared_focus_outline_reference() {
        assert_eq!(u32::from(SHELL_WIDTH), focus_outline::SURFACE_WIDTH);
        assert_eq!(u32::from(SHELL_HEIGHT), focus_outline::SURFACE_HEIGHT);
        let (width, height) = (i32::from(SHELL_WIDTH), i32::from(SHELL_HEIGHT));
        let focus = nagi_ui::color(nagi_ui::ThemeMode::Light, ColorRole::Focus)
            .to_pixel()
            .to_le_bytes();
        for spec @ (x, y, w, h) in focus_outline::cases(width, height) {
            let mut app = FilesSurfaceCanvas::for_assignment(SHELL_WIDTH, SHELL_HEIGHT).unwrap();
            app.frame_rect(FilesCanvasRect::new(x, y, w, h), ColorRole::Focus);
            for (actual, expected) in app
                .rgba8_pixels()
                .chunks_exact(4)
                .zip(focus_outline::mask(width, height, spec))
            {
                assert_eq!(
                    actual,
                    if expected { focus } else { [0; 4] },
                    "Files outline {spec:?}"
                );
            }
        }
    }

    #[test]
    fn files_selection_moves_the_same_focus_outline_to_the_selected_row() {
        let mut state = FilesViewState::new(Location::root());
        state.entries = [(1, "First"), (2, "Second")]
            .into_iter()
            .map(|(id, name)| FileEntry {
                id: ResourceId(id),
                name: FileName::parse(name).unwrap(),
                location: Location::root(),
                kind: EntryKind::File,
                size_bytes: Some(1),
                created_at: None,
                modified_at: None,
                tags: Vec::new(),
                availability: EntryAvailability::Available,
            })
            .collect();
        let focus = nagi_ui::color(nagi_ui::ThemeMode::Light, ColorRole::Focus).to_pixel();
        let bounds = FilesCanvasRect::new(0, 0, i32::from(SHELL_WIDTH), i32::from(SHELL_HEIGHT));

        for (selection, row) in [(None, None), (Some(1), Some(44)), (Some(2), Some(62))] {
            if let Some(selection) = selection {
                state.select(ResourceId(selection), false).unwrap();
            }
            let mut app = FilesSurfaceCanvas::for_assignment(SHELL_WIDTH, SHELL_HEIGHT).unwrap();
            draw_three_pane(&mut app, bounds, &state.layout(), "", Locale::EnUs);
            let expected = focus_outline::mask(
                bounds.width,
                bounds.height,
                (90, row.unwrap_or(0), 126, row.map_or(0, |_| 18)),
            );
            assert!(
                app.rgba8_pixels()
                    .chunks_exact(4)
                    .zip(expected)
                    .all(|(actual, expected)| (actual == focus.to_le_bytes()) == expected),
                "unexpected focus pixels for row {selection:?}"
            );
        }
    }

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

    #[test]
    fn text_wider_than_its_box_ends_with_an_ellipsis_in_both_languages() {
        // Forty pixels hold four Japanese cells or five ASCII cells.
        for (value, shown) in [
            ("保存した書類", "保存し…"),
            ("quarterly-plan.md", "quar…"),
            ("保存した", "保存した"),
            ("notes", "notes"),
        ] {
            assert_eq!(rendered(value), rendered_unclipped(shown), "{value}");
        }
    }

    #[test]
    fn rendered_breadcrumb_keeps_the_tail_of_a_long_current_name() {
        for (locale, location, suffix) in [
            (
                Locale::EnUs,
                "archive/2031/planning/reports/quarterly-operations-review/final-report.txt",
                "final-report.txt",
            ),
            (
                Locale::JaJp,
                "資料/2031/計画/報告/四半期運営レビューと将来計画/最終報告書",
                "最終報告書",
            ),
        ] {
            let state = FilesViewState::new(Location::parse(location).unwrap());
            let fitted = crate::canvas::breadcrumb_text(&state.layout(), locale, 310);
            assert!(fitted.ends_with(suffix), "{fitted}");
            assert_eq!(fit_line(&fitted, 310), (fitted.as_str(), None));
            let mut actual = FilesSurfaceCanvas::for_assignment(320, 200).unwrap();
            draw_three_pane(
                &mut actual,
                FilesCanvasRect::new(0, 0, 320, 200),
                &state.layout(),
                "",
                locale,
            );

            let reference_width: i32 = suffix
                .chars()
                .map(|character| if character.is_ascii() { 7 } else { 10 })
                .sum();
            let mut reference = FilesSurfaceCanvas::for_assignment(320, 22).unwrap();
            reference.fill_rect(
                FilesCanvasRect::new(0, 0, reference_width, 22),
                ColorRole::Canvas,
            );
            reference.text(
                FilesCanvasRect::new(0, 2, reference_width, 20),
                suffix,
                TypeRole::Caption,
                ColorRole::TextSecondary,
            );

            let matches = (5..=315 - reference_width).any(|x| {
                (2..22).all(|y| {
                    (0..reference_width).all(|dx| {
                        let actual_offset = (y * 320 + x + dx) as usize * 4;
                        let reference_offset = (y * 320 + dx) as usize * 4;
                        actual.rgba8_pixels()[actual_offset..actual_offset + 4]
                            == reference.rgba8_pixels()[reference_offset..reference_offset + 4]
                    })
                })
            });
            assert!(matches, "the rendered breadcrumb must end in {suffix}");
        }
    }

    #[test]
    fn rendered_inspector_location_keeps_its_terminal_text_at_standard_and_narrow_widths() {
        for (locale, location, terminal, terminal_width) in [
            (
                Locale::EnUs,
                "archive/2031/planning/reports/final-report.txt",
                "t.txt",
                35_i32,
            ),
            (
                Locale::JaJp,
                "資料/2031/計画/報告/四半期運営レビューと将来計画/最終報告書",
                "報告書",
                30_i32,
            ),
        ] {
            for (width, value_x, value_width) in [(240, 173, 56), (320, 232, 81)] {
                let id = ResourceId(75);
                let mut state = FilesViewState::new(Location::root());
                state.entries.push(FileEntry {
                    id,
                    name: FileName::parse("final-report.txt").unwrap(),
                    location: Location::parse(location).unwrap(),
                    kind: EntryKind::File,
                    size_bytes: Some(42),
                    created_at: None,
                    modified_at: None,
                    tags: Vec::new(),
                    availability: EntryAvailability::Available,
                });
                state.select(id, false).unwrap();
                let mut actual = FilesSurfaceCanvas::for_assignment(width, 200).unwrap();
                draw_three_pane(
                    &mut actual,
                    FilesCanvasRect::new(0, 0, i32::from(width), 200),
                    &state.layout(),
                    "",
                    locale,
                );

                let mut reference =
                    FilesSurfaceCanvas::for_assignment(terminal_width as u16, 18).unwrap();
                reference.fill_rect(
                    FilesCanvasRect::new(0, 0, terminal_width, 18),
                    ColorRole::Surface,
                );
                reference.text(
                    FilesCanvasRect::new(0, 0, terminal_width, 18),
                    terminal,
                    TypeRole::Caption,
                    ColorRole::TextPrimary,
                );

                let matches = (value_x..=value_x + value_width - terminal_width).any(|x| {
                    (156..174).all(|y| {
                        (0..terminal_width).all(|dx| {
                            let actual_offset = (y * i32::from(width) + x + dx) as usize * 4;
                            let reference_offset = ((y - 156) * terminal_width + dx) as usize * 4;
                            actual.rgba8_pixels()[actual_offset..actual_offset + 4]
                                == reference.rgba8_pixels()[reference_offset..reference_offset + 4]
                        })
                    })
                });
                assert!(
                    matches,
                    "{locale:?} inspector location must render {terminal} at width {width}"
                );
            }
        }
    }

    #[test]
    fn filename_visibility_matches_the_rendered_caption_prefix() {
        use super::{caption_shows_filename, glyph, ELLIPSIS};

        let ellipsis = ELLIPSIS.to_string();
        let width = i32::from(glyph(ELLIPSIS).width);
        assert!(crate::FileName::parse(&ellipsis).is_ok());
        assert_ne!(paint(&ellipsis, width), paint("", width));
        assert!(caption_shows_filename(&ellipsis, width));

        for name in ["report.txt", "報告.txt"] {
            assert_eq!(paint(name, 1), paint("", 1));
            assert!(!caption_shows_filename(name, 1));
            assert_eq!(paint(name, width), paint(&ellipsis, width));
            assert!(!caption_shows_filename(name, width));
            assert!(caption_shows_filename(name, 100));
            assert_ne!(paint(name, 100), paint("", 100));
        }
    }

    fn rendered(value: &str) -> Vec<u8> {
        paint(value, 40)
    }

    fn rendered_unclipped(value: &str) -> Vec<u8> {
        paint(value, 100)
    }

    fn paint(value: &str, width: i32) -> Vec<u8> {
        let mut canvas = FilesSurfaceCanvas::for_assignment(100, 12).unwrap();
        canvas.text(
            FilesCanvasRect::new(0, 0, width, 12),
            value,
            TypeRole::Caption,
            ColorRole::TextPrimary,
        );
        canvas.rgba8_pixels().to_vec()
    }
}
