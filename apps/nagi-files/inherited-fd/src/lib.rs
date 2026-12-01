//! Narrow ownership boundary for the C3 inherited Files surface descriptor.

use std::{
    io,
    os::{
        fd::{BorrowedFd, FromRawFd, OwnedFd, RawFd},
        unix::net::UnixStream,
    },
};

/// Takes ownership of a connected Linux AF_UNIX/SOCK_STREAM descriptor.
///
/// The C3 product launcher assigns the Files surface peer to descriptor 3.
/// This helper validates that descriptor before turning it into a `UnixStream`;
/// it does not create a connection or confer any Files storage authority.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn take_inherited_unix_stream(fd: RawFd) -> io::Result<UnixStream> {
    // SAFETY: fcntl accepts any integer descriptor and reports EBADF for a
    // closed descriptor; it does not dereference caller memory.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags == -1 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: F_GETFD above confirmed the descriptor is open. During process
    // entry no other Files code owns or closes the inherited descriptor.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    if rustix::net::sockopt::socket_domain(borrowed)? != rustix::net::AddressFamily::UNIX
        || rustix::net::sockopt::socket_type(borrowed)? != rustix::net::SocketType::STREAM
        || rustix::net::sockopt::socket_acceptconn(borrowed)?
        || rustix::net::getpeername(borrowed)?.is_none()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "C3 Files descriptor is not a connected AF_UNIX stream",
        ));
    }

    // SAFETY: descriptor 3 is the inherited C3 endpoint, is still open, and
    // ownership transfers exactly once to the returned UnixStream.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    Ok(UnixStream::from(owned))
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn closed_descriptor_is_rejected_before_borrowing() {
        let error = super::take_inherited_unix_stream(-1).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EBADF));
    }
}
