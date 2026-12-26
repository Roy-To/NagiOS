// Standalone host harness for the exact nagi-init native font module.
// Run with the host-native Rust toolchain:
// rustc --edition=2021 --test tools/fonts/native_bitmap_font_host_test.rs -o <temp> && <temp>
#![allow(dead_code)]

extern crate self as libnagi;

pub const SURFACE_WIDTH: u32 = 320;
pub const SURFACE_HEIGHT: u32 = 200;

#[path = "../../user/nagi-init/src/font.rs"]
mod font;

#[path = "../../user/nagi-init/src/font_japanese_generated.rs"]
mod shared_font_generated;

#[cfg(test)]
mod small_app_ascii_tests {
    use super::shared_font_generated::{APP_SMALL_ASCII_GLYPHS_7X9, ASCII_FALLBACK_GLYPHS};

    const SURFACE_WIDTH: usize = 320;
    const SURFACE_HEIGHT: usize = 200;
    const CLIP_X: usize = 8;
    const CLIP_Y: usize = 8;
    const CLIP_WIDTH: usize = 70;
    const CLIP_HEIGHT: usize = 18;
    const TITLES: [&str; 5] = ["Locations", "Resources", "Inspector", "Calendar", "Logout"];

    fn draw_small_app_title(value: &str) -> (Vec<bool>, usize, usize) {
        let mut pixels = vec![false; SURFACE_WIDTH * SURFACE_HEIGHT];
        let mut cursor_x = CLIP_X;
        let mut clipped_pixels = 0;
        for byte in value.bytes() {
            if cursor_x >= CLIP_X + CLIP_WIDTH {
                break;
            }
            let index = APP_SMALL_ASCII_GLYPHS_7X9
                .binary_search_by_key(&byte, |(character, _)| *character)
                .expect("printable ASCII title glyph is in the shared app table");
            let rows = APP_SMALL_ASCII_GLYPHS_7X9[index].1;
            for (row_index, row) in rows.into_iter().enumerate() {
                for column in 0..7 {
                    if row & (1 << (6 - column)) == 0 {
                        continue;
                    }
                    let x = cursor_x + column;
                    let y = CLIP_Y + row_index;
                    if x >= CLIP_X + CLIP_WIDTH || y >= CLIP_Y + CLIP_HEIGHT {
                        clipped_pixels += 1;
                    } else {
                        pixels[y * SURFACE_WIDTH + x] = true;
                    }
                }
            }
            cursor_x += 7;
        }
        (pixels, cursor_x, clipped_pixels)
    }

    fn app_rows(byte: u8) -> [u16; 9] {
        let index = APP_SMALL_ASCII_GLYPHS_7X9
            .binary_search_by_key(&byte, |(character, _)| *character)
            .expect("printable ASCII glyph is in the shared app table");
        APP_SMALL_ASCII_GLYPHS_7X9[index].1
    }

    fn draw_legacy_title(value: &str) -> Vec<bool> {
        let mut pixels = vec![false; SURFACE_WIDTH * SURFACE_HEIGHT];
        let mut cursor_x = CLIP_X;
        for byte in value.bytes() {
            let index = ASCII_FALLBACK_GLYPHS
                .binary_search_by_key(&byte, |(character, _)| *character)
                .expect("printable ASCII title glyph is in the existing system table");
            let rows = ASCII_FALLBACK_GLYPHS[index].1;
            for (row_index, row) in rows.into_iter().enumerate() {
                for column in 0..6 {
                    if row & (1 << (5 - column)) != 0 {
                        let x = cursor_x + column;
                        let y = CLIP_Y + row_index;
                        pixels[y * SURFACE_WIDTH + x] = true;
                    }
                }
            }
            cursor_x += 7;
        }
        pixels
    }

    #[test]
    fn app_ascii_table_covers_all_printable_ascii_in_7x9_cells() {
        assert_eq!(APP_SMALL_ASCII_GLYPHS_7X9.len(), 95);
        for byte in 0x20_u8..=0x7e {
            let index = APP_SMALL_ASCII_GLYPHS_7X9
                .binary_search_by_key(&byte, |(character, _)| *character)
                .unwrap_or_else(|_| panic!("missing app glyph U+{byte:04X}"));
            let rows = APP_SMALL_ASCII_GLYPHS_7X9[index].1;
            assert!(rows.iter().all(|row| row & !0x7f == 0));
            if byte == b' ' {
                assert!(rows.iter().all(|row| *row == 0));
            } else {
                assert!(rows.iter().any(|row| *row != 0), "empty glyph U+{byte:04X}");
            }
        }
    }

    #[test]
    fn asymmetric_ascii_glyphs_are_rasterized_top_to_bottom() {
        let l = app_rows(b'L');
        assert_eq!(l[0], 0);
        assert!(l[7].count_ones() > l[1].count_ones());

        let t = app_rows(b'T');
        assert_eq!(t[0], 0);
        assert!(t[1].count_ones() > t[7].count_ones());

        let underscore = app_rows(b'_');
        assert_eq!(underscore[0], 0);
        assert_ne!(underscore[8], 0);
    }

