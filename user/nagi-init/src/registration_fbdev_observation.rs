//! Credential-free framebuffer observations for first-owner registration.

use super::{framebuffer_mode, FbFixed, FbVariable, Framebuffer, O_NOFOLLOW};
use libnagi::{SURFACE_HEIGHT, SURFACE_WIDTH};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};

const WIDTH: u32 = SURFACE_WIDTH;
const HEIGHT: u32 = SURFACE_HEIGHT;
const ROW_BYTES: usize = WIDTH as usize * 4;

fn digest_rgb(pixels: &[u32]) -> String {
    let mut digest = Sha256::new();
    for pixel in pixels {
        digest.update(&pixel.to_le_bytes()[..3]);
    }
    format!("{:x}", digest.finalize())
}

fn readback_rgb(
    read: impl Fn(&mut [u8], u64) -> io::Result<()>,
    mode: &FbVariable,
    fixed: &FbFixed,
    x: u32,
    y: u32,
) -> Option<String> {
    let right = x.checked_add(WIDTH)?;
    let bottom = y.checked_add(HEIGHT)?;
    let red = mode.red.offset;
    let blue = mode.blue.offset;
    if right > mode.xres_virtual
        || bottom > mode.yres_virtual
        || mode.bits_per_pixel != 32
        || mode.grayscale != 0
        || mode.nonstandard != 0
        || mode.rotate != 0
        || fixed.kind != 0
        || fixed.visual != 2
        || !matches!((red, blue), (0, 16) | (16, 0))
        || mode.green.offset != 8
        || [&mode.red, &mode.green, &mode.blue]
            .iter()
            .any(|channel| channel.length != 8 || channel.msb_right != 0)
        || u64::from(right) * 4 > u64::from(fixed.line_length)
        || u64::from(bottom - 1) * u64::from(fixed.line_length) + u64::from(right) * 4
            > u64::from(fixed.memory_length)
    {
        return None;
    }

    let mut row = [0u8; ROW_BYTES];
    let mut digest = Sha256::new();
    for row_y in y..bottom {
        let offset = u64::from(row_y) * u64::from(fixed.line_length) + u64::from(x) * 4;
        read(&mut row, offset).ok()?;
        for pixel in row.chunks_exact(4) {
            digest.update([pixel[red as usize / 8], pixel[1], pixel[blue as usize / 8]]);
        }
    }
    Some(format!("{:x}", digest.finalize()))
}

fn mode_text(var: &FbVariable, fixed: &FbFixed) -> String {
    let mut result = format!(
        "xres={} yres={} xres_virtual={} yres_virtual={} xoffset={} yoffset={} line_length={} bpp={} memory_length={} kind={} visual={} rotate={}",
        var.xres, var.yres, var.xres_virtual, var.yres_virtual, var.xoffset, var.yoffset,
        fixed.line_length, var.bits_per_pixel, fixed.memory_length, fixed.kind, fixed.visual, var.rotate,
    );
    for (name, channel) in [
        ("r", &var.red),
        ("g", &var.green),
        ("b", &var.blue),
        ("a", &var.alpha),
    ] {
        let _ = write!(
            result,
            " {name}={}:{}:{}",
            channel.offset, channel.length, channel.msb_right
        );
    }
    result
}

fn open_readback(writer: &File) -> io::Result<File> {
    let reader = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | libc::O_NONBLOCK)
        .open("/dev/fb0")?;
    let actual = reader.metadata()?;
    let expected = writer.metadata()?;
    if !actual.file_type().is_char_device()
        || actual.uid() != 0
        || (actual.dev(), actual.ino(), actual.rdev())
            != (expected.dev(), expected.ino(), expected.rdev())
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(reader)
}

