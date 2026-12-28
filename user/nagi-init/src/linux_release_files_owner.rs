//! PID 1 side of the Files-only channel handed to one exact C3 child.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use libnagi::launch::LaunchRecord;
use nagi_files::{
    owner_channel::{self as wire, Reply, Request},
    FilesService, OwnerScopedSandboxProvider,
};
use nagi_init_spawn_contract::SpawnedProcessPidfd;

use super::super::files_app::LinuxUserFilesAuthorizer;
use crate::profile_volume_notes_owner::{AuthorizedAppStorageSessionGuard, AuthorizedFilesRoot};

const POLL_SLICE: Duration = Duration::from_millis(25);
const TRANSFER_BUDGET: Duration = Duration::from_secs(2);

pub(super) type FilesBroker = super::worker::files::OwnerWorker<AuthorizedFilesRoot>;

/// One Desktop-owned decision for the exact child whose Files broker uses it.
/// It has no persistence or child-accessible setter.
pub(super) struct SearchConsent {
    record: LaunchRecord,
    state: crate::supervisor::FilesSearchConsentState,
}

impl SearchConsent {
    pub(super) fn new(record: LaunchRecord) -> Self {
        Self {
            record,
            state: crate::supervisor::FilesSearchConsentState::default(),
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.state.pending()
    }

    pub(super) fn dismiss(&self) {
        self.state.dismiss();
    }

    pub(super) fn allow_once(
        &self,
        session: &nagi_identity_session::SessionLeaseRevalidationHandle,
        child_live: impl FnOnce() -> bool,
    ) -> io::Result<()> {
        session
            .with_live_session_effect(|| {
                self.with_declarations(|| {
                    if child_live() && self.state.allow_once() {
                        Ok(())
                    } else {
                        Err(revoked())
                    }
                })
            })
            .map_err(|_| revoked())?
    }

    fn request_if_needed(&self) -> io::Result<()> {
        self.with_declarations(|| {
            self.state.request();
            self.allowed()
        })
    }

    fn allowed(&self) -> io::Result<()> {
        if self.state.allowed() {
            Ok(())
        } else {
            Err(revoked())
        }
    }

    fn with_declarations<T>(&self, apply: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        crate::supervisor::with_files_search_declarations(&self.record, apply).map_err(|error| {
            match error {
                crate::supervisor::LaunchCommitError::Commit(error) => error,
                _ => revoked(),
            }
        })
    }
}

pub(super) fn start(
    root: AuthorizedFilesRoot,
    channel: UnixStream,
    child: SpawnedProcessPidfd,
    consent: Arc<SearchConsent>,
) -> Result<FilesBroker, Arc<AuthorizedFilesRoot>> {
    FilesBroker::start(root, channel, move |root, channel, stopped| {
        let _ = serve(root, channel, &child, stopped, &consent);
    })
}

fn serve(
    root: &AuthorizedFilesRoot,
    channel: &UnixStream,
    child: &SpawnedProcessPidfd,
    stopped: &AtomicBool,
    consent: &SearchConsent,
) -> io::Result<()> {
    let session = root.broker_session_guard();
    let mut service = FilesService::new(
        OwnerScopedSandboxProvider::new(root.owner_only_scope()),
        LinuxUserFilesAuthorizer,
    );
    let check_child = || {
        if stopped.load(Ordering::Acquire) {
            return Err(revoked());
        }
        child_is_live(child)
    };
    loop {
        check_child()?;
        session
            .as_app_session()
            .with_live_session_effect(|| ())
            .map_err(|_| revoked())?;
        if !wait_socket(channel, child, libc::POLLIN)? {
            continue;
        }
        let request: Request = wire::read_message(
            RequestReader {
                channel,
                child,
                session: session.as_app_session(),
                stopped,
                deadline: Instant::now() + TRANSFER_BUDGET,
            },
            wire::MAX_REQUEST,
        )?;
        // The provider itself enters the same C1 effect gate for each
        // operation. Do not nest that gate around a provider callback.
        let mut last_listing_poll = Instant::now();
        let mut check_listing = || {
            if stopped.load(Ordering::Acquire) {
                return Err(revoked());
            }
            if last_listing_poll.elapsed() >= POLL_SLICE {
                child_is_live(child)?;
                channel_is_live(channel)?;
                last_listing_poll = Instant::now();
            }
            Ok(())
        };
        let reply = wire::complete_request(request, check_child, |request| match request {
            Request::Search { query } => {
                let deadline = Instant::now() + TRANSFER_BUDGET;
                wire::dispatch_search(&mut service, &query, &mut || {
                    if Instant::now() >= deadline {
                        return Err(io::Error::from(io::ErrorKind::TimedOut));
                    }
                    check_listing()?;
                    consent.request_if_needed()
                })
            }
            operation => wire::dispatch_with_check(&mut service, operation, &mut check_listing),
        })?;
        let search_results = matches!(&reply, Reply::SearchResults { .. });
        let frame = wire::encode_message(&reply, wire::MAX_REPLY)
            .or_else(|_| wire::encode_message(&Reply::Rejected, wire::MAX_REPLY))?;
        let deadline = Instant::now() + TRANSFER_BUDGET;
        let mut sent = 0;
        while sent < frame.len() {
            if Instant::now() >= deadline {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            let end = frame.len().min(sent + 16 * 1024);
            let written = session
                .as_app_session()
                .with_live_session_effect(|| {
                    check_child()?;
                    let write = || (&*channel).write(&frame[sent..end]);
                    if search_results {
                        // OwnerWorker sets this socket nonblocking. Linearize
                        // each chunk with revoke under the existing registry gate.
                        consent.with_declarations(|| {
                            consent.allowed()?;
                            write()
                        })
                    } else {
                        write()
                    }
                })
                .map_err(|_| revoked())?;
            match written {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
                Ok(count) => sent += count,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    wait_socket(channel, child, libc::POLLOUT)?;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

fn revoked() -> io::Error {
    io::Error::from(io::ErrorKind::PermissionDenied)
}

fn child_is_live(child: &SpawnedProcessPidfd) -> io::Result<()> {
    let mut fd = libc::pollfd {
        fd: child.as_raw_fd()?,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: the owned pidfd stays open and poll borrows one writable slot.
    if unsafe { libc::poll(&mut fd, 1, 0) } == 0 {
        Ok(())
    } else {
        Err(revoked())
    }
}

fn channel_is_live(channel: &UnixStream) -> io::Result<()> {
    let mut fd = libc::pollfd {
        fd: channel.as_raw_fd(),
        events: 0,
        revents: 0,
    };
    // SAFETY: the channel remains owned for the duration of this zero-time poll.
    let result = unsafe { libc::poll(&mut fd, 1, 0) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    if fd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
        return Err(io::Error::from(io::ErrorKind::BrokenPipe));
    }
    Ok(())
}

fn wait_socket(channel: &UnixStream, child: &SpawnedProcessPidfd, event: i16) -> io::Result<bool> {
    let mut descriptors = [
        libc::pollfd {
            fd: channel.as_raw_fd(),
            events: event,
            revents: 0,
        },
        libc::pollfd {
            fd: child.as_raw_fd()?,
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    // SAFETY: both owned descriptors remain live for this bounded poll.
    let result = unsafe { libc::poll(descriptors.as_mut_ptr(), 2, POLL_SLICE.as_millis() as i32) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    if descriptors[1].revents != 0 {
        return Err(revoked());
    }
    if descriptors[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
        return Err(io::Error::from(io::ErrorKind::BrokenPipe));
    }
    Ok(descriptors[0].revents & event != 0)
}

struct RequestReader<'a> {
    channel: &'a UnixStream,
    child: &'a SpawnedProcessPidfd,
    session: &'a AuthorizedAppStorageSessionGuard,
    stopped: &'a AtomicBool,
    deadline: Instant,
}

impl Read for RequestReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.stopped.load(Ordering::Acquire) {
                return Err(revoked());
            }
            self.session
                .with_live_session_effect(|| ())
                .map_err(|_| revoked())?;
            if Instant::now() >= self.deadline {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            if !wait_socket(self.channel, self.child, libc::POLLIN)? {
                continue;
            }
            let read = self
                .session
                .with_live_session_effect(|| {
                    if self.stopped.load(Ordering::Acquire) {
                        return Err(revoked());
                    }
                    child_is_live(self.child)?;
                    self.channel.read(buf)
                })
                .map_err(|_| revoked())?;
            match read {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                result => return result,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_channel_close_is_detected_without_waiting_for_another_request() {
        let (channel, peer) = UnixStream::pair().unwrap();
        channel_is_live(&channel).unwrap();
        drop(peer);
        assert_eq!(
            channel_is_live(&channel).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }
}
