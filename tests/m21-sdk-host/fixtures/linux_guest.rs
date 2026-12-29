use nagi_sdk::HELLO_APP_ID;
use std::io::{self, Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;

fn main() -> io::Result<()> {
    // SAFETY: The development launch provides FD 3 as the private test stream.
    let mut stream = unsafe { UnixStream::from_raw_fd(3) };
    stream.write_all(&HELLO_APP_ID.0.to_le_bytes())?;
    stream.read_exact(&mut [0])?;
    Ok(())
}
