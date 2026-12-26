// Independent pixel reference shared by the shell and first-party app tests.

pub const SURFACE_WIDTH: u32 = 320;
pub const SURFACE_HEIGHT: u32 = 200;

pub fn cases(width: i32, height: i32) -> [(i32, i32, i32, i32); 6] {
    [
        (12, 18, 38, 12),
        (-2, -1, 10, 6),
        (width - 4, height - 3, 8, 6),
        (7, 7, 1, 8),
        (7, 7, 8, 1),
        (7, 7, 0, 8),
    ]
}

pub fn mask(
    width: i32,
    height: i32,
    (left, top, rect_width, rect_height): (i32, i32, i32, i32),
) -> impl Iterator<Item = bool> {
    (0..height).flat_map(move |y| {
        (0..width).map(move |x| {
            let right = left + rect_width - 1;
            let bottom = top + rect_height - 1;
            (left..=right).contains(&x)
                && (top..=bottom).contains(&y)
                && (x == left || x == right || y == top || y == bottom)
        })
    })
}
