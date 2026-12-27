//! Geometry shared by software-rendered app surfaces.

/// Emit the one-logical-pixel edges of a rectangle. The caller still owns
/// clipping and color resolution. Degenerate positive sizes paint just once
/// per parallel pair of edges.
pub fn paint_rect_outline(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    mut fill: impl FnMut(i32, i32, i32, i32),
) {
    if width <= 0 || height <= 0 {
        return;
    }
    fill(x, y, width, 1);
    if height > 1 {
        fill(x, y.saturating_add(height - 1), width, 1);
    }
    fill(x, y, 1, height);
    if width > 1 {
        fill(x.saturating_add(width - 1), y, 1, height);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels(fill: impl FnOnce(&mut dyn FnMut(i32, i32, i32, i32))) -> [[bool; 6]; 6] {
        let mut pixels = [[false; 6]; 6];
        fill(&mut |x, y, width, height| {
            for row in y.max(0)..y.saturating_add(height).min(6) {
                for column in x.max(0)..x.saturating_add(width).min(6) {
                    pixels[row as usize][column as usize] = true;
                }
            }
        });
        pixels
    }

    #[test]
    fn outline_keeps_legacy_pixels_for_clipped_and_one_pixel_bounds() {
        for (x, y, width, height) in [
            (-2, -1, 6, 5),
            (1, 2, 4, 3),
            (2, 1, 1, 4),
            (2, 1, 4, 1),
            (2, 1, 1, 1),
        ] {
            let legacy = pixels(|fill| {
                fill(x, y, width, 1);
                fill(x, y + height - 1, width, 1);
                fill(x, y, 1, height);
                fill(x + width - 1, y, 1, height);
            });
            assert_eq!(
                pixels(|fill| paint_rect_outline(x, y, width, height, fill)),
                legacy
            );
        }
    }

    #[test]
    fn empty_bounds_have_no_edges() {
        for (width, height) in [(0, 5), (5, 0), (-1, 5), (5, -1)] {
            paint_rect_outline(1, 2, width, height, |_, _, _, _| panic!("empty bounds"));
        }
    }
}