    #[test]
    fn files_pane_titles_are_larger_and_fit_the_320px_surface_clip() {
        for title in TITLES {
            let (pixels, cursor_x, clipped_pixels) = draw_small_app_title(title);
            let legacy_pixels = draw_legacy_title(title);
            let new_ink = pixels.iter().filter(|pixel| **pixel).count();
            let old_ink = legacy_pixels.iter().filter(|pixel| **pixel).count();

            assert_eq!(cursor_x - CLIP_X, title.len() * 7, "advance for {title}");
            assert!(
                cursor_x <= CLIP_X + CLIP_WIDTH,
                "title exceeds clip: {title}"
            );
            assert_eq!(clipped_pixels, 0, "pixels clipped for {title}");
            assert!(new_ink > old_ink, "new raster did not add ink for {title}");
            for y in 0..SURFACE_HEIGHT {
                for x in 0..SURFACE_WIDTH {
                    if pixels[y * SURFACE_WIDTH + x] {
                        assert!((CLIP_X..CLIP_X + CLIP_WIDTH).contains(&x));
                        assert!((CLIP_Y..CLIP_Y + CLIP_HEIGHT).contains(&y));
                    }
                }
            }
        }
    }

    #[test]
    fn files_pane_titles_have_a_pixel_gap_between_neighboring_glyphs() {
        for title in TITLES {
            for pair in title.as_bytes().windows(2) {
                let left = app_rows(pair[0]);
                let right = app_rows(pair[1]);
                let touches = (0..9).any(|row| left[row] & 0x0001 != 0 && right[row] & 0x0040 != 0);
                assert!(!touches, "neighboring glyphs touch in {title}");
            }
        }
    }

    /// Draw one glyph into the 320px surface and read back its 7x9 cell.
    fn drawn_cell(byte: u8) -> [[bool; 7]; 9] {
        let text = [byte];
        let value = core::str::from_utf8(&text).expect("printable ASCII is UTF-8");
        let (pixels, _, clipped_pixels) = draw_small_app_title(value);
        assert_eq!(clipped_pixels, 0);
        core::array::from_fn(|row| {
            core::array::from_fn(|column| pixels[(CLIP_Y + row) * SURFACE_WIDTH + CLIP_X + column])
        })
    }

    #[test]
    fn capital_m_n_and_r_are_drawn_with_whole_stems() {
        for byte in [b'M', b'N', b'R'] {
            let cell = drawn_cell(byte);
            let name = byte as char;
            assert!(cell[0].iter().all(|pixel| !pixel), "{name} top margin");
            assert!(cell[8].iter().all(|pixel| !pixel), "{name} baseline margin");
            for (row, pixels) in cell.iter().enumerate().take(8).skip(1) {
                assert!(pixels[0], "{name} left stem is missing in row {row}");
                assert!(!pixels[6], "{name} touches the next cell in row {row}");
            }
        }
        for byte in [b'M', b'N'] {
            let cell = drawn_cell(byte);
            let name = byte as char;
            for (row, pixels) in cell.iter().enumerate().take(8).skip(1) {
                assert!(pixels[4], "{name} right stem is missing in row {row}");
                let ink = pixels.iter().filter(|pixel| **pixel).count();
                assert!(ink < 5, "{name} is filled solid in row {row}");
            }
        }
        // The legs of M are open below its middle strokes; R closes its bowl
        // and then opens into a leg, unlike A, which starts with a point.
        let m = drawn_cell(b'M');
        assert!((1..4).all(|column| !m[7][column]));
        let r = drawn_cell(b'R');
        assert!(r[1][1] && r[1][2] && r[4][1] && r[4][2]);
        assert!(!r[2][2] && !r[7][2] && r[7][3]);
    }

    #[test]
    fn brackets_and_braces_are_drawn_as_different_shapes() {
        for (left, right) in [
            (b'(', b'{'),
            (b']', b'}'),
            (b')', b'}'),
            (b')', b']'),
            (b'[', b'{'),
            (b'[', b'('),
        ] {
            let (a, b) = (drawn_cell(left), drawn_cell(right));
            let different = (0..9)
                .flat_map(|row| (0..7).map(move |column| (row, column)))
                .filter(|&(row, column)| a[row][column] != b[row][column])
                .count();
            assert!(
                different >= 4,
                "{} and {} differ in only {different} pixels",
                left as char,
                right as char
            );
        }
    }

    #[test]
    fn square_brackets_are_a_mirrored_pair() {
        let (left, right) = (drawn_cell(b'['), drawn_cell(b']'));
        for row in 0..9 {
            for column in 0..3 {
                assert_eq!(left[row][column], right[row][2 - column], "row {row}");
            }
        }
        assert!(left[1][..3].iter().all(|pixel| *pixel), "upper arm");
        assert!(left[8][..3].iter().all(|pixel| *pixel), "lower arm");
        assert!((2..8).all(|row| left[row][0] && !left[row][1]), "open side");
    }

    #[test]
    fn no_two_printable_ascii_glyphs_are_drawn_the_same() {
        for left in 0x20_u8..=0x7e {
            for right in left + 1..=0x7e {
                assert_ne!(
                    drawn_cell(left),
                    drawn_cell(right),
                    "{} and {} are drawn the same",
                    left as char,
                    right as char
                );
            }
        }
    }
}
