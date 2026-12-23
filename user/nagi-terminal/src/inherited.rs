//! Adopts the Desktop surface stream that PID 1 hands to Terminal as
//! descriptor 3, the same launch contract as the other first-party apps.
//! Unsafe code is allowed only in [`take_surface_stream`] and in the product
//! entry function that calls it (`tests/unsafe_guard.rs` checks this).

use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};

/// The descriptor that carries the Desktop surface stream.
const SURFACE_FD: libc::c_int = 3;

static SURFACE_FD_TAKEN: AtomicBool = AtomicBool::new(false);

/// Takes the inherited surface stream once and checks that it is a connected
/// AF_UNIX stream. It grants no storage or Session authority.
///
/// # Safety
///
/// The launcher must have handed exclusive ownership of descriptor 3 to this
/// process, and the caller must call this at process entry, before any other
/// code can read, close or take descriptor 3.
#[allow(unsafe_code)]
pub unsafe fn take_surface_stream() -> io::Result<UnixStream> {
    if SURFACE_FD_TAKEN.swap(true, Ordering::AcqRel) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the surface descriptor was already taken",
        ));
    }
    // SAFETY: fcntl only reads descriptor flags and touches no memory.
    if unsafe { libc::fcntl(SURFACE_FD, libc::F_GETFD) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the caller guarantees exclusive ownership of descriptor 3, the
    // flag above makes this happen once, and F_GETFD showed it is open.
    let fd = unsafe { OwnedFd::from_raw_fd(SURFACE_FD) };
    if rustix::net::sockopt::socket_domain(&fd)? != rustix::net::AddressFamily::UNIX
        || rustix::net::sockopt::socket_type(&fd)? != rustix::net::SocketType::STREAM
        || rustix::net::sockopt::socket_acceptconn(&fd)?
        || rustix::net::getpeername(&fd)?.is_none()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "descriptor 3 is not a connected AF_UNIX stream",
        ));
    }
    Ok(UnixStream::from(fd))
}
