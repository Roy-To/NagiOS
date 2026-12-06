//! Own the active display VT's graphics mode for the PID 1 owner display.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};

const O_NOFOLLOW: i32 = 0x20000;
const KD_TEXT: i32 = 0;
const KD_GRAPHICS: i32 = 1;
const KDGETMODE: libc::c_ulong = 0x4b3b;
const KDSETMODE: libc::c_ulong = 0x4b3a;
const VT_GETSTATE: libc::c_ulong = 0x5603;
const FRAMEBUFFER_CONSOLE_NAME: &str = "frame buffer device";

#[repr(C)]
#[derive(Default)]
struct VirtualTerminalState {
    active: u16,
    _signal: u16,
    _state: u16,
}

fn open_virtual_console(path: &str, writable: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    if writable {
        options.write(true);
    }
    let console = options
        .custom_flags(O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NOCTTY | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = console.metadata()?;
    if !metadata.file_type().is_char_device() || metadata.uid() != 0 {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(console)
}

fn active_virtual_terminal(terminal_switch: &File) -> io::Result<u16> {
    let mut state = VirtualTerminalState::default();
    if unsafe { libc::ioctl(terminal_switch.as_raw_fd(), VT_GETSTATE as _, &mut state) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if !(1..=63).contains(&state.active) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(state.active)
}

fn get_mode(terminal: &File) -> io::Result<i32> {
    let mut mode = -1i32;
    if unsafe { libc::ioctl(terminal.as_raw_fd(), KDGETMODE as _, &mut mode) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(mode)
}

fn set_mode(terminal: &File, mode: i32) -> io::Result<()> {
    if unsafe { libc::ioctl(terminal.as_raw_fd(), KDSETMODE as _, mode as libc::c_ulong) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn mode_label(mode: i32) -> &'static str {
    match mode {
        KD_TEXT => "text",
        KD_GRAPHICS => "graphics",
        _ => "unknown",
    }
}

fn framebuffer_console_bind_label() -> &'static str {
    let Ok(entries) = fs::read_dir("/sys/class/vtconsole") else {
        return "unavailable";
    };
    let mut found_fbcon = false;
    let mut unreadable = false;
    for entry in entries.flatten().take(64) {
        let filename = entry.file_name();
        let Some(filename) = filename.to_str() else {
            continue;
        };
        let Some(index) = filename.strip_prefix("vtcon") else {
            continue;
        };
        if index.is_empty() || !index.chars().all(|character| character.is_ascii_digit()) {
            continue;
        }
        let console_name = match fs::read_to_string(entry.path().join("name")) {
            Ok(name) => name,
            Err(_) => {
                unreadable = true;
                continue;
            }
        };
        if console_name.trim() != FRAMEBUFFER_CONSOLE_NAME {
            continue;
        }
        found_fbcon = true;
        match fs::read_to_string(entry.path().join("bind")) {
            Ok(value) if value.trim() == "1" => return "fbcon_bound",
            Ok(value) if value.trim() == "0" => {}
            _ => unreadable = true,
        }
    }
    if found_fbcon && !unreadable {
        "fbcon_unbound"
    } else if found_fbcon || unreadable {
        "unavailable"
    } else {
        "fbcon_not_present"
    }
}

fn virtual_console_state() -> (String, String, String) {
    let bind = framebuffer_console_bind_label().to_owned();
    let Ok(terminal_switch) = open_virtual_console("/dev/tty0", false) else {
        return ("unavailable".into(), "unavailable".into(), bind);
    };
    let Ok(active_before) = active_virtual_terminal(&terminal_switch) else {
        return ("unavailable".into(), "unavailable".into(), bind);
    };
    let path = format!("/dev/tty{active_before}");
    let Ok(terminal) = open_virtual_console(&path, false) else {
        return (active_before.to_string(), "unavailable".into(), bind);
    };
    let Ok(mode) = get_mode(&terminal) else {
        return (active_before.to_string(), "unavailable".into(), bind);
    };
    let Ok(active_after) = active_virtual_terminal(&terminal_switch) else {
        return (active_before.to_string(), "unavailable".into(), bind);
    };
    if active_after != active_before {
        return (
            format!("{active_before}->{active_after}"),
            "changed_during_sample".into(),
            bind,
        );
    }
    (active_before.to_string(), mode_label(mode).into(), bind)
}

pub(super) fn report_virtual_console_state(phase: &'static str) -> (String, String, String) {
    let (active_vt, mode, fbcon_bind) = virtual_console_state();
    super::super::log_pid1_stderr(format_args!(
        "NAGI_LINUX_DESKTOP_TTY phase={phase} active_vt={active_vt} mode={mode} fbcon_bind={fbcon_bind}"
    ));
    (active_vt, mode, fbcon_bind)
}

pub(super) struct DisplayVtModeLease {
    terminal_switch: File,
    terminal: File,
    active_vt: u16,
    previous_mode: i32,
    restored: bool,
}

impl DisplayVtModeLease {
    pub(super) fn enter_graphics() -> io::Result<Self> {
        if std::process::id() != 1 {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let terminal_switch = open_virtual_console("/dev/tty0", false)?;
        let active_vt = active_virtual_terminal(&terminal_switch)?;
        let terminal = open_virtual_console(&format!("/dev/tty{active_vt}"), true)?;
        let previous_mode = get_mode(&terminal)?;
        if !matches!(previous_mode, KD_TEXT | KD_GRAPHICS) {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }

        let acquire_result = (|| {
            if active_virtual_terminal(&terminal_switch)? != active_vt {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            if previous_mode != KD_GRAPHICS {
                set_mode(&terminal, KD_GRAPHICS)?;
            }
            if get_mode(&terminal)? != KD_GRAPHICS
                || active_virtual_terminal(&terminal_switch)? != active_vt
            {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            Ok(())
        })();
        if let Err(error) = acquire_result {
            let restore_mode =
                set_mode(&terminal, previous_mode).and_then(|()| get_mode(&terminal));
            let mode_after = restore_mode
                .as_ref()
                .map(|mode| mode_label(*mode))
                .unwrap_or("unavailable");
            let restored = restore_mode.is_ok_and(|mode| mode == previous_mode);
            super::super::log_pid1_stderr(format_args!(
                "NAGI_LINUX_DISPLAY_VT_MODE phase=acquire vt={active_vt} mode_before={} mode_after={mode_after} fbcon_bind={} result=failed restore_verified={}",
                mode_label(previous_mode),
                framebuffer_console_bind_label(),
                if restored { "yes" } else { "no" },
            ));
            return Err(error);
        }

        super::super::log_pid1_stderr(format_args!(
            "NAGI_LINUX_DISPLAY_VT_MODE phase=acquire vt={active_vt} mode_before={} mode_after=graphics fbcon_bind={} result=ok",
            mode_label(previous_mode),
            framebuffer_console_bind_label(),
        ));
        Ok(Self {
            terminal_switch,
            terminal,
            active_vt,
            previous_mode,
            restored: false,
        })
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        let current_mode = get_mode(&self.terminal);
        let mode_before = current_mode
            .as_ref()
            .map(|mode| mode_label(*mode))
            .unwrap_or("unavailable");
        let restored_mode = match current_mode {
            Ok(mode) if mode == self.previous_mode => Ok(mode),
            _ => {
                set_mode(&self.terminal, self.previous_mode).and_then(|()| get_mode(&self.terminal))
            }
        };
        let mode_after = restored_mode
            .as_ref()
            .map(|mode| mode_label(*mode))
            .unwrap_or("unavailable");
        if restored_mode
            .as_ref()
            .is_ok_and(|mode| *mode == self.previous_mode)
        {
            self.restored = true;
            let active_vt = active_virtual_terminal(&self.terminal_switch)
                .map(|active| active.to_string())
                .unwrap_or_else(|_| "unavailable".into());
            super::super::log_pid1_stderr(format_args!(
                "NAGI_LINUX_DISPLAY_VT_MODE phase=restore vt={} active_vt={active_vt} mode_before={mode_before} mode_after={} fbcon_bind={} result=ok",
                self.active_vt,
                mode_label(self.previous_mode),
                framebuffer_console_bind_label(),
            ));
            return Ok(());
        }
        super::super::log_pid1_stderr(format_args!(
            "NAGI_LINUX_DISPLAY_VT_MODE phase=restore vt={} mode_before={mode_before} mode_after={mode_after} fbcon_bind={} result=failed",
            self.active_vt,
            framebuffer_console_bind_label(),
        ));
        Err(restored_mode
            .err()
            .unwrap_or_else(|| io::Error::other("VT mode restore readback mismatch")))
    }
}

impl Drop for DisplayVtModeLease {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}
