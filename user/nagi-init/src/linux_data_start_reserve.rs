//! Space on Data that lets Minagi start, and lets a person delete Files
//! items, after Data has filled up (#1119).
//!
//! Two parts work together; docs/architecture/data-start-reserve.md has the
//! reasons for the sizes.
//!
//! - A preallocated file holds blocks back. It has no content to read. A start
//!   that finds too little space empties it before anything else is written,
//!   and a later start fills it again once there is plenty.
//! - App saves run without the right to ext4's reserved blocks, so they cannot
//!   use up what the file gave back. ext4 enforces this for every allocation.
//!
//! Nothing here decides whether to start. If the reserve cannot be kept or
//! given back, the start goes on and stops where it did before.

use std::ffi::CStr;
use std::fmt;
use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;

use rustix::fs::{fallocate, fstatvfs, fsync, ftruncate, openat, FallocateFlags, Mode, OFlags};

/// ext4 lets root's filesystem uid use the reserved blocks unless another uid
/// is named, and every thread of PID 1 has uid 0. With an unused uid here,
/// only CAP_SYS_RESOURCE gives that right, and each thread can drop it.
pub(super) const MOUNT_OPTIONS: &CStr = c"rw,resuid=65534";

const RESERVE_FILE: &str = "start-reserve.v1";

/// What a start, a sign-in and deleting a few items may write.
const START_BLOCKS: u64 = 256;
/// Several starts can pass before the person deletes something.
const HELD_FOR_STARTS: u64 = 2 * START_BLOCKS;
/// Left for the person after filling the file, so that space they have just
/// freed is not taken away at once.
const LEFT_AFTER_FILL: u64 = 1024;
/// Below this, a save that rewrites a small index can already fail.
const LEAST_FOR_A_SAVE: u64 = 16;

/// ext4 never hands out its internal reserve, not even to root: one fiftieth
/// of the filesystem, at most 4096 clusters. `f_blocks` leaves out the journal
/// and ext4's other metadata, a fifth of a small volume, so a fiftieth of it
/// would be too little.
fn ext4_internal_reserve(blocks: u64) -> u64 {
    (blocks / 32).min(4096)
}

#[derive(Clone, Copy, Debug)]
struct Space {
    blocks: u64,
    /// Free blocks, including those only root may use.
    free: u64,
    /// Free blocks an app save may use.
    available: u64,
    block_size: u64,
}

impl Space {
    fn read(root: &impl AsFd) -> io::Result<Self> {
        let stat = fstatvfs(root)?;
        if stat.f_frsize == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self {
            blocks: stat.f_blocks,
            free: stat.f_bfree,
            available: stat.f_bavail,
            block_size: stat.f_frsize,
        })
    }

    fn reserve_size(self) -> u64 {
        ext4_internal_reserve(self.blocks) + HELD_FOR_STARTS
    }

    fn too_little_to_start(self) -> bool {
        self.free < ext4_internal_reserve(self.blocks) + START_BLOCKS
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    Nothing,
    Release,
    Fill,
}

fn next_step(space: Space, held: u64) -> Step {
    let size = space.reserve_size();
    if space.too_little_to_start() {
        if held > 0 {
            Step::Release
        } else {
            Step::Nothing
        }
    } else if held < size && space.available >= size - held + LEFT_AFTER_FILL {
        Step::Fill
    } else {
        Step::Nothing
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Reserve {
    /// The file holds all its blocks.
    Held,
    /// This start gave the blocks back.
    Released,
    /// There is no full reserve, and not enough space to make one.
    Missing,
}

impl fmt::Display for Reserve {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Held => "held",
            Self::Released => "released",
            Self::Missing => "missing",
        })
    }
}

/// Call once per start, after Data is verified and before anything writes to it.
///
/// A start cut short here leaves a file that holds some of its blocks or none.
/// Both are ordinary states for the next start.
pub(super) fn prepare(root: &impl AsFd) -> io::Result<Reserve> {
    let space = Space::read(root)?;
    let file = open_reserve(root)?;
    let held = match &file {
        Some(file) => file.metadata()?.blocks().saturating_mul(512) / space.block_size,
        None => 0,
    };
    match (next_step(space, held), file) {
        (Step::Release, Some(file)) => {
            ftruncate(&file, 0)?;
            // ext4 reuses the blocks only after this is committed.
            fsync(&file)?;
            Ok(Reserve::Released)
        }
        (Step::Fill, file) => {
            let file = match file {
                Some(file) => file,
                None => create_reserve(root)?,
            };
            let length = space
                .reserve_size()
                .checked_mul(space.block_size)
                .ok_or(io::ErrorKind::InvalidData)?;
            fallocate(&file, FallocateFlags::empty(), 0, length)?;
            fsync(&file)?;
            fsync(root)?;
            Ok(Reserve::Held)
        }
        (_, _) if held >= space.reserve_size() => Ok(Reserve::Held),
        (_, _) => Ok(Reserve::Missing),
    }
}

