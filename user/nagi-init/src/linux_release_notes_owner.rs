//! PID 1 side of the Notes-only channel handed to one exact C3 child.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nagi_init_spawn_contract::SpawnedProcessPidfd;
use nagi_notes::owner_channel as wire;
use nagi_notes::{NotesObjectAccess, NotesObjectIo, ProfileNotesObjectStore, StoreError};

use crate::profile_volume_notes_owner::{
    AuthorizedAppStorageSessionGuard, AuthorizedNotesAttachment,
};

const POLL_SLICE: Duration = Duration::from_millis(25);
const TRANSFER_BUDGET: Duration = Duration::from_secs(2);
const WRITE_CHUNK: usize = 16 * 1024;
const NOTES_OBJECT_BUDGET: Duration = Duration::from_secs(2);

pub(super) type NotesBroker = super::worker::files::OwnerWorker<NotesOwner>;

pub(super) struct NotesOwner {
    store: ProfileNotesObjectStore<C1NotesObjectAccess>,
    session: AuthorizedAppStorageSessionGuard,
}

struct C1NotesObjectAccess {
    attachment: Arc<AuthorizedNotesAttachment>,
}

struct C1NotesObjectIo<'owner>(nagi_profile_volume_notes_owner::NotesObject<'owner>);

impl NotesObjectAccess for C1NotesObjectAccess {
    fn with_notes_object<R>(
        &self,
        operation: impl FnOnce(&mut dyn NotesObjectIo) -> Result<R, StoreError>,
    ) -> Result<R, StoreError> {
        self.attachment
            .with_notes_object(NOTES_OBJECT_BUDGET, |object| {
                operation(&mut C1NotesObjectIo(object))
            })
            .map_err(|_| StoreError::SessionGateRejected)?
    }
}

impl NotesObjectIo for C1NotesObjectIo<'_> {
    fn read(&mut self) -> Result<Vec<u8>, StoreError> {
        self.0.read().map_err(|_| StoreError::Unavailable)
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), StoreError> {
        self.0.write(bytes).map_err(|_| StoreError::Unavailable)
    }

    fn confirm_directory_sync(&mut self) -> Result<(), StoreError> {
        self.0
            .confirm_directory_sync()
            .map_err(|_| StoreError::Unavailable)
    }

    fn initialize(
        &mut self,
        empty_index: &[u8],
        validate: &mut dyn FnMut(&[u8]) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        self.0
            .initialize(empty_index, |bytes| {
                validate(bytes)
                    .map_err(|_| nagi_profile_volume_notes_owner::NotesObjectError::Unavailable)
            })
            .map_err(|_| StoreError::Unavailable)
    }
}

pub(super) fn start(
    attachment: Arc<AuthorizedNotesAttachment>,
    session: AuthorizedAppStorageSessionGuard,
    channel: UnixStream,
    child: SpawnedProcessPidfd,
) -> Result<NotesBroker, Arc<NotesOwner>> {
    let owner = NotesOwner {
        store: ProfileNotesObjectStore::new(C1NotesObjectAccess { attachment }),
        session,
    };
    NotesBroker::start(owner, channel, move |owner, channel, stopped| {
        let _ = serve(owner, channel, &child, stopped);
    })
}

fn serve(
    owner: &NotesOwner,
    channel: &UnixStream,
    child: &SpawnedProcessPidfd,
    stopped: &AtomicBool,
) -> io::Result<()> {
    let check_child = || revalidate_request_owner(owner, child, stopped);
    let mut initialized = false;
    loop {
        check_child()?;
        owner
            .session
            .with_live_session_effect(|| ())
            .map_err(|_| revoked())?;
        if !wait_socket(channel, child, libc::POLLIN, None)? {
            continue;
        }
        let request_deadline = Instant::now() + TRANSFER_BUDGET;
        let request = wire::read_request(&mut RequestReader {
            channel,
            child,
            session: &owner.session,
            stopped,
            deadline: request_deadline,
        })?;

        let reply = wire::dispatch_after_owner_revalidation(
            request,
            &mut initialized,
            || revalidate_request_owner(owner, child, stopped),
            || owner.store.ensure_initialized(),
            |request| wire::dispatch(&owner.store, request),
        )?;
        let frame = wire::encode_reply_frame_or_unavailable(&reply)?;
        write_frame(owner, channel, child, stopped, &frame)?;
    }
}

