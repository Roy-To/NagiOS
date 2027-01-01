mod surface;

use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;

use rustix::net::{getsockname, sockopt, AddressFamily, SocketType};

const SURFACE_FD: libc::c_int = 3;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os().nth(1).is_some() {
        return Err("the development Desktop worker accepts no arguments".into());
    }
    // Take the one descriptor assigned by C3 before the renderer can open files.
    // SAFETY: F_GETFD only reads flags and does not write through a pointer.
    if unsafe { libc::fcntl(SURFACE_FD, libc::F_GETFD) } == -1 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: C3 transfers ownership of open descriptor 3 at process entry.
    // This is the only adoption site.
    let fd = unsafe { OwnedFd::from_raw_fd(SURFACE_FD) };
    surface::run(connected_stream(fd)?, || {
        let image = nagi_servo_embed_probe::capture_fixed_page()?;
        Ok((
            u16::try_from(image.width())?,
            u16::try_from(image.height())?,
            image.into_raw(),
        ))
    })
}

fn connected_stream(fd: OwnedFd) -> io::Result<UnixStream> {
    if sockopt::socket_type(&fd)? != SocketType::STREAM
        || getsockname(&fd)?.address_family() != AddressFamily::UNIX
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "descriptor 3 is not a connected Unix stream",
        ));
    }
    let stream = UnixStream::from(fd);
    stream.peer_addr()?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::net::UnixDatagram;

    #[test]
    fn accepts_only_connected_unix_streams() {
        let (endpoint, _peer) = UnixStream::pair().unwrap();
        assert!(connected_stream(endpoint.into()).is_ok());

        let (datagram, _peer) = UnixDatagram::pair().unwrap();
        assert!(connected_stream(datagram.into()).is_err());

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let tcp = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        assert!(connected_stream(tcp.into()).is_err());
    }
}
