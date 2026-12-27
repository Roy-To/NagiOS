//! Adopts the Desktop surface and optional Home owner streams that PID 1 hands
//! to Home as descriptors 3 and 4. Unsafe code is allowed only in
//! [`take_inherited_streams`] and in the product entry function that calls it
//! (`tests/unsafe_guard.rs` checks this).

use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};

/// The descriptor that carries the Desktop surface stream.
const SURFACE_FD: libc::c_int = 3;
const OWNER_FD: libc::c_int = 4;

static INHERITED_FDS_TAKEN: AtomicBool = AtomicBool::new(false);

/// Takes the inherited surface and, when PID 1 supplied it, owner stream once.
/// Both must be connected AF_UNIX streams. They grant no storage or Session
/// authority beyond the connection PID 1 chose to hand Home.
///
/// # Safety
///
/// The launcher must have handed exclusive ownership of descriptor 3, and of
/// descriptor 4 when open, to this process. The caller must call this at
/// process entry, before any other code can read, close or take either one.
#[allow(unsafe_code)]
pub unsafe fn take_inherited_streams() -> io::Result<(UnixStream, Option<UnixStream>)> {
    if INHERITED_FDS_TAKEN.swap(true, Ordering::AcqRel) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the inherited descriptors were already taken",
        ));
    }
    let adopt = |fd: libc::c_int, name: &str| -> io::Result<UnixStream> {
        // SAFETY: fcntl only reads descriptor flags and touches no memory.
        if unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the caller guarantees exclusive ownership and the atomic
        // above makes the pair happen once. F_GETFD showed this fd is open.
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };
        if rustix::net::sockopt::socket_domain(&owned)? != rustix::net::AddressFamily::UNIX
            || rustix::net::sockopt::socket_type(&owned)? != rustix::net::SocketType::STREAM
            || rustix::net::sockopt::socket_acceptconn(&owned)?
            || rustix::net::getpeername(&owned)?.is_none()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name} descriptor is not a connected AF_UNIX stream"),
            ));
        }
        Ok(UnixStream::from(owned))
    };

    let surface = adopt(SURFACE_FD, "surface")?;
    let owner = match unsafe { libc::fcntl(OWNER_FD, libc::F_GETFD) } {
        -1 => match io::Error::last_os_error().raw_os_error() {
            Some(libc::EBADF) => None,
            _ => return Err(io::Error::last_os_error()),
        },
        _ => Some(adopt(OWNER_FD, "owner")?),
    };
    Ok((surface, owner))
}
