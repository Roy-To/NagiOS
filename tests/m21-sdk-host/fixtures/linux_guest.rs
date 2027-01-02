use nagi_sdk::HELLO_APP_ID;
use std::io::{self, Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;

fn main() -> io::Result<()> {
    // SAFETY: The development launch provides FD 3 as the private test stream.
    let mut stream = unsafe { UnixStream::from_raw_fd(3) };
    stream.write_all(&HELLO_APP_ID.0.to_le_bytes())?;
    let mut acknowledgment = [0];
    stream.read_exact(&mut acknowledgment)?;
    if acknowledgment == [29] {
        std::process::exit(29);
    }
    if acknowledgment != [0] {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected SDK sample acknowledgment",
        ));
    }
    Ok(())
}
