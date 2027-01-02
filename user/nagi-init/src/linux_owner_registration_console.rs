//! PID 1's development first-run display and exclusive keyboard input.

use super::select_development_keyboard;
#[cfg(any(test, nagi_release_build))]
use super::task24_display_clear::{
    clear_frame_with_fallback, ClearFrameOutcome, ClearFrameOutput, CLEAR_FRAME_RETRIES,
};
use crate::login_screen::{LinuxOwnerRegistration, LinuxRegistrationOutcome};
use libnagi::credential::AccountRecord;
use libnagi::{InputEvent, SURFACE_HEIGHT, SURFACE_WIDTH};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::mem::size_of;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
#[path = "task24_fbdev_blank_state.rs"]
mod fbdev_blank_state;
use fbdev_blank_state::{transition_display_blank_state, unblank_after_frame};
#[cfg(any(test, nagi_release_build))]
#[path = "registration_drm_observation.rs"]
mod registration_drm_observation;
#[cfg(any(test, nagi_release_build))]
#[path = "registration_fbdev_observation.rs"]
mod registration_fbdev_observation;
#[cfg(any(test, nagi_release_build))]
#[path = "registration_vt_mode.rs"]
mod registration_vt_mode;
#[cfg(linux_task24_initial_login_runtime)]
use std::{os::unix::net::UnixStream, time::Instant};

#[cfg(linux_task24_initial_login_runtime)]
#[path = "../../../tools/linux-boot/task24-login/input.rs"]
pub(super) mod task24_input;

const O_NOFOLLOW: i32 = 0x20000;
const FBIOGET_VSCREENINFO: u64 = 0x4600;
const FBIOGET_FSCREENINFO: u64 = 0x4602;
const FBIOPAN_DISPLAY: u64 = 0x4606;
const FBIOBLANK: u64 = 0x4611;
const EVIOCGRAB: u64 = 0x40044590;
const EVIOCSCLOCKID: u64 = 0x400445a0;

#[cfg(all(
    any(nagi_release_build, test),
    linux_task24_owner_co_location,
    linux_task24_initial_login_runtime
))]
fn evdev_monotonic_us(record: &[u8; 24]) -> Option<u64> {
    // The x86-64 Linux input_event ABI begins with two native-endian i64s.
    let seconds = i64::from_le_bytes(record[..8].try_into().ok()?);
    let micros = i64::from_le_bytes(record[8..16].try_into().ok()?);
    if !(0..1_000_000).contains(&micros) {
        return None;
    }
    u64::try_from(seconds)
        .ok()?
        .checked_mul(1_000_000)?
        .checked_add(u64::try_from(micros).ok()?)
}

#[cfg(all(
    any(nagi_release_build, test),
    linux_task24_owner_co_location,
    linux_task24_initial_login_runtime
))]
fn monotonic_now_us() -> io::Result<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: time is writable for the duration of clock_gettime.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let seconds = u64::try_from(time.tv_sec)
        .map_err(|_| io::Error::other("monotonic clock returned a negative second"))?;
    let nanos = u64::try_from(time.tv_nsec)
        .ok()
        .filter(|nanos| *nanos < 1_000_000_000)
        .ok_or_else(|| io::Error::other("monotonic clock returned invalid nanoseconds"))?;
    seconds
        .checked_mul(1_000_000)
        .and_then(|base| base.checked_add(nanos / 1_000))
        .ok_or_else(|| io::Error::other("monotonic timestamp overflow"))
}

#[cfg(linux_task24_owner_co_location)]
#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    returned: i16,
}

unsafe extern "C" {
    fn ioctl(fd: i32, request: u64, ...) -> i32;
    #[cfg(linux_task24_owner_co_location)]
    fn poll(fds: *mut PollFd, len: usize, timeout: i32) -> i32;
}

#[repr(C)]
#[derive(Default, PartialEq, Eq)]
struct Bitfield {
    offset: u32,
    length: u32,
    msb_right: u32,
}

#[repr(C)]
#[derive(Default, PartialEq, Eq)]
struct FbVariable {
    xres: u32,
    yres: u32,
    xres_virtual: u32,
    yres_virtual: u32,
    xoffset: u32,
    yoffset: u32,
    bits_per_pixel: u32,
    grayscale: u32,
    red: Bitfield,
    green: Bitfield,
    blue: Bitfield,
    alpha: Bitfield,
    nonstandard: u32,
    timing: [u32; 13],
    rotate: u32,
    remainder: [u32; 5],
}

#[repr(C)]
#[derive(Default, PartialEq, Eq)]
struct FbFixed {
    id: [u8; 16],
    memory_start: u64,
    memory_length: u32,
    kind: u32,
    type_aux: u32,
    visual: u32,
    xpanstep: u16,
    ypanstep: u16,
    ywrapstep: u16,
    line_length: u32,
    mmio_start: u64,
    mmio_length: u32,
    accelerator: u32,
    capabilities: u16,
    reserved: [u16; 2],
}

