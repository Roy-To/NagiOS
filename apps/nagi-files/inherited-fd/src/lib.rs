//! Narrow ownership boundary for the C3 inherited Files surface descriptor.

use std::{
    io,
    os::{fd::OwnedFd, unix::net::UnixStream},
    sync::atomic::{AtomicBool, Ordering},
};

#[cfg(target_os = "linux")]
use std::os::fd::FromRawFd;

#[cfg(target_os = "linux")]
static C3_FILES_FD3_TAKEN: AtomicBool = AtomicBool::new(false);

/// Takes ownership of the C3-inherited Files surface descriptor 3 once.
///
/// The function consumes the descriptor into an `OwnedFd`, validates that it
/// is a connected Linux AF_UNIX/SOCK_STREAM, and then transfers that ownership
/// into `UnixStream`. It cannot take an arbitrary caller-provided raw descriptor
/// and does not create a connection or confer Files storage authority.
///
/// # Safety
///
/// The caller must ensure that the C3 launcher transferred exclusive
/// ownership of descriptor 3 to this process, and call this exactly once at
/// process entry before any other code can read, close, duplicate, or take
/// ownership of descriptor 3. Otherwise, adopting it as `OwnedFd` could close
/// a descriptor still owned or used elsewhere in this process.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub unsafe fn take_c3_files_surface_stream() -> io::Result<UnixStream> {
    if C3_FILES_FD3_TAKEN.swap(true, Ordering::AcqRel) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "C3 Files descriptor 3 was already consumed",
        ));
    }
    into_connected_unix_stream(take_process_fd3()?)
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn take_process_fd3() -> io::Result<OwnedFd> {
    const C3_FILES_FD: libc::c_int = 3;

    // SAFETY: fcntl accepts any integer descriptor and reports EBADF for a
    // closed descriptor; it does not dereference caller memory.
    let flags = unsafe { libc::fcntl(C3_FILES_FD, libc::F_GETFD) };
    if flags == -1 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: the C3 launcher assigned its exclusive Files channel to fd 3;
    // F_GETFD confirmed it is open, and the one-shot guard plus process-entry
    // call ensure no Files code has taken or shared this descriptor yet.
    Ok(unsafe { OwnedFd::from_raw_fd(C3_FILES_FD) })
}

#[cfg(target_os = "linux")]
fn into_connected_unix_stream(fd: OwnedFd) -> io::Result<UnixStream> {
    if rustix::net::sockopt::socket_domain(&fd)? != rustix::net::AddressFamily::UNIX
        || rustix::net::sockopt::socket_type(&fd)? != rustix::net::SocketType::STREAM
        || rustix::net::sockopt::socket_acceptconn(&fd)?
        || rustix::net::getpeername(&fd)?.is_none()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "C3 Files descriptor 3 is not a connected AF_UNIX stream",
        ));
    }

    Ok(UnixStream::from(fd))
}
