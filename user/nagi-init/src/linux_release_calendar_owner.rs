//! PID 1's Calendar snapshot worker for one admitted C3 child.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nagi_calendar_product::owner_channel as wire;
use nagi_calendar_product::snapshot_session::LegacySnapshotProvider;
use nagi_identity_session::SessionLeaseRevalidationHandle;
use nagi_init_spawn_contract::SpawnedProcessPidfd;

use crate::profile_volume_notes_owner::AuthorizedProfileSnapshot;

const POLL_SLICE: Duration = Duration::from_millis(25);
const TRANSFER_BUDGET: Duration = Duration::from_secs(2);
const TRANSFER_CHUNK: usize = 16 * 1024;

pub(super) type CalendarBroker = super::worker::files::OwnerWorker<CalendarOwner>;

pub(super) struct CalendarOwner {
    provider: Mutex<LegacySnapshotProvider<AuthorizedProfileSnapshot>>,
    session: Arc<SessionLeaseRevalidationHandle>,
}

pub(super) fn start(
    snapshot: AuthorizedProfileSnapshot,
    session: Arc<SessionLeaseRevalidationHandle>,
    channel: UnixStream,
    child: SpawnedProcessPidfd,
) -> Result<CalendarBroker, Arc<CalendarOwner>> {
    CalendarBroker::start(
        CalendarOwner {
            provider: Mutex::new(wire::owner_scoped_provider(snapshot)),
            session,
        },
        channel,
        move |owner, socket, stopped| {
            super::serve_app_saves(|| {
                let _ = serve(owner, socket, &child, stopped);
            });
        },
    )
}

fn serve(
    owner: &CalendarOwner,
    socket: &UnixStream,
    child: &SpawnedProcessPidfd,
    stopped: &AtomicBool,
) -> io::Result<()> {
    let mut io = OwnerIo {
        socket,
        child_fd: child.as_raw_fd()?,
        stopped,
        session: &owner.session,
        deadline: Instant::now(),
    };
    loop {
        io.check_owner()?;
        if !io.poll_socket(libc::POLLIN, POLL_SLICE)? {
            continue;
        }
        io.deadline = Instant::now() + TRANSFER_BUDGET;
        let request = wire::read_request(&mut io)?;
        let mut provider = owner.provider.lock().map_err(|_| unavailable())?;
        io.check_owner()?;
        if Instant::now() >= io.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        io.poll_socket(0, Duration::ZERO)?;
        let reply = wire::dispatch_request(&mut *provider, request);
        drop(provider);

        // A lost Session or child after dispatch leaves the client with an
        // unknown write result. Never publish an Applied reply afterward.
        io.deadline = Instant::now() + TRANSFER_BUDGET;
        wire::write_reply(&mut io, &reply)?;
    }
}

struct OwnerIo<'a> {
    socket: &'a UnixStream,
    child_fd: i32,
    stopped: &'a AtomicBool,
    session: &'a SessionLeaseRevalidationHandle,
    deadline: Instant,
}

impl OwnerIo<'_> {
    fn check_owner(&self) -> io::Result<()> {
        self.session
            .with_live_session_effect(|| self.check_child())
            .map_err(|_| unavailable())?
    }

    fn check_child(&self) -> io::Result<()> {
        if self.stopped.load(Ordering::Acquire) || !super::poll_fd_is_quiet(self.child_fd)? {
            return Err(unavailable());
        }
        Ok(())
    }

    fn poll_socket(&self, events: i16, timeout: Duration) -> io::Result<bool> {
        poll_owner_socket(self.socket, self.child_fd, events, timeout)
    }

    fn transfer(
        &self,
        event: i16,
        mut operation: impl FnMut(&UnixStream) -> io::Result<usize>,
    ) -> io::Result<usize> {
        loop {
            self.check_owner()?;
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if !self.poll_socket(event, POLL_SLICE.min(remaining))? {
                continue;
            }
            let result = self
                .session
                .with_live_session_effect(|| {
                    self.check_child()?;
                    if Instant::now() >= self.deadline {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    operation(self.socket)
                })
                .map_err(|_| unavailable())?;
            match result {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                result => return result,
            }
        }
    }
}

impl Read for OwnerIo<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let count = bytes.len().min(TRANSFER_CHUNK);
        self.transfer(libc::POLLIN, |mut socket| socket.read(&mut bytes[..count]))
    }
}

impl Write for OwnerIo<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let count = bytes.len().min(TRANSFER_CHUNK);
        self.transfer(libc::POLLOUT, |socket| {
            write_reply_chunk(socket, self.child_fd, &bytes[..count])
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn write_reply_chunk(socket: &UnixStream, child_fd: i32, bytes: &[u8]) -> io::Result<usize> {
    // The peer may half-close after readiness while C1 revalidates the Session.
    poll_owner_socket(socket, child_fd, 0, Duration::ZERO)?;
    (&*socket).write(bytes)
}

fn poll_owner_socket(
    socket: &UnixStream,
    child_fd: i32,
    events: i16,
    timeout: Duration,
) -> io::Result<bool> {
    let mut fds = [
        libc::pollfd {
            fd: socket.as_raw_fd(),
            events: events | libc::POLLRDHUP,
            revents: 0,
        },
        libc::pollfd {
            fd: child_fd,
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    // SAFETY: the socket and exact-child pidfd are held throughout this
    // bounded poll, which receives two initialized pollfd entries.
    if unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout.as_millis() as i32) } < 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted && events != 0 {
            return Ok(false);
        }
        return Err(error);
    }
    if fds[1].revents != 0 {
        return Err(unavailable());
    }
    if fds[0].revents & (libc::POLLRDHUP | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
        return Err(io::ErrorKind::BrokenPipe.into());
    }
    Ok(fds[0].revents & events != 0)
}

fn unavailable() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Shutdown;

    #[test]
    fn a_half_closed_child_cannot_dispatch_buffered_owner_requests() {
        let (owner, mut child) = UnixStream::pair().unwrap();
        // An idle stream provides a quiet poll fd in this socket-only test.
        let (quiet_child, _keep_quiet) = UnixStream::pair().unwrap();
        assert_eq!(
            write_reply_chunk(&owner, quiet_child.as_raw_fd(), b"live reply").unwrap(),
            10
        );
        let mut received = [0; 10];
        child.read_exact(&mut received).unwrap();
        assert_eq!(&received, b"live reply");

        child.write_all(b"complete buffered request").unwrap();
        assert!(poll_owner_socket(
            &owner,
            quiet_child.as_raw_fd(),
            libc::POLLIN,
            Duration::ZERO
        )
        .unwrap());
        assert!(poll_owner_socket(
            &owner,
            quiet_child.as_raw_fd(),
            libc::POLLOUT,
            Duration::ZERO
        )
        .unwrap());

        child.shutdown(Shutdown::Write).unwrap();
        for events in [libc::POLLIN, 0] {
            assert_eq!(
                poll_owner_socket(&owner, quiet_child.as_raw_fd(), events, Duration::ZERO)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::BrokenPipe
            );
        }
        assert_eq!(
            write_reply_chunk(&owner, quiet_child.as_raw_fd(), b"late reply")
                .unwrap_err()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
        child.set_nonblocking(true).unwrap();
        assert_eq!(
            child.read(&mut received).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}