fn framebuffer_mode(device: &File) -> io::Result<(FbVariable, FbFixed)> {
    let mut variable = FbVariable::default();
    let mut fixed = FbFixed::default();
    // x86-64 fbdev ABI. Both pointers reference writable buffers of the
    // complete kernel struct size.
    const {
        assert!(size_of::<FbVariable>() == 160 && size_of::<FbFixed>() == 80);
    }
    unsafe {
        if ioctl(device.as_raw_fd(), FBIOGET_VSCREENINFO, &mut variable) < 0
            || ioctl(device.as_raw_fd(), FBIOGET_FSCREENINFO, &mut fixed) < 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok((variable, fixed))
}

struct Framebuffer {
    device: File,
    stride: u64,
    width: usize,
    height: usize,
    swap_red_blue: bool,
    bochs_drm_fbdev: bool,
    // `None` means fbdev's initial hardware blank state has not been queried
    // or changed by this owner yet.
    display_blanked: Option<bool>,
    clear_next_row: usize,
}

impl Framebuffer {
    fn open() -> io::Result<Self> {
        let device = OpenOptions::new()
            .write(true)
            .custom_flags(
                O_NOFOLLOW
                    | if cfg!(nagi_release_build) {
                        libc::O_NONBLOCK
                    } else {
                        0
                    },
            )
            .open("/dev/fb0")?;
        let metadata = device.metadata()?;
        if !metadata.file_type().is_char_device() || metadata.uid() != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "untrusted framebuffer",
            ));
        }
        let (variable, fixed) = framebuffer_mode(&device)?;
        let bochs_drm_fbdev = fixed.id.starts_with(b"bochs-drmdrmfb\0");
        let channel = |offset| Bitfield {
            offset,
            length: 8,
            msb_right: 0,
        };
        let stride = u64::from(fixed.line_length);
        let swap_red_blue = variable.red == channel(16) && variable.blue == channel(0);
        let rgba = variable.red == channel(0) && variable.blue == channel(16);
        if variable.xres < SURFACE_WIDTH
            || variable.yres < SURFACE_HEIGHT
            || variable.xres > 4096
            || variable.yres > 2160
            || variable.xres_virtual < variable.xres
            || variable.yres_virtual < variable.yres
            || variable.xoffset != 0
            || variable.yoffset != 0
            || variable.bits_per_pixel != 32
            || variable.grayscale != 0
            || variable.nonstandard != 0
            || variable.rotate != 0
            || variable.green != channel(8)
            || (!rgba && !swap_red_blue)
            || (variable.alpha.length != 0 && variable.alpha != channel(24))
            || fixed.kind != 0
            || fixed.visual != 2
            || stride < u64::from(variable.xres) * 4
            || stride * u64::from(variable.yres) > u64::from(fixed.memory_length)
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unsupported fbdev layout",
            ));
        }
        Ok(Self {
            device,
            stride,
            width: variable.xres as usize,
            height: variable.yres as usize,
            swap_red_blue,
            bochs_drm_fbdev,
            display_blanked: None,
            clear_next_row: 0,
        })
    }

    fn present(&mut self, pixels: &[u32]) -> io::Result<()> {
        self.write_frame(pixels)?;
        self.unblank_display()
    }

    fn write_frame(&mut self, pixels: &[u32]) -> io::Result<()> {
        // Ordinary frames always start at the top. A partial neutral-frame
        // clear must not leave a cursor that a later session frame could use.
        self.clear_next_row = 0;
        if let Err(error) = Self::write_rows(
            pixels,
            self.width,
            self.height,
            self.stride,
            self.swap_red_blue,
            |offset, row| {
                self.device.seek(SeekFrom::Start(offset))?;
                self.device.write_all(row)
            },
        ) {
            let _ = self.set_display_blanked(true);
            return Err(error);
        }
        if let Err(error) = self.device.flush() {
            let _ = self.set_display_blanked(true);
            return Err(error);
        }
        if let Err(error) = self.sync_bochs_scanout() {
            let _ = self.set_display_blanked(true);
            return Err(error);
        }
        Ok(())
    }

    fn sync_bochs_scanout(&mut self) -> io::Result<()> {
        if !self.bochs_drm_fbdev {
            return Ok(());
        }

        let mut variable = FbVariable::default();
        // Bochs DRM fbdev writes update a shmem shadow buffer and schedule
        // damage work. Its same-offset pan commits the current plane with no
        // inherited damage clips, so Bochs copies the full frame to VRAM
        // before the synchronous atomic commit returns. FBIOPAN_DISPLAY is
        // not a generic fbdev flush; keep this limited to the Bochs owner
        // console and C1 session-frame paths. A session-frame caller must
        // first revalidate its exact C1 lease and C2 owner, then call this
        // during that same live effect immediately before unblanking because
        // the pan itself can reactivate scanout.
        unsafe {
            if ioctl(self.device.as_raw_fd(), FBIOGET_VSCREENINFO, &mut variable) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        if variable.xres as usize != self.width
            || variable.yres as usize != self.height
            || variable.xoffset != 0
            || variable.yoffset != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unsupported Bochs fbdev pan state",
            ));
        }
        // A successful pan may reactivate scanout. The fbdev blank cache is
        // only a record of requested ioctl transitions, so force the next
        // blank/unblank request to reach the device.
        self.display_blanked = None;
        unsafe {
            if ioctl(self.device.as_raw_fd(), FBIOPAN_DISPLAY, &mut variable) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    fn set_display_blanked(&mut self, blanked: bool) -> io::Result<()> {
        let fd = self.device.as_raw_fd();
        transition_display_blank_state(&mut self.display_blanked, blanked, |level| {
            // SAFETY: Linux fbdev's FBIOBLANK takes an integer blanking level.
            if unsafe { ioctl(fd, FBIOBLANK, level) } < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })
    }

    #[cfg(any(test, nagi_release_build))]
    fn blank_display(&mut self) -> io::Result<()> {
        self.set_display_blanked(true)
    }

    fn unblank_display(&mut self) -> io::Result<()> {
        let fd = self.device.as_raw_fd();
        unblank_after_frame(&mut self.display_blanked, |level| {
            // SAFETY: Linux fbdev's FBIOBLANK takes an integer blanking level.
            if unsafe { ioctl(fd, FBIOBLANK, level) } < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })
    }

    #[cfg(nagi_release_build)]
    fn prepare_bochs_session_frame(&mut self, pixels: &[u32]) -> io::Result<()> {
        self.clear_next_row = 0;
        self.write_bounded_frame(pixels)?;
        // Request that the staged frame stay hidden until the final live
        // session effect has revalidated its C1 lease and C2 owner. The pan
        // itself may reactivate scanout.
        self.set_display_blanked(true)
    }

    #[cfg(nagi_release_build)]
    fn sync_bochs_session_frame(&mut self) -> io::Result<()> {
        if !self.bochs_drm_fbdev {
            return Ok(());
        }
        if let Err(error) = self.sync_bochs_scanout() {
            let _ = self.set_display_blanked(true);
            return Err(error);
        }
        Ok(())
    }

    #[cfg(nagi_release_build)]
    fn commit_nonbochs_session_frame(&mut self, pixels: &[u32]) -> io::Result<()> {
        debug_assert!(!self.bochs_drm_fbdev);
        self.clear_next_row = 0;
        self.write_bounded_frame(pixels)?;
        // Non-Bochs fbdev retains its existing write-then-unblank path inside
        // the single C1 live-session effect.
        self.unblank_display()
    }

    #[cfg(any(test, nagi_release_build))]
    fn write_bounded_frame(&mut self, pixels: &[u32]) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        use std::time::{Duration, Instant};

        let deadline = Instant::now() + Duration::from_millis(100);
        if let Err(error) = Self::write_rows(
            pixels,
            self.width,
            self.height,
            self.stride,
            self.swap_red_blue,
            |offset, row| {
                if Instant::now() >= deadline {
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                // One attempt per row. Do not wait for output readiness,
                // retry a short write or flush under the C1 lease.
                if self.device.write_at(row, offset)? != row.len() {
                    return Err(io::Error::from(io::ErrorKind::WriteZero));
                }
                Ok(())
            },
        ) {
            let _ = self.set_display_blanked(true);
            return Err(error);
        }
        Ok(())
    }

    #[cfg(any(test, nagi_release_build))]
    fn write_bounded_clear_frame(
        &mut self,
        pixels: &[u32],
        next_row: &mut usize,
    ) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        use std::time::{Duration, Instant};

        let deadline = Instant::now() + Duration::from_millis(100);
        match Self::write_rows_from(
            pixels,
            self.width,
            self.height,
            self.stride,
            self.swap_red_blue,
            *next_row,
            |offset, row| {
                if Instant::now() >= deadline {
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                // One attempt per row. A failed or short row remains the next
                // row so a later clear slice overwrites it from its start.
                if self.device.write_at(row, offset)? != row.len() {
                    return Err(io::Error::from(io::ErrorKind::WriteZero));
                }
                Ok(())
            },
        ) {
            Ok(row) => {
                *next_row = row;
                Ok(())
            }
            Err((row, error)) => {
                *next_row = row;
                let _ = self.set_display_blanked(true);
                Err(error)
            }
        }
    }

    #[cfg(any(test, nagi_release_build))]
    fn clear_frame_with_fallback(&mut self, pixels: &[u32]) -> io::Result<ClearFrameOutcome> {
        let mut next_row = self.clear_next_row;
        let result = if self.bochs_drm_fbdev {
            self.clear_bochs_frame_until_scanout(pixels, &mut next_row)
        } else {
            clear_frame_with_fallback(self, pixels, &mut next_row)
        };
        self.clear_next_row = next_row;
        result
    }

    #[cfg(any(test, nagi_release_build))]
    fn clear_bochs_frame_until_scanout(
        &mut self,
        pixels: &[u32],
        next_row: &mut usize,
    ) -> io::Result<ClearFrameOutcome> {
        // Do not trust a cached blank request after a pan or a failed device
        // transition. Bochs cleanup succeeds only after every neutral row is
        // written and the synchronous pan has committed that full frame.
        self.display_blanked = None;
        let mut last_error = self.set_display_blanked(true).err();
        for _ in 0..CLEAR_FRAME_RETRIES {
            match self.write_bounded_clear_frame(pixels, next_row) {
                Ok(()) => match self.sync_bochs_scanout() {
                    Ok(()) => {
                        *next_row = 0;
                        return Ok(ClearFrameOutcome::NeutralFrameWritten);
                    }
                    Err(error) => last_error = Some(error),
                },
                Err(error) => last_error = Some(error),
            }

            // Force a fresh request on each retry. Blank success alone is
            // never treated as evidence that this expired surface is clear.
            self.display_blanked = None;
            let _ = self.set_display_blanked(true);
        }
        Err(last_error.unwrap_or_else(|| io::Error::other("Bochs neutral frame was not committed")))
    }

    fn write_rows(
        pixels: &[u32],
        device_width: usize,
        device_height: usize,
        stride: u64,
        swap_red_blue: bool,
        write_row: impl FnMut(u64, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        Self::write_rows_from(
            pixels,
            device_width,
            device_height,
            stride,
            swap_red_blue,
            0,
            write_row,
        )
        .map(|_| ())
        .map_err(|(_, error)| error)
    }

    fn write_rows_from(
        pixels: &[u32],
        device_width: usize,
        device_height: usize,
        stride: u64,
        swap_red_blue: bool,
        start_row: usize,
        mut write_row: impl FnMut(u64, &[u8]) -> io::Result<()>,
    ) -> Result<usize, (usize, io::Error)> {
        let encode = |pixel: u32| {
            let mut channels = pixel.to_le_bytes();
            if swap_red_blue {
                channels.swap(0, 2);
            }
            channels
        };
        let width = SURFACE_WIDTH as usize;
        let height = SURFACE_HEIGHT as usize;
        let left = (device_width - width) / 2;
        let top = (device_height - height) / 2;
        let background = encode(pixels[0]).repeat(device_width);
        let mut row = background.clone();
        super::task24_display_clear::write_rows_from(device_height, start_row, |y| {
            let bytes = if (top..top + height).contains(&y) {
                let source = &pixels[(y - top) * width..(y - top + 1) * width];
                for (dest, &pixel) in row[left * 4..(left + width) * 4]
                    .chunks_exact_mut(4)
                    .zip(source)
                {
                    dest.copy_from_slice(&encode(pixel));
                }
                &row
            } else {
                &background
            };
            write_row(y as u64 * stride, bytes)
        })
    }
}

#[cfg(any(test, nagi_release_build))]
impl ClearFrameOutput for Framebuffer {
    fn blank_display(&mut self) -> io::Result<()> {
        Framebuffer::blank_display(self)
    }

    fn write_neutral_frame(&mut self, pixels: &[u32], next_row: &mut usize) -> io::Result<()> {
        Framebuffer::write_bounded_clear_frame(self, pixels, next_row)
    }

    fn unblank_display(&mut self) -> io::Result<()> {
        Framebuffer::unblank_display(self)
    }
}

#[derive(Debug)]
pub(super) enum RegistrationConsoleError<E> {
    Io(io::Error),
    CredentialUnavailable,
    Save(E),
}

#[cfg(linux_task24_initial_login_runtime)]
pub(super) enum UnlockInputOutcome {
    Submitted(UnlockInput),
    Closed,
}

#[cfg(linux_task24_initial_login_runtime)]
pub(super) struct UnlockInput {
    account: Vec<u8>,
    password: zeroize::Zeroizing<Vec<u8>>,
}

#[cfg(linux_task24_initial_login_runtime)]
pub(super) enum UnlockSubmissionError {
    DeadlineExpired,
    Unavailable,
}

#[cfg(linux_task24_initial_login_runtime)]
impl UnlockInput {
    pub(super) fn submit(
        self,
        control: &mut UnixStream,
        route: task24_input::RequestRoute,
        deadline: Instant,
    ) -> Result<(), UnlockSubmissionError> {
        let mut failure = UnlockSubmissionError::Unavailable;
        let sent = task24_input::send(
            |bytes| {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    failure = UnlockSubmissionError::DeadlineExpired;
                    return false;
                }
                if control.set_write_timeout(Some(remaining)).is_err() {
                    return false;
                }
                match control.write_all(bytes) {
                    Ok(()) => true,
                    Err(error) => {
                        if error.kind() == io::ErrorKind::TimedOut
                            || (error.kind() == io::ErrorKind::WouldBlock
                                && Instant::now() >= deadline)
                        {
                            failure = UnlockSubmissionError::DeadlineExpired;
                        }
                        false
                    }
                }
            },
            route,
            &self.account,
            &self.password,
        );
        if sent {
            Ok(())
        } else {
            Err(failure)
        }
    }
}