fn open_virtual_console(path: &str) -> io::Result<File> {
    let console = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NOCTTY | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = console.metadata()?;
    if !metadata.file_type().is_char_device() || metadata.uid() != 0 {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(console)
}

fn current_virtual_console_state() -> (String, String) {
    const VT_GETSTATE: libc::c_ulong = 0x5603;
    const KDGETMODE: libc::c_ulong = 0x4b3b;

    #[repr(C)]
    #[derive(Default)]
    struct VirtualTerminalState {
        active: u16,
        _signal: u16,
        _state: u16,
    }

    let Ok(terminal_switch) = open_virtual_console("/dev/tty0") else {
        return ("unavailable".into(), "unavailable".into());
    };
    let mut state = VirtualTerminalState::default();
    if unsafe { libc::ioctl(terminal_switch.as_raw_fd(), VT_GETSTATE as _, &mut state) } < 0
        || !(1..=63).contains(&state.active)
    {
        return ("unavailable".into(), "unavailable".into());
    }

    let active = state.active.to_string();
    let path = format!("/dev/tty{}", state.active);
    let Ok(terminal) = open_virtual_console(&path) else {
        return (active, "unavailable".into());
    };
    let mut mode = -1i32;
    if unsafe { libc::ioctl(terminal.as_raw_fd(), KDGETMODE as _, &mut mode) } < 0 {
        return (active, "unavailable".into());
    }
    let mut after_state = VirtualTerminalState::default();
    if unsafe {
        libc::ioctl(
            terminal_switch.as_raw_fd(),
            VT_GETSTATE as _,
            &mut after_state,
        )
    } < 0
    {
        return (active, "unavailable".into());
    }
    if after_state.active != state.active {
        return (
            format!("{}->{}", state.active, after_state.active),
            "changed_during_sample".into(),
        );
    }
    let mode = match mode {
        0 => "text",
        1 => "graphics",
        _ => "unknown",
    };
    (active, mode.into())
}

pub(super) fn report_virtual_console_state(phase: &'static str) -> (String, String) {
    let (active_vt, mode) = current_virtual_console_state();
    super::super::log_pid1_stderr(format_args!(
        "NAGI_LINUX_DESKTOP_TTY phase={phase} active_vt={active_vt} mode={mode}"
    ));
    (active_vt, mode)
}

pub(super) fn before_present(framebuffer: &Framebuffer, pixels: &[u32], phase: &'static str) {
    let x = (framebuffer.width - WIDTH as usize) / 2;
    let y = (framebuffer.height - HEIGHT as usize) / 2;
    let mode = framebuffer_mode(&framebuffer.device)
        .map(|(var, fixed)| mode_text(&var, &fixed))
        .unwrap_or_else(|_| "mode=unavailable".into());
    super::super::log_pid1_stderr(format_args!(
        "NAGI_LINUX_OWNER_FBDEV_BEFORE phase={phase} region={x},{y},{WIDTH},{HEIGHT} format=rgb24-row-major render_sha256={} write_line_length={} {mode}",
        digest_rgb(pixels),
        framebuffer.stride,
    ));
}

pub(super) fn after_present(framebuffer: &Framebuffer, phase: &'static str) -> Option<String> {
    let x = (framebuffer.width as u32 - WIDTH) / 2;
    let y = (framebuffer.height as u32 - HEIGHT) / 2;
    let Ok((mode, fixed)) = framebuffer_mode(&framebuffer.device) else {
        super::super::log_pid1_stderr(format_args!(
            "NAGI_LINUX_OWNER_FBDEV_AFTER phase={phase} write_sha256=unavailable visible_sha256=unavailable mode=unavailable"
        ));
        return None;
    };
    let mut write = None;
    let mut visible = None;
    if let Ok(reader) = open_readback(&framebuffer.device) {
        let read = |row: &mut [u8], offset| reader.read_exact_at(row, offset);
        // Hash the region at the offsets used by the writer only when the
        // live row layout still agrees with its cached row pitch.
        if u64::from(fixed.line_length) == framebuffer.stride {
            write = readback_rgb(read, &mode, &fixed, x, y);
        }
        if let (Some(visible_x), Some(visible_y)) =
            (mode.xoffset.checked_add(x), mode.yoffset.checked_add(y))
        {
            if x + WIDTH <= mode.xres && y + HEIGHT <= mode.yres {
                visible = if mode.xoffset == 0 && mode.yoffset == 0 && write.is_some() {
                    write.clone()
                } else {
                    readback_rgb(read, &mode, &fixed, visible_x, visible_y)
                };
            }
        }
        if !matches!(framebuffer_mode(&framebuffer.device), Ok((after_mode, after_fixed)) if after_mode == mode && after_fixed == fixed)
        {
            // The returned pixels cannot be interpreted against a changing mode.
            super::super::log_pid1_stderr(format_args!(
                "NAGI_LINUX_OWNER_FBDEV_AFTER phase={phase} write_sha256=unavailable visible_sha256=unavailable mode=changed"
            ));
            return None;
        }
    }
    super::super::log_pid1_stderr(format_args!(
        "NAGI_LINUX_OWNER_FBDEV_AFTER phase={phase} region={x},{y},{WIDTH},{HEIGHT} format=rgb24-row-major write_sha256={} visible_sha256={} {}",
        write.as_deref().unwrap_or("unavailable"),
        visible.as_deref().unwrap_or("unavailable"),
        mode_text(&mode, &fixed),
    ));
    visible
}

#[cfg(test)]
mod tests {
    use super::super::Bitfield;
    use super::*;

    #[test]
    fn registration_fbdev_rgb_digest_matches_panned_bgr_pixels() {
        let channel = |offset| Bitfield {
            offset,
            length: 8,
            msb_right: 0,
        };
        let mode = FbVariable {
            xres_virtual: WIDTH + 2,
            yres_virtual: HEIGHT + 2,
            bits_per_pixel: 32,
            red: channel(16),
            green: channel(8),
            blue: channel(0),
            ..FbVariable::default()
        };
        let fixed = FbFixed {
            visual: 2,
            line_length: (WIDTH + 3) * 4,
            memory_length: (WIDTH + 3) * (HEIGHT + 2) * 4,
            ..FbFixed::default()
        };
        let pixels: Vec<u32> = (0..WIDTH * HEIGHT)
            .map(|i| u32::from_le_bytes([i as u8, 0x22, 0xf1, 0xff]))
            .collect();
        let read = |row: &mut [u8], offset| {
            let y = offset / u64::from(fixed.line_length);
            assert_eq!(offset % u64::from(fixed.line_length), 4);
            assert!((2..u64::from(HEIGHT + 2)).contains(&y));
            let index = (y as usize - 2) * WIDTH as usize;
            for (raw, pixel) in row
                .chunks_exact_mut(4)
                .zip(&pixels[index..index + WIDTH as usize])
            {
                let [r, g, b, _] = pixel.to_le_bytes();
                raw.copy_from_slice(&[b, g, r, 0]);
            }
            Ok(())
        };
        assert_eq!(
            readback_rgb(read, &mode, &fixed, 1, 2),
            Some(digest_rgb(&pixels))
        );
        assert_eq!(readback_rgb(read, &mode, &fixed, 1, 3), None);
        assert_eq!(
            readback_rgb(
                |_, _| Err(io::ErrorKind::Unsupported.into()),
                &mode,
                &fixed,
                1,
                2
            ),
            None
        );
    }
}
