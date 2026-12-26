// The native font uses the fixed shell frame dimensions. This Host harness
// supplies that subset of libnagi without pulling in its target syscalls.
#![cfg(any(not(target_arch = "x86_64"), target_os = "linux"))]

extern crate self as libnagi;

#[path = "../../fixtures/focus_outline.rs"]
mod focus_outline;
#[path = "../../../user/nagi-init/src/font.rs"]
#[allow(dead_code)]
mod font;
#[path = "../../../user/nagi-init/src/ui.rs"]
#[allow(dead_code)]
mod shell;

pub const SURFACE_WIDTH: u32 = focus_outline::SURFACE_WIDTH;
pub const SURFACE_HEIGHT: u32 = focus_outline::SURFACE_HEIGHT;

use nagi_ui::{color, ColorRole, ThemeMode};
use shell::{Painter, Rect};

#[test]
fn shell_painter_matches_the_shared_focus_outline_reference() {
    let (width, height) = (SURFACE_WIDTH as i32, SURFACE_HEIGHT as i32);
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let focus = color(mode, ColorRole::Focus).to_pixel();
        for spec @ (x, y, w, h) in focus_outline::cases(width, height) {
            let mut pixels = vec![0; (width * height) as usize];
            Painter::new(&mut pixels).frame(Rect::new(x, y, w, h), focus);
            for (actual, expected) in pixels
                .into_iter()
                .zip(focus_outline::mask(width, height, spec))
            {
                assert_eq!(
                    actual,
                    if expected { focus } else { 0 },
                    "shell outline {spec:?}"
                );
            }
        }
    }
}