pub(super) struct ConsoleKey {
    pub(super) event: InputEvent,
    #[cfg(all(
        any(nagi_release_build, test),
        linux_task24_owner_co_location,
        linux_task24_initial_login_runtime
    ))]
    unlock_monotonic_us: Option<u64>,
    /// Kernel-origin time from this evdev record, available only when PID 1
    /// successfully selected CLOCK_MONOTONIC for the retained device.
    pub(super) monotonic_ns: Option<u64>,
}

#[cfg(nagi_release_build)]
pub(super) enum DesktopInput {
    /// No record was waiting.
    Idle,
    /// A record that is not a key edge was consumed; more may be waiting.
    Other,
    Key(ConsoleKey),
    SyncLost,
}

fn evdev_monotonic_ns(data: &[u8; 24]) -> Option<u64> {
    // Linux x86-64 input_event stores a native timeval before type/code/value.
    // EVIOCSCLOCKID is set on this exact FD before any reads are accepted.
    let seconds = i64::from_ne_bytes(data[0..8].try_into().ok()?);
    let micros = i64::from_ne_bytes(data[8..16].try_into().ok()?);
    if seconds < 0 || !(0..1_000_000).contains(&micros) {
        return None;
    }
    u64::try_from(seconds)
        .ok()?
        .checked_mul(1_000_000_000)?
        .checked_add(u64::try_from(micros).ok()?.checked_mul(1_000)?)
}

#[derive(Debug)]
pub(super) struct KeyboardEventsLost;

impl std::fmt::Display for KeyboardEventsLost {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("keyboard events were lost")
    }
}

impl std::error::Error for KeyboardEventsLost {}

#[cfg(all(
    any(nagi_release_build, test),
    linux_task24_owner_co_location,
    linux_task24_initial_login_runtime
))]
enum PendingKeyboardRead {
    Empty,
    Discarded,
    EventsLost,
}

#[cfg(all(
    any(nagi_release_build, test),
    linux_task24_owner_co_location,
    linux_task24_initial_login_runtime
))]
fn discard_pending_keyboard_records(
    mut read_next: impl FnMut() -> io::Result<PendingKeyboardRead>,
) -> io::Result<bool> {
    let mut events_lost = false;
    loop {
        match read_next()? {
            PendingKeyboardRead::Empty => return Ok(events_lost),
            PendingKeyboardRead::Discarded => {}
            PendingKeyboardRead::EventsLost => events_lost = true,
        }
    }
}

/// The reason PID 1 stopped, drawn once. It never opens the keyboard, so no
/// input can reach it. Dropping it gives the display back to the kernel text.
#[cfg(all(
    nagi_release_build,
    linux_boot_identity_runtime,
    linux_boot_owner_registration,
    linux_task24_owner_co_location,
    linux_task24_initial_login_runtime,
    feature = "system-service-readiness"
))]
pub(super) struct StartupStopScreen {
    _display_vt_mode: registration_vt_mode::DisplayVtModeLease,
    _framebuffer: Framebuffer,
}

#[cfg(all(
    nagi_release_build,
    linux_boot_identity_runtime,
    linux_boot_owner_registration,
    linux_task24_owner_co_location,
    linux_task24_initial_login_runtime,
    feature = "system-service-readiness"
))]
impl StartupStopScreen {
    pub(super) fn show(stop: super::linux_startup_stop::StartupStop) -> io::Result<Self> {
        let mut framebuffer = Framebuffer::open()?;
        let display_vt_mode = registration_vt_mode::DisplayVtModeLease::enter_graphics()?;
        let mut pixels = vec![0; (SURFACE_WIDTH * SURFACE_HEIGHT) as usize];
        stop.render(&mut crate::ui::Painter::new(&mut pixels));
        framebuffer.present(&pixels)?;
        Ok(Self {
            _display_vt_mode: display_vt_mode,
            _framebuffer: framebuffer,
        })
    }
}

pub(super) struct BootOwnerConsole {
    // Drop this first so the prior VT mode is restored while the framebuffer
    // and the other owner-console resources are still retained.
    #[cfg(nagi_release_build)]
    _display_vt_mode: Option<registration_vt_mode::DisplayVtModeLease>,
    #[cfg(all(
        linux_task24_owner_co_location,
        linux_task24_initial_login_runtime,
        linux_task24_notes_consumer,
        linux_dev_notes_performance,
        not(nagi_release_build)
    ))]
    keyboard_clock_ready_ns: Option<u64>,
    keyboard_clock_is_monotonic: bool,
    keyboard: File,
    discard_until_sync_report: bool,
    framebuffer: Framebuffer,
    pixels: Vec<u32>,
    frame_presented: Arc<AtomicBool>,
    #[cfg(all(
        any(nagi_release_build, test),
        linux_task24_owner_co_location,
        linux_task24_initial_login_runtime
    ))]
    unlock_input_after_us: Option<u64>,
    #[cfg(nagi_release_build)]
    desktop_display_drm_observation:
        Option<registration_drm_observation::RegistrationDrmObservation>,
    #[cfg(nagi_release_build)]
    desktop_visible_before_unblank: Option<String>,
    #[cfg(nagi_release_build)]
    desktop_vt_before_unblank: Option<(String, String, String)>,
}