fn revalidate_request_owner(
    owner: &NotesOwner,
    child: &SpawnedProcessPidfd,
    stopped: &AtomicBool,
) -> io::Result<()> {
    wire::retry_interrupted(|| {
        if stopped.load(Ordering::Acquire) {
            return Err(revoked());
        }
        owner
            .session
            .with_live_session_effect(|| {
                if stopped.load(Ordering::Acquire) {
                    return Err(revoked());
                }
                child_is_live(child)
            })
            .map_err(|_| revoked())?
    })
}

fn write_frame(
    owner: &NotesOwner,
    channel: &UnixStream,
    child: &SpawnedProcessPidfd,
    stopped: &AtomicBool,
    frame: &[u8],
) -> io::Result<()> {
    let deadline = Instant::now() + TRANSFER_BUDGET;
    let mut sent = 0;
    while sent < frame.len() {
        if Instant::now() >= deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        if stopped.load(Ordering::Acquire) {
            return Err(revoked());
        }
        if !wait_socket(channel, child, libc::POLLOUT, Some(deadline))? {
            continue;
        }
        let end = frame.len().min(sent + WRITE_CHUNK);
        let written = wire::retry_interrupted(|| {
            if Instant::now() >= deadline {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            owner
                .session
                .with_live_session_effect(|| {
                    if stopped.load(Ordering::Acquire) {
                        return Err(revoked());
                    }
                    child_is_live_until(child, Some(deadline))?;
                    (&*channel).write(&frame[sent..end])
                })
                .map_err(|_| revoked())?
        });
        match written {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            Ok(count) => sent += count,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn child_is_live(child: &SpawnedProcessPidfd) -> io::Result<()> {
    child_is_live_until(child, None)
}

fn child_is_live_until(child: &SpawnedProcessPidfd, deadline: Option<Instant>) -> io::Result<()> {
    if deadline.is_some_and(|limit| Instant::now() >= limit) {
        return Err(io::Error::from(io::ErrorKind::TimedOut));
    }
    let mut fd = libc::pollfd {
        fd: child.as_raw_fd()?,
        events: libc::POLLIN,
        revents: 0,
    };
    // Do one poll attempt only. On EINTR, the caller's outer retry reruns its
    // Session, stop, and absolute-deadline checks before polling again.
    // SAFETY: the owned pidfd stays open and poll borrows one writable slot.
    let result = unsafe { libc::poll(&mut fd, 1, 0) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    if result == 0 {
        Ok(())
    } else {
        Err(revoked())
    }
}

fn wait_socket(
    channel: &UnixStream,
    child: &SpawnedProcessPidfd,
    event: i16,
    deadline: Option<Instant>,
) -> io::Result<bool> {
    let now = Instant::now();
    if deadline.is_some_and(|limit| now >= limit) {
        return Err(io::Error::from(io::ErrorKind::TimedOut));
    }
    let timeout = deadline
        .map(|limit| POLL_SLICE.min(limit.saturating_duration_since(now)))
        .unwrap_or(POLL_SLICE);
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
    let result = unsafe {
        libc::poll(
            descriptors.as_mut_ptr(),
            2,
            timeout.as_millis().min(i32::MAX as u128) as i32,
        )
    };
    let result = if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    };
    let Some(_result) = wire::poll_slice_result(result)? else {
        // The outer request/transfer loop rechecks its same absolute deadline
        // and owner gates before polling again.
        return Ok(false);
    };
    if deadline.is_some_and(|limit| Instant::now() >= limit) {
        return Err(io::Error::from(io::ErrorKind::TimedOut));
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
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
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
            if !wait_socket(self.channel, self.child, libc::POLLIN, Some(self.deadline))? {
                continue;
            }
            let read = wire::retry_interrupted(|| {
                if Instant::now() >= self.deadline {
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                self.session
                    .with_live_session_effect(|| {
                        if self.stopped.load(Ordering::Acquire) {
                            return Err(revoked());
                        }
                        child_is_live_until(self.child, Some(self.deadline))?;
                        self.channel.read(buffer)
                    })
                    .map_err(|_| revoked())?
            });
            match read {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                result => return result,
            }
        }
    }
}

fn revoked() -> io::Error {
    io::Error::from(io::ErrorKind::PermissionDenied)
}
