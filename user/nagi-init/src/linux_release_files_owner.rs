//! PID 1 side of the Files-only channel handed to one exact C3 child.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nagi_files::{
    owner_channel::{self as wire, Reply, Request},
    FilesService, OwnerScopedSandboxProvider,
};
use nagi_init_spawn_contract::SpawnedProcessPidfd;

use super::super::files_app::LinuxUserFilesAuthorizer;
use crate::profile_volume_notes_owner::{AuthorizedAppStorageSessionGuard, AuthorizedFilesRoot};

const POLL_SLICE: Duration = Duration::from_millis(25);
const TRANSFER_BUDGET: Duration = Duration::from_secs(2);

pub(super) struct FilesBroker {
    control: UnixStream,
    worker: Option<JoinHandle<()>>,
    stopped: Arc<AtomicBool>,
}

impl FilesBroker {
    pub(super) fn start(
        root: AuthorizedFilesRoot,
        channel: UnixStream,
        child: SpawnedProcessPidfd,
    ) -> io::Result<Self> {
        let control = channel.try_clone()?;
        channel.set_nonblocking(true)?;
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stopped);
        let worker = thread::Builder::new()
            .name("nagi-files-owner".into())
            .spawn(move || {
                let channel = ShutdownOnDrop(channel);
                let _ = serve(&root, &channel.0, &child, &worker_stop);
            })?;
        Ok(Self {
            control,
            worker: Some(worker),
            stopped,
        })
    }

    pub(super) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        let _ = self.control.shutdown(Shutdown::Both);
    }
}

impl Drop for FilesBroker {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct ShutdownOnDrop(UnixStream);

impl Drop for ShutdownOnDrop {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

fn serve(
    root: &AuthorizedFilesRoot,
    channel: &UnixStream,
    child: &SpawnedProcessPidfd,
    stopped: &AtomicBool,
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
        let reply = wire::complete_request(request, check_child, |request| {
            wire::dispatch(&mut service, request)
        })?;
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
                    (&*channel).write(&frame[sent..end])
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