impl BootOwnerConsole {
    pub(super) fn open() -> io::Result<Self> {
        let (_, keyboard) = select_development_keyboard()
            .map_err(|_| io::Error::other("trusted boot keyboard unavailable"))?;
        // Surface confirmation guards need an event's kernel-origin time, not
        // the later time at which PID 1 happened to drain its input queue.
        // Release builds cannot accept input without this trusted clock.
        let keyboard_clock_is_monotonic =
            unsafe { ioctl(keyboard.as_raw_fd(), EVIOCSCLOCKID, &libc::CLOCK_MONOTONIC) == 0 };
        #[cfg(all(
            nagi_release_build,
            linux_task24_owner_co_location,
            linux_task24_initial_login_runtime
        ))]
        if !keyboard_clock_is_monotonic {
            return Err(io::Error::other(
                "trusted boot keyboard monotonic clock unavailable",
            ));
        }
        // EVIOCGRAB gives this retained descriptor exclusive input delivery.
        if unsafe { ioctl(keyboard.as_raw_fd(), EVIOCGRAB, 1i32) } < 0 {
            return Err(io::Error::last_os_error());
        }
        #[cfg(all(
            linux_task24_owner_co_location,
            linux_task24_initial_login_runtime,
            linux_task24_notes_consumer,
            linux_dev_notes_performance,
            not(nagi_release_build)
        ))]
        let keyboard_clock_ready_ns = keyboard_clock_is_monotonic
            .then(crate::task24_notes_performance::monotonic_ns)
            .flatten();
        let framebuffer = Framebuffer::open()?;
        let pixels = vec![0; (SURFACE_WIDTH * SURFACE_HEIGHT) as usize];
        #[cfg(nagi_release_build)]
        let display_vt_mode = Some(registration_vt_mode::DisplayVtModeLease::enter_graphics()?);
        Ok(Self {
            #[cfg(nagi_release_build)]
            _display_vt_mode: display_vt_mode,
            #[cfg(all(
                linux_task24_owner_co_location,
                linux_task24_initial_login_runtime,
                linux_task24_notes_consumer,
                linux_dev_notes_performance,
                not(nagi_release_build)
            ))]
            keyboard_clock_ready_ns,
            keyboard_clock_is_monotonic,
            keyboard,
            discard_until_sync_report: false,
            framebuffer,
            pixels,
            frame_presented: Arc::new(AtomicBool::new(false)),
            #[cfg(all(
                any(nagi_release_build, test),
                linux_task24_owner_co_location,
                linux_task24_initial_login_runtime
            ))]
            unlock_input_after_us: None,
            #[cfg(nagi_release_build)]
            desktop_display_drm_observation: None,
            #[cfg(nagi_release_build)]
            desktop_visible_before_unblank: None,
            #[cfg(nagi_release_build)]
            desktop_vt_before_unblank: None,
        })
    }

    pub(super) fn present(
        &mut self,
        render: impl FnOnce(&mut crate::ui::Painter<'_>),
    ) -> io::Result<()> {
        self.present_frame(render, None)
    }

    fn present_frame(
        &mut self,
        render: impl FnOnce(&mut crate::ui::Painter<'_>),
        observation: Option<&'static str>,
    ) -> io::Result<()> {
        #[cfg(not(nagi_release_build))]
        let _ = observation;
        self.frame_presented.store(false, Ordering::Release);
        render(&mut crate::ui::Painter::new(&mut self.pixels));
        #[cfg(nagi_release_build)]
        if let Some(phase) = observation {
            registration_fbdev_observation::before_present(&self.framebuffer, &self.pixels, phase);
        }
        self.framebuffer.present(&self.pixels)?;
        self.frame_presented.store(true, Ordering::Release);
        #[cfg(nagi_release_build)]
        if let Some(phase) = observation {
            let _ = registration_fbdev_observation::after_present(&self.framebuffer, phase);
        }
        Ok(())
    }

    #[cfg(nagi_release_build)]
    pub(super) fn prepare_session_frame(
        &mut self,
        render: impl FnOnce(&mut crate::ui::Painter<'_>),
    ) {
        render(&mut crate::ui::Painter::new(&mut self.pixels));
    }

    #[cfg(nagi_release_build)]
    pub(super) fn begin_desktop_display_observation(&mut self) {
        self.desktop_display_drm_observation =
            Some(registration_drm_observation::RegistrationDrmObservation::start());
        self.desktop_visible_before_unblank = None;
        self.desktop_vt_before_unblank = None;
        self.observe_desktop_display_phase("desktop_before_initial_frame");
    }

    #[cfg(nagi_release_build)]
    pub(super) fn observe_desktop_frame_before_commit(&mut self, phase: &'static str) {
        if self.desktop_display_drm_observation.is_none() {
            return;
        }
        registration_fbdev_observation::before_present(&self.framebuffer, &self.pixels, phase);
        self.observe_desktop_display_phase(phase);
    }

    #[cfg(nagi_release_build)]
    pub(super) fn observe_desktop_display_phase(&mut self, phase: &'static str) {
        let Some(drm) = &self.desktop_display_drm_observation else {
            return;
        };
        let visible = registration_fbdev_observation::after_present(&self.framebuffer, phase);
        let (active_vt, vt_mode, fbcon_bind) =
            registration_fbdev_observation::report_virtual_console_state(phase);
        drm.report_label(phase);
        if phase == "desktop_after_bochs_pan_before_unblank" {
            self.desktop_visible_before_unblank = visible;
            self.desktop_vt_before_unblank = Some((active_vt, vt_mode, fbcon_bind));
        } else if phase == "desktop_after_bochs_unblank" {
            let region_changed = match (&self.desktop_visible_before_unblank, &visible) {
                (Some(before), Some(after)) if before == after => "no",
                (Some(_), Some(_)) => "yes",
                _ => "unavailable",
            };
            let (active_vt_before, vt_mode_before, fbcon_bind_before) = self
                .desktop_vt_before_unblank
                .as_ref()
                .map(|(active, mode, bind)| (active.as_str(), mode.as_str(), bind.as_str()))
                .unwrap_or(("unavailable", "unavailable", "unavailable"));
            super::log_pid1_stderr(format_args!(
                "NAGI_LINUX_DESKTOP_UNBLANK_COMPARE region_hash_changed={region_changed} active_vt_before={active_vt_before} vt_mode_before={vt_mode_before} fbcon_bind_before={fbcon_bind_before} active_vt_after={active_vt} vt_mode_after={vt_mode} fbcon_bind_after={fbcon_bind}"
            ));
        }
    }

    #[cfg(nagi_release_build)]
    pub(super) fn finish_desktop_display_observation(&mut self, committed: bool) {
        let phase = if committed {
            "desktop_after_initial_frame_commit"
        } else {
            "desktop_initial_frame_commit_not_completed"
        };
        self.observe_desktop_display_phase(phase);
        self.desktop_display_drm_observation = None;
        self.desktop_visible_before_unblank = None;
        self.desktop_vt_before_unblank = None;
    }

    #[cfg(nagi_release_build)]
    pub(super) fn uses_bochs_session_pan(&self) -> bool {
        self.framebuffer.bochs_drm_fbdev
    }

    #[cfg(nagi_release_build)]
    pub(super) fn prepare_bochs_session_frame(&mut self) -> io::Result<()> {
        self.frame_presented.store(false, Ordering::Release);
        self.framebuffer.prepare_bochs_session_frame(&self.pixels)
    }

    #[cfg(nagi_release_build)]
    pub(super) fn sync_bochs_session_frame(&mut self) -> io::Result<()> {
        self.framebuffer.sync_bochs_session_frame()
    }

    #[cfg(nagi_release_build)]
    pub(super) fn finish_bochs_session_frame(&mut self) -> io::Result<()> {
        self.framebuffer.unblank_display()?;
        self.frame_presented.store(true, Ordering::Release);
        Ok(())
    }

    #[cfg(nagi_release_build)]
    pub(super) fn commit_nonbochs_session_frame(&mut self) -> io::Result<()> {
        self.frame_presented.store(false, Ordering::Release);
        self.framebuffer
            .commit_nonbochs_session_frame(&self.pixels)?;
        self.frame_presented.store(true, Ordering::Release);
        Ok(())
    }

    #[cfg(nagi_release_build)]
    pub(super) fn clear_session_frame(&mut self) -> io::Result<()> {
        self.frame_presented.store(false, Ordering::Release);
        self.pixels.fill(0);
        if matches!(
            self.framebuffer.clear_frame_with_fallback(&self.pixels)?,
            ClearFrameOutcome::NeutralFrameWritten
        ) {
            self.frame_presented.store(true, Ordering::Release);
        }
        Ok(())
    }

    fn read_key_event(&mut self) -> io::Result<Option<ConsoleKey>> {
        // x86-64 input_event ends in u16 type, u16 code, and i32 value.
        let mut data = [0u8; 24];
        if let Err(error) = self.keyboard.read_exact(&mut data) {
            self.frame_presented.store(false, Ordering::Release);
            return Err(error);
        }
        let event_type = u16::from_le_bytes([data[16], data[17]]);
        let code = u16::from_le_bytes([data[18], data[19]]);
        let value = i32::from_le_bytes([data[20], data[21], data[22], data[23]]);
        if self.discard_until_sync_report {
            // evdev requires discarding every record through the next
            // SYN_REPORT, including keys queued after SYN_DROPPED.
            self.discard_until_sync_report = (event_type, code) != (0, 0);
            return Ok(None);
        }
        if event_type == 0 && code == 3 {
            self.discard_until_sync_report = true;
            #[cfg(all(
                linux_task24_owner_co_location,
                linux_task24_initial_login_runtime,
                linux_task24_notes_consumer,
                linux_dev_notes_performance,
                not(nagi_release_build)
            ))]
            // Clock setup can flush a pending startup packet and enqueue
            // SYN_DROPPED. No input state has been consumed at that point.
            if crate::task24_notes_performance::clock_setup_dropped(
                self.keyboard_clock_ready_ns,
                &data,
            ) {
                return Ok(None);
            }
            self.frame_presented.store(false, Ordering::Release);
            return Err(io::Error::other(KeyboardEventsLost));
        }
        let monotonic_ns = self
            .keyboard_clock_is_monotonic
            .then(|| evdev_monotonic_ns(&data))
            .flatten();
        #[cfg(all(
            linux_task24_owner_co_location,
            linux_task24_initial_login_runtime,
            linux_task24_notes_consumer,
            linux_dev_notes_performance,
            not(nagi_release_build)
        ))]
        let monotonic_ns = monotonic_ns.filter(|timestamp| {
            self.keyboard_clock_ready_ns
                .is_some_and(|ready_ns| *timestamp >= ready_ns)
        });
        Ok(
            (event_type == libnagi::INPUT_EVENT_KEY && (value == 0 || value == 1)).then(|| {
                ConsoleKey {
                    event: InputEvent {
                        event_type,
                        code,
                        value,
                    },
                    #[cfg(all(
                        any(nagi_release_build, test),
                        linux_task24_owner_co_location,
                        linux_task24_initial_login_runtime
                    ))]
                    unlock_monotonic_us: evdev_monotonic_us(&data),
                    monotonic_ns,
                }
            }),
        )
    }

    pub(super) fn next_key(&mut self) -> io::Result<InputEvent> {
        loop {
            if let Some(event) = self.read_key_event()? {
                return Ok(event.event);
            }
        }
    }

    #[cfg(all(linux_task24_owner_co_location, linux_task24_initial_login_runtime))]
    pub(super) fn next_key_timeout(
        &mut self,
        timeout: std::time::Duration,
    ) -> io::Result<Option<InputEvent>> {
        self.next_console_key_timeout(timeout)
            .map(|key| key.map(|key| key.event))
    }

    #[cfg(all(linux_task24_owner_co_location, linux_task24_initial_login_runtime))]
    pub(super) fn next_console_key_timeout(
        &mut self,
        timeout: std::time::Duration,
    ) -> io::Result<Option<ConsoleKey>> {
        if self.poll_keyboard(timeout)? {
            self.read_key_event()
        } else {
            Ok(None)
        }
    }

    #[cfg(all(linux_task24_owner_co_location, linux_task24_initial_login_runtime))]
    pub(super) fn next_unlock_key_timeout(
        &mut self,
        timeout: std::time::Duration,
    ) -> io::Result<Option<InputEvent>> {
        loop {
            let Some(key) = self.next_console_key_timeout(timeout)? else {
                return Ok(None);
            };
            #[cfg(all(
                any(nagi_release_build, test),
                linux_task24_owner_co_location,
                linux_task24_initial_login_runtime
            ))]
            if let Some(boundary_us) = self.unlock_input_after_us {
                match key.unlock_monotonic_us {
                    Some(event_us) if event_us > boundary_us => {}
                    _ => continue,
                }
            }
            return Ok(Some(key.event));
        }
    }

    /// Whether a keyboard record can be read without blocking.
    #[cfg(all(linux_task24_owner_co_location, linux_task24_initial_login_runtime))]
    fn poll_keyboard(&self, timeout: std::time::Duration) -> io::Result<bool> {
        const POLLIN: i16 = 0x001;
        let mut descriptor = PollFd {
            fd: self.keyboard.as_raw_fd(),
            events: POLLIN,
            returned: 0,
        };
        let milliseconds = timeout.as_millis().min(i32::MAX as u128) as i32;
        // SAFETY: the retained evdev descriptor is live and poll receives one
        // writable pollfd. This console is the only keyboard reader here.
        let result = unsafe { poll(&mut descriptor, 1, milliseconds) };
        if result < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err(error)
            };
        }
        if result == 0 {
            return Ok(false);
        }
        if descriptor.returned != POLLIN {
            return Err(io::Error::other("keyboard poll returned an invalid event"));
        }
        Ok(true)
    }

    #[cfg(all(
        nagi_release_build,
        linux_task24_owner_co_location,
        linux_task24_initial_login_runtime
    ))]
    pub(super) fn next_desktop_input(
        &mut self,
        timeout: std::time::Duration,
    ) -> io::Result<DesktopInput> {
        if !self.poll_keyboard(timeout)? {
            return Ok(DesktopInput::Idle);
        }
        match self.read_key_event() {
            Ok(Some(key)) => Ok(DesktopInput::Key(key)),
            Ok(None) => Ok(DesktopInput::Other),
            Err(error)
                if error
                    .get_ref()
                    .is_some_and(|cause| cause.is::<KeyboardEventsLost>()) =>
            {
                Ok(DesktopInput::SyncLost)
            }
            Err(error) => Err(error),
        }
    }

    #[cfg(all(
        any(nagi_release_build, test),
        linux_task24_owner_co_location,
        linux_task24_initial_login_runtime
    ))]
    pub(super) fn discard_queued_keyboard_input(&mut self) -> io::Result<bool> {
        discard_pending_keyboard_records(|| {
            if !self.poll_keyboard(std::time::Duration::ZERO)? {
                return Ok(PendingKeyboardRead::Empty);
            }
            match self.read_key_event() {
                Ok(_) => Ok(PendingKeyboardRead::Discarded),
                Err(error)
                    if error
                        .get_ref()
                        .is_some_and(|cause| cause.is::<KeyboardEventsLost>()) =>
                {
                    Ok(PendingKeyboardRead::EventsLost)
                }
                Err(error) => Err(error),
            }
        })
    }

    /// Bind Unlock input to the monotonic instant after its frame is presented.
    /// A record queued during the drain-to-present interval is rejected by the
    /// Unlock loop; records after the presentation boundary remain available.
    /// A key timestamped at or before the boundary sample is intentionally
    /// rejected and must be pressed again after the boundary.
    #[cfg(all(
        any(nagi_release_build, test),
        linux_task24_owner_co_location,
        linux_task24_initial_login_runtime
    ))]
    pub(super) fn present_unlock_after_discard(
        &mut self,
        present_unlock: impl FnMut(&mut Self) -> io::Result<()>,
    ) -> io::Result<()> {
        self.present_unlock_after_discard_with_clock(present_unlock, monotonic_now_us)
    }

    #[cfg(all(
        any(nagi_release_build, test),
        linux_task24_owner_co_location,
        linux_task24_initial_login_runtime
    ))]
    fn present_unlock_after_discard_with_clock(
        &mut self,
        mut present_unlock: impl FnMut(&mut Self) -> io::Result<()>,
        sample_boundary: impl FnOnce() -> io::Result<u64>,
    ) -> io::Result<()> {
        let events_lost = self.discard_queued_keyboard_input()?;
        present_unlock(self)?;
        if events_lost {
            present_unlock(self)?;
        }
        self.unlock_input_after_us = Some(sample_boundary()?);
        Ok(())
    }

    pub(super) fn run_registration<SaveAccount, E>(
        &mut self,
        mut screen: LinuxOwnerRegistration<SaveAccount>,
        mut next_key: impl FnMut(&mut Self, &mut dyn FnMut()) -> io::Result<InputEvent>,
        mut report_stage: impl FnMut(&'static str),
    ) -> Result<(), RegistrationConsoleError<E>>
    where
        SaveAccount: FnOnce(AccountRecord, nagi_localization::Locale) -> Result<(), E>,
    {
        use RegistrationConsoleError::*;
        #[cfg(nagi_release_build)]
        let mut drm = Some(registration_drm_observation::RegistrationDrmObservation::start());
        #[cfg(nagi_release_build)]
        if let Some(drm) = &drm {
            drm.report(0);
        }
        self.present_frame(|painter| screen.render(painter), Some("initial"))
            .map_err(Io)?;
        #[cfg(nagi_release_build)]
        if let Some(drm) = &drm {
            drm.report(1);
        }
        #[cfg(linux_task24_owner_co_location)]
        if let Ok(connection) = self.consent_connection() {
            use super::pid1_live_peer_supplier::ConsentSource;
            if matches!(connection.connected(), Ok(true)) {
                super::log_pid1_stderr(format_args!("NAGI_LINUX_OWNER_UI_CONNECTED"));
            }
        }
        super::log_pid1_stderr(format_args!(
            "NAGI_LINUX_OWNER_REGISTRATION_WAITING_FOR_INPUT"
        ));
        // Once the first language choice completes, never resume diagnostics,
        // even if lost input later resets the registration form.
        let mut language_chosen = false;
        let mut reported_navigation = false;
        let mut reported_confirmation = false;
        loop {
            let input = next_key(self, &mut || {
                #[cfg(nagi_release_build)]
                if drm.as_ref().is_some_and(|probe| probe.poll()) {
                    drm = None;
                }
            });
            #[cfg(nagi_release_build)]
            if language_chosen {
                // No more observation once registration returns its next
                // press or error to this loop. Key releases do not enter
                // credentials and do not stop the settling sample.
                if !matches!(&input, Ok(event) if event.value == 0) {
                    drm = None;
                }
            }
            let event = match input {
                Ok(event) => event,
                Err(error)
                    if error
                        .get_ref()
                        .is_some_and(|cause| cause.is::<KeyboardEventsLost>()) =>
                {
                    screen.reset_after_input_loss();
                    self.present(|painter| screen.render(painter)).map_err(Io)?;
                    continue;
                }
                Err(error) => return Err(Io(error)),
            };
            if event.value == 0 {
                continue;
            }
            if !language_chosen && event.event_type == libnagi::INPUT_EVENT_KEY && event.value == 1
            {
                let reported = match event.code {
                    libnagi::INPUT_KEY_UP | libnagi::INPUT_KEY_DOWN | libnagi::INPUT_KEY_TAB => {
                        Some(&mut reported_navigation)
                    }
                    libnagi::INPUT_KEY_ENTER | libnagi::INPUT_KEY_SPACE => {
                        Some(&mut reported_confirmation)
                    }
                    _ => None,
                };
                if let Some(reported) = reported.filter(|reported| !**reported) {
                    *reported = true;
                    report_stage("NAGI_LINUX_OWNER_LANGUAGE_INPUT_ACCEPTED");
                }
            }
            match screen.handle_event(event) {
                LinuxRegistrationOutcome::Ignored => {}
                LinuxRegistrationOutcome::Redraw => {
                    let just_chosen = !language_chosen && !screen.language_selection_pending();
                    if just_chosen {
                        language_chosen = true;
                        report_stage("NAGI_LINUX_OWNER_LANGUAGE_CONFIRMED");
                        #[cfg(nagi_release_build)]
                        if let Some(drm) = &drm {
                            drm.report(2);
                        }
                    }
                    let presented = self.present_frame(
                        |painter| screen.render(painter),
                        just_chosen.then_some("confirmed"),
                    );
                    if just_chosen {
                        #[cfg(nagi_release_build)]
                        if let Some(drm) = &mut drm {
                            drm.report(3);
                            drm.confirmed();
                        }
                        report_stage(if presented.is_ok() {
                            "NAGI_LINUX_OWNER_LANGUAGE_FRAME_PRESENTED"
                        } else {
                            "NAGI_LINUX_OWNER_LANGUAGE_FRAME_FAILED"
                        });
                    }
                    presented.map_err(Io)?;
                }
                LinuxRegistrationOutcome::CredentialUnavailable => {
                    self.present(|painter| screen.render(painter)).map_err(Io)?;
                    return Err(CredentialUnavailable);
                }
                LinuxRegistrationOutcome::Submitted(result) => {
                    self.present(|painter| screen.render(painter)).map_err(Io)?;
                    return result.map_err(Save);
                }
            }
        }
    }

    #[cfg(linux_task24_initial_login_runtime)]
    pub(super) fn present_unlock(
        &mut self,
        screen: &crate::login_screen::LinuxOwnerUnlock<'_>,
    ) -> io::Result<()> {
        self.present(|painter| screen.render(painter))
    }

    #[cfg(all(linux_task24_owner_co_location, linux_task24_initial_login_runtime))]
    pub(super) fn read_unlock(
        &mut self,
        screen: &mut crate::login_screen::LinuxOwnerUnlock<'_>,
        mut poll_required_identity_exit: impl FnMut() -> io::Result<bool>,
    ) -> io::Result<UnlockInputOutcome> {
        use super::{poll_task24_input, Task24InputPoll};
        #[cfg(not(nagi_release_build))]
        super::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_UNLOCK_WAITING_FOR_INPUT"));
        loop {
            if screen.tick() {
                #[cfg(not(nagi_release_build))]
                super::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_LOGIN_RETRY_ALLOWED"));
                self.present_unlock(screen)?;
            }
            let wait = screen.remaining_wait();
            let interval = std::time::Duration::from_millis(100);
            let slice = if wait.is_zero() {
                interval
            } else {
                interval.min(wait)
            };
            let event = match poll_task24_input(
                || self.next_unlock_key_timeout(slice),
                &mut poll_required_identity_exit,
            ) {
                Ok(Task24InputPoll::Pending) => continue,
                Ok(Task24InputPoll::Input(event)) => event,
                Ok(Task24InputPoll::RequiredServiceExited) => {
                    return Err(io::Error::other("required Identity exited during unlock"));
                }
                #[cfg(nagi_release_build)]
                Err(error)
                    if error
                        .get_ref()
                        .is_some_and(|cause| cause.is::<KeyboardEventsLost>()) =>
                {
                    // The evdev reader is discarding input through SYN_REPORT.
                    // No partial credential survives into the next input epoch.
                    screen.reset_after_input_loss();
                    self.present_unlock(screen)?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            if event.code == libnagi::INPUT_KEY_ESCAPE && event.value == 1 {
                screen.clear_secrets();
                self.present_unlock(screen)?;
                return Ok(UnlockInputOutcome::Closed);
            }
            let mut input = None;
            match screen.handle_event(event, |account, password| {
                input = Some(UnlockInput {
                    account: account.to_vec(),
                    password: zeroize::Zeroizing::new(password.to_vec()),
                });
                Ok::<(), io::Error>(())
            }) {
                LinuxRegistrationOutcome::Redraw => self.present_unlock(screen)?,
                LinuxRegistrationOutcome::Submitted(result) => {
                    self.present_unlock(screen)?;
                    result?;
                    return input
                        .map(UnlockInputOutcome::Submitted)
                        .ok_or_else(|| io::Error::other("Task24 unlock input missing"));
                }
                _ => {}
            }
        }
    }

    /// The authenticated desktop and Supervisor still own the consent
    /// request, its Session, and recording its answer.
    #[cfg(not(nagi_release_build))]
    pub(super) fn wait_for_consent(
        &mut self,
        dialog: &mut crate::consent_dialog::ConsentDialog,
        user: &libnagi::security::Session,
        locale: nagi_localization::Locale,
    ) -> io::Result<crate::consent_dialog::ConsentAnswer> {
        use crate::consent_dialog::PromptOutcome;

        if user.token() == 0
            || user.is_locked()
            || dialog.is_armed()
            || crate::supervisor::next_consent_request() != Some(dialog.request())
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "consent dialog unavailable",
            ));
        }
        self.present(|painter| dialog.render(painter, locale))?;
        dialog.arm();
        loop {
            match dialog.handle_event(self.next_key()?, 0, 0) {
                PromptOutcome::Ignored => {}
                PromptOutcome::Changed => self.present(|painter| dialog.render(painter, locale))?,
                PromptOutcome::Answered(answer) => {
                    if crate::supervisor::next_consent_request() != Some(dialog.request()) {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "consent request no longer pending",
                        ));
                    }
                    return Ok(answer);
                }
            }
        }
    }

    #[cfg(linux_task24_owner_co_location)]
    pub(super) fn consent_connection(&self) -> io::Result<BootConsentUiConnection> {
        if !self.frame_presented.load(Ordering::Acquire) {
            return Err(io::Error::other("no frame presented by the owner UI"));
        }
        Ok(BootConsentUiConnection {
            keyboard: self.keyboard.try_clone()?,
            framebuffer: self.framebuffer.device.try_clone()?,
            frame_presented: Arc::clone(&self.frame_presented),
        })
    }
}