fn open_reserve(root: &impl AsFd) -> io::Result<Option<File>> {
    let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = match openat(root, RESERVE_FILE, flags, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    // Emptying a file that is not ours would lose data.
    if !metadata.is_file()
        || metadata.uid() != root_uid(root)?
        || metadata.mode() & 0o7777 != 0o600
        || metadata.nlink() != 1
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(Some(file))
}

/// The verified Data root belongs to uid 0; a test directory does not.
fn root_uid(root: &impl AsFd) -> io::Result<u32> {
    Ok(rustix::fs::fstat(root)?.st_uid)
}

fn create_reserve(root: &impl AsFd) -> io::Result<File> {
    let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::CREATE | OFlags::EXCL;
    Ok(openat(root, RESERVE_FILE, flags, Mode::RUSR | Mode::WUSR)?.into())
}

const CAP_SYS_RESOURCE: u32 = 1 << 24;

#[repr(C)]
struct CapabilityHeader {
    version: u32,
    pid: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CapabilityWords {
    effective: u32,
    permitted: u32,
    inheritable: u32,
}

/// Set or clear CAP_SYS_RESOURCE in the effective set of this thread only.
/// The permitted set is unchanged, so a thread can only take back what it had.
fn set_reserve_access(allowed: bool) -> io::Result<()> {
    let mut header = CapabilityHeader {
        version: 0x2008_0522,
        pid: 0,
    };
    let mut words = [CapabilityWords::default(); 2];
    // SAFETY: version 3 uses this header and exactly two data elements, and
    // both outlive the call. Pid 0 is the calling thread.
    if unsafe { libc::syscall(libc::SYS_capget, &mut header, words.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if allowed {
        words[0].effective |= CAP_SYS_RESOURCE & words[0].permitted;
    } else {
        words[0].effective &= !CAP_SYS_RESOURCE;
    }
    // SAFETY: as above; the kernel only reads the words.
    if unsafe { libc::syscall(libc::SYS_capset, &mut header, words.as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Carry out one app's saves on this thread without access to the blocks that
/// starts need. `serve` does not run if that access cannot be given up.
pub(super) fn serve_app_saves(serve: impl FnOnce()) -> io::Result<()> {
    serve_limited(set_reserve_access, serve)
}

fn serve_limited(
    mut set_access: impl FnMut(bool) -> io::Result<()>,
    serve: impl FnOnce(),
) -> io::Result<()> {
    set_access(false)?;
    serve();
    Ok(())
}

/// Lets single deletions on a limited thread use the kept blocks: moving an
/// item to the trash and removing it both rewrite a small index first.
pub(super) struct DeletionAccess<S = fn(bool) -> io::Result<()>> {
    set_access: S,
    limited: bool,
}

impl DeletionAccess {
    pub(super) fn new() -> Self {
        Self {
            set_access: set_reserve_access,
            limited: true,
        }
    }
}

impl<S: FnMut(bool) -> io::Result<()>> DeletionAccess<S> {
    pub(super) fn with<T>(&mut self, delete: impl FnOnce() -> T) -> T {
        // If this fails, the deletion still works while there is ordinary space.
        let _ = (self.set_access)(true);
        let result = delete();
        self.limited &= (self.set_access)(false).is_ok();
        result
    }

    /// Check before every request. Once the limit could not be put back, this
    /// thread must not save anything more.
    pub(super) fn check_limited(&self) -> io::Result<()> {
        if self.limited {
            Ok(())
        } else {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }
}

/// Notes in the boot log that Files could not save a new item because Data had
/// no room. Ask only after the storage itself reported that it was full.
pub(super) struct RefusedSaves {
    reported: bool,
}

impl RefusedSaves {
    pub(super) fn new() -> Self {
        Self { reported: false }
    }

    /// The free blocks to report after such a save, or nothing if blocks were
    /// left, because then something else ran out. Reports once, so that an app
    /// cannot fill the log by asking again.
    pub(super) fn without_room(&mut self) -> Option<u64> {
        self.check(|| Space::read(&File::open("/run/nagi/data")?))
    }

    fn check(&mut self, space: impl FnOnce() -> io::Result<Space>) -> Option<u64> {
        if self.reported {
            return None;
        }
        let available = space().ok()?.available;
        self.reported = available < LEAST_FOR_A_SAVE;
        self.reported.then_some(available)
    }
}

#[cfg(test)]
#[path = "linux_data_start_reserve_tests.rs"]
mod tests;