#[cfg(linux_task24_owner_co_location)]
pub(super) struct BootConsentUiConnection {
    keyboard: File,
    framebuffer: File,
    frame_presented: Arc<AtomicBool>,
}

#[cfg(linux_task24_owner_co_location)]
impl super::pid1_live_peer_supplier::ConsentSource for BootConsentUiConnection {
    fn connected(&self) -> Result<bool, super::pid1_live_peer_supplier::PeerDenial> {
        use super::pid1_live_peer_supplier::PeerDenial;

        let mut fds = [
            PollFd {
                fd: self.keyboard.as_raw_fd(),
                events: 0,
                returned: 0,
            },
            PollFd {
                fd: self.framebuffer.as_raw_fd(),
                events: 0,
                returned: 0,
            },
        ];
        // No read, wait, callback, or decision under the broker/registry lock.
        let result = unsafe { poll(fds.as_mut_ptr(), fds.len(), 0) };
        if result < 0 {
            return Err(PeerDenial::ConsentUnavailable);
        }
        Ok(self.frame_presented.load(Ordering::Acquire) && fds.iter().all(|fd| fd.returned == 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    fn write_console_key_record(
        writer: &mut impl std::io::Write,
        timestamp_us: u64,
        event_type: u16,
        code: u16,
        value: i32,
    ) {
        let mut bytes = [0; 24];
        let seconds = (timestamp_us / 1_000_000) as i64;
        let micros = (timestamp_us % 1_000_000) as i64;
        bytes[..8].copy_from_slice(&seconds.to_le_bytes());
        bytes[8..16].copy_from_slice(&micros.to_le_bytes());
        bytes[16..18].copy_from_slice(&event_type.to_le_bytes());
        bytes[18..20].copy_from_slice(&code.to_le_bytes());
        bytes[20..].copy_from_slice(&value.to_le_bytes());
        writer.write_all(&bytes).unwrap();
    }

    #[cfg(all(linux_task24_owner_co_location, linux_task24_initial_login_runtime))]
    #[test]
    fn unlock_rejects_pre_boundary_input_in_both_interstices_and_keeps_later_input() {
        let (keyboard, mut initial_writer) = UnixStream::pair().unwrap();
        write_console_key_record(
            &mut initial_writer,
            0,
            libnagi::INPUT_EVENT_KEY,
            libnagi::INPUT_KEY_TAB,
            1,
        );
        write_console_key_record(&mut initial_writer, 0, 0, 3, 0); // SYN_DROPPED.
        write_console_key_record(
            &mut initial_writer,
            0,
            libnagi::INPUT_EVENT_KEY,
            libnagi::INPUT_KEY_ENTER,
            1,
        );
        write_console_key_record(&mut initial_writer, 0, 0, 0, 0); // SYN_REPORT.
        let mut presentation_writer = initial_writer.try_clone().unwrap();
        let mut boundary_writer = initial_writer;

        let mut console = registration_test_console(File::from(OwnedFd::from(keyboard)));

        let mut interstice_key_written = false;
        let mut post_present_key_written = false;
        let mut presentations = 0;
        console
            .present_unlock_after_discard_with_clock(
                |_| {
                    presentations += 1;
                    if !interstice_key_written {
                        interstice_key_written = true;
                        // This event arrives after the last empty poll but
                        // before the presentation callback has returned.
                        write_console_key_record(
                            &mut presentation_writer,
                            monotonic_now_us().unwrap(),
                            libnagi::INPUT_EVENT_KEY,
                            30,
                            1,
                        );
                    }
                    Ok(())
                },
                || {
                    // Model a fresh key after presentation returns but before
                    // the boundary sample is recorded. It is deliberately
                    // rejected because its event timestamp is not newer.
                    let event_us = monotonic_now_us().unwrap();
                    post_present_key_written = true;
                    write_console_key_record(
                        &mut boundary_writer,
                        event_us,
                        libnagi::INPUT_EVENT_KEY,
                        31,
                        1,
                    );
                    Ok(event_us + 1)
                },
            )
            .unwrap();
        assert!(interstice_key_written);
        assert!(post_present_key_written);
        assert_eq!(presentations, 2);
        assert!(!console.discard_until_sync_report);
        let boundary_us = console.unlock_input_after_us.unwrap();
        assert!(console
            .next_unlock_key_timeout(std::time::Duration::ZERO)
            .unwrap()
            .is_none());

        write_console_key_record(
            &mut boundary_writer,
            boundary_us + 1,
            libnagi::INPUT_EVENT_KEY,
            libnagi::INPUT_KEY_ENTER,
            1,
        );
        assert_eq!(
            console
                .next_unlock_key_timeout(std::time::Duration::ZERO)
                .unwrap()
                .map(|event| event.code),
            Some(libnagi::INPUT_KEY_ENTER)
        );
    }

    #[test]
    fn evdev_monotonic_timestamp_is_checked_and_converted_to_nanoseconds() {
        let mut data = [0; 24];
        data[0..8].copy_from_slice(&2i64.to_ne_bytes());
        data[8..16].copy_from_slice(&345_678i64.to_ne_bytes());
        assert_eq!(evdev_monotonic_ns(&data), Some(2_345_678_000));

        data[8..16].copy_from_slice(&1_000_000i64.to_ne_bytes());
        assert_eq!(evdev_monotonic_ns(&data), None);
        data[0..8].copy_from_slice(&(-1i64).to_ne_bytes());
        assert_eq!(evdev_monotonic_ns(&data), None);
    }

    struct ClearOutputProbe {
        blank_results: VecDeque<bool>,
        write_failures: usize,
        blank_attempts: usize,
        write_attempts: usize,
        unblank_attempts: usize,
        blanked: bool,
    }

    impl ClearFrameOutput for ClearOutputProbe {
        fn blank_display(&mut self) -> io::Result<()> {
            self.blank_attempts += 1;
            if self.blank_results.pop_front().unwrap_or(false) {
                self.blanked = true;
                Ok(())
            } else {
                Err(io::Error::from(io::ErrorKind::Unsupported))
            }
        }

        fn write_neutral_frame(&mut self, _pixels: &[u32], next_row: &mut usize) -> io::Result<()> {
            self.write_attempts += 1;
            if self.write_failures == 0 {
                *next_row = 1;
                Ok(())
            } else {
                self.write_failures -= 1;
                Err(io::Error::from(io::ErrorKind::WouldBlock))
            }
        }

        fn unblank_display(&mut self) -> io::Result<()> {
            self.unblank_attempts += 1;
            self.blanked = false;
            Ok(())
        }
    }

    #[test]
    fn framebuffer_rows_keep_the_stride_and_stop_on_failed_commit() {
        let width = SURFACE_WIDTH as usize;
        let height = SURFACE_HEIGHT as usize;
        let stride = (width as u64 + 2) * 4;
        let pixels = vec![0x123456; width * height];
        let mut offsets = Vec::new();
        let result =
            Framebuffer::write_rows(&pixels, width, height, stride, true, |offset, row| {
                offsets.push(offset);
                assert_eq!(row.len(), width * 4);
                assert_eq!(&row[..4], &[0x12, 0x34, 0x56, 0]);
                if offset == stride {
                    Err(io::Error::from(io::ErrorKind::TimedOut))
                } else {
                    Ok(())
                }
            });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(offsets, [0, stride]);
    }

    #[test]
    fn clear_retries_neutral_frame_when_fbdev_blanking_is_unavailable() {
        let mut output = ClearOutputProbe {
            blank_results: [false, false].into(),
            write_failures: 1,
            blank_attempts: 0,
            write_attempts: 0,
            unblank_attempts: 0,
            blanked: false,
        };
        let mut next_row = 0;
        let outcome = clear_frame_with_fallback(&mut output, &[0; 1], &mut next_row).unwrap();
        assert_eq!(outcome, ClearFrameOutcome::NeutralFrameWritten);
        assert_eq!(output.write_attempts, 2);
        assert_eq!(output.blank_attempts, 2);
        assert_eq!(output.unblank_attempts, 0);
        assert!(!output.blanked);
        assert_eq!(next_row, 0);
    }

    #[test]
    fn clear_keeps_the_device_blanked_after_all_neutral_writes_fail() {
        let mut output = ClearOutputProbe {
            blank_results: [true].into(),
            write_failures: CLEAR_FRAME_RETRIES,
            blank_attempts: 0,
            write_attempts: 0,
            unblank_attempts: 0,
            blanked: false,
        };
        let mut next_row = 0;
        let outcome = clear_frame_with_fallback(&mut output, &[0; 1], &mut next_row).unwrap();
        assert_eq!(outcome, ClearFrameOutcome::DisplayBlanked);
        assert_eq!(output.write_attempts, CLEAR_FRAME_RETRIES);
        assert_eq!(output.blank_attempts, 1);
        assert_eq!(output.unblank_attempts, 0);
        assert!(output.blanked);
        assert_eq!(next_row, 0);
    }

    #[test]
    fn clear_fails_closed_when_neutral_writes_and_fbdev_blanking_fail() {
        let mut output = ClearOutputProbe {
            blank_results: [false, false, false, false].into(),
            write_failures: CLEAR_FRAME_RETRIES,
            blank_attempts: 0,
            write_attempts: 0,
            unblank_attempts: 0,
            blanked: false,
        };
        let mut next_row = 0;
        assert_eq!(
            clear_frame_with_fallback(&mut output, &[0; 1], &mut next_row)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(output.write_attempts, CLEAR_FRAME_RETRIES);
        assert_eq!(output.blank_attempts, CLEAR_FRAME_RETRIES + 1);
        assert!(!output.blanked);
        assert_eq!(next_row, 0);
    }

    #[test]
    fn framebuffer_clear_resume_rewrites_the_incomplete_row_at_its_stride() {
        let width = SURFACE_WIDTH as usize;
        let height = SURFACE_HEIGHT as usize;
        let stride = (width as u64 + 2) * 4;
        let pixels = vec![0; width * height];
        let mut next_row = 0;
        let mut offsets = Vec::new();

        let (row, error) = Framebuffer::write_rows_from(
            &pixels,
            width,
            height,
            stride,
            false,
            next_row,
            |offset, _| {
                offsets.push(offset);
                if offset == stride * 2 {
                    Err(io::Error::from(io::ErrorKind::TimedOut))
                } else {
                    Ok(())
                }
            },
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(row, 2);
        next_row = row;

        let completed = Framebuffer::write_rows_from(
            &pixels,
            width,
            height,
            stride,
            false,
            next_row,
            |offset, _| {
                offsets.push(offset);
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(completed, height);
        assert_eq!(&offsets[..4], [0, stride, stride * 2, stride * 2]);
        assert_eq!(*offsets.last().unwrap(), stride * (height as u64 - 1));
    }

    fn registration_test_console(keyboard: File) -> BootOwnerConsole {
        let width = SURFACE_WIDTH as usize;
        let height = SURFACE_HEIGHT as usize;
        BootOwnerConsole {
            #[cfg(nagi_release_build)]
            _display_vt_mode: None,
            #[cfg(all(
                linux_task24_owner_co_location,
                linux_task24_initial_login_runtime,
                linux_task24_notes_consumer,
                linux_dev_notes_performance,
                not(nagi_release_build)
            ))]
            keyboard_clock_ready_ns: None,
            keyboard_clock_is_monotonic: false,
            keyboard,
            discard_until_sync_report: false,
            framebuffer: Framebuffer {
                device: File::options().write(true).open("/dev/null").unwrap(),
                stride: u64::from(SURFACE_WIDTH) * 4,
                width,
                height,
                swap_red_blue: false,
                bochs_drm_fbdev: false,
                display_blanked: Some(false),
                clear_next_row: 0,
            },
            pixels: vec![0; width * height],
            frame_presented: Arc::new(AtomicBool::new(false)),
            #[cfg(all(
                any(nagi_release_build, test),
                linux_task24_owner_co_location,
                linux_task24_initial_login_runtime
            ))]
            unlock_input_after_us: None,
            #[cfg(nagi_release_build)]
            desktop_display_drm_observation: None,
            #[cfg(nagi_release_build)]
            desktop_visible_before_unblank: None,
            #[cfg(nagi_release_build)]
            desktop_vt_before_unblank: None,
        }
    }

    #[test]
    fn registration_clears_input_after_syn_dropped_and_accepts_fresh_submission() {
        let (keyboard, mut writer) = UnixStream::pair().unwrap();
        let mut record = |event_type: u16, code: u16, value: i32| {
            let mut bytes = [0; 24];
            bytes[16..18].copy_from_slice(&event_type.to_le_bytes());
            bytes[18..20].copy_from_slice(&code.to_le_bytes());
            bytes[20..].copy_from_slice(&value.to_le_bytes());
            writer.write_all(&bytes).unwrap();
        };
        let enter = libnagi::INPUT_KEY_ENTER;
        let tab = libnagi::INPUT_KEY_TAB;
        record(libnagi::INPUT_EVENT_KEY, enter, 0);
        record(libnagi::INPUT_EVENT_KEY, 30, 1);
        // The first Tab after confirmation must not report navigation,
        // even though no language navigation was reported before it.
        for code in [enter, 30, tab, 30, 30, 30, 30, tab, 30, 30, 30, 30] {
            record(libnagi::INPUT_EVENT_KEY, code, 1);
        }
        record(0, 3, 0); // SYN_DROPPED, with a complete draft pending.
        record(libnagi::INPUT_EVENT_KEY, 30, 1);
        record(libnagi::INPUT_EVENT_KEY, enter, 1);
        record(0, 0, 0); // SYN_REPORT.
        for code in [48, tab, 48, 48, 48, 48, tab, 48, 48, 48, 48, enter] {
            record(libnagi::INPUT_EVENT_KEY, code, 1);
        }
        drop(writer);

        let width = SURFACE_WIDTH as usize;
        let height = SURFACE_HEIGHT as usize;
        let mut console = registration_test_console(File::from(OwnedFd::from(keyboard)));
        let locale = nagi_localization::Locale::EnUs;
        let submitted = Cell::new(false);
        let screen =
            LinuxOwnerRegistration::new(locale, |record: AccountRecord, selected_locale| {
                assert!(!submitted.replace(true));
                assert_eq!(record.name(), b"b");
                assert!(record.credential.verify(b"bbbb"));
                assert_eq!(selected_locale, locale);
                Ok::<_, ()>(())
            });
        let mut blank = LinuxOwnerRegistration::new(locale, |_, _| Ok::<_, ()>(()));
        blank.handle_event(InputEvent {
            event_type: libnagi::INPUT_EVENT_KEY,
            code: enter,
            value: 1,
        });
        let mut blank_pixels = vec![0; width * height];
        blank.render(&mut crate::ui::Painter::new(&mut blank_pixels));

        let mut checked_reset = false;
        let mut stages = Vec::new();
        console
            .run_registration(
                screen,
                |console, _| {
                    // The previous read reported loss. The registration loop must
                    // redraw before reading the boundary and any further keys.
                    if console.discard_until_sync_report {
                        assert!(!checked_reset);
                        assert!(!submitted.get());
                        let notice_row = 158 * width;
                        assert_eq!(console.pixels[..notice_row], blank_pixels[..notice_row]);
                        assert_ne!(console.pixels[notice_row..], blank_pixels[notice_row..]);
                        checked_reset = true;
                    }
                    console.next_key()
                },
                |stage| stages.push(stage),
            )
            .unwrap();
        assert!(checked_reset && submitted.get());
        assert_eq!(
            stages,
            [
                "NAGI_LINUX_OWNER_LANGUAGE_INPUT_ACCEPTED",
                "NAGI_LINUX_OWNER_LANGUAGE_CONFIRMED",
                "NAGI_LINUX_OWNER_LANGUAGE_FRAME_PRESENTED",
            ]
        );
    }

    #[test]
    fn registration_language_diagnostic_reports_a_failed_draw() {
        let mut console = registration_test_console(File::open("/dev/null").unwrap());
        let mut stages = Vec::new();
        let screen = LinuxOwnerRegistration::new(
            nagi_localization::Locale::EnUs,
            |_, _| -> Result<(), ()> {
                panic!("language selection must not submit registration");
            },
        );
        let down = libnagi::INPUT_KEY_DOWN;
        let enter = libnagi::INPUT_KEY_ENTER;
        let mut keys = [down, down, enter].into_iter();
        let result = console.run_registration(
            screen,
            |console, _| {
                let code = keys
                    .next()
                    .expect("registration should stop after the failed redraw");
                if code == enter {
                    // Initial and navigation frames succeeded; fail the confirmation redraw.
                    console.framebuffer.device = File::open("/dev/null")?;
                }
                Ok(InputEvent {
                    event_type: libnagi::INPUT_EVENT_KEY,
                    code,
                    value: 1,
                })
            },
            |stage| stages.push(stage),
        );
        assert!(matches!(result, Err(RegistrationConsoleError::Io(_))));
        assert_eq!(
            stages,
            [
                "NAGI_LINUX_OWNER_LANGUAGE_INPUT_ACCEPTED",
                "NAGI_LINUX_OWNER_LANGUAGE_INPUT_ACCEPTED",
                "NAGI_LINUX_OWNER_LANGUAGE_CONFIRMED",
                "NAGI_LINUX_OWNER_LANGUAGE_FRAME_FAILED",
            ]
        );
    }
}
