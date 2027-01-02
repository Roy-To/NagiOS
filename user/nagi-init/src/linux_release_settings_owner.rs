//! PID 1's Settings snapshot worker for one admitted C3 child.
//!
//! The child sends bounded requests and never names an object, profile, path,
//! or Session. This worker checks every replacement before it reaches storage.
//! The pre-login locale copy needs the login authority, so the Desktop loop
//! writes it for this worker.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nagi_identity_session::SessionLeaseRevalidationHandle;
use nagi_init_spawn_contract::SpawnedProcessPidfd;
use nagi_localization::Locale;
use nagi_persistence_contract::{ConditionalWriteOutcome, Revision};
use nagi_settings_owner_channel::{
    self as wire, SettingsOwnerReply, SettingsOwnerRequest, SettingsOwnerWriteOutcome, WireSnapshot,
};

use crate::profile_volume_notes_owner::AuthorizedProfileSnapshot;
use crate::settings_store::{
    codec,
    preferences::{ConfirmedSettingsCommit, SettingsSnapshotScope},
};

const POLL_SLICE: Duration = Duration::from_millis(25);
const TRANSFER_BUDGET: Duration = Duration::from_secs(2);
const MIRROR_BUDGET: Duration = Duration::from_secs(2);

pub(super) type ReleaseSettingsOwner =
    SettingsOwner<AuthorizedProfileSnapshot, Arc<SessionLeaseRevalidationHandle>>;
pub(super) type SettingsBroker = super::worker::files::OwnerWorker<ReleaseSettingsOwner>;

pub(super) struct SettingsOwner<Scope, Session> {
    scope: Mutex<Scope>,
    session: Session,
    mirrors: SyncSender<LocaleMirrorRequest>,
    publisher: SyncSender<ConfirmedSettingsCommit>,
}

const MIRROR_QUEUED: u8 = 0;
const MIRROR_STARTED: u8 = 1;
const MIRROR_CANCELLED: u8 = 2;

/// A stored locale for the Desktop loop to copy for the next login screen.
pub(super) struct LocaleMirrorRequest {
    locale: Locale,
    reply: SyncSender<bool>,
    deadline: Instant,
    state: Arc<AtomicU8>,
}

impl LocaleMirrorRequest {
    pub(super) fn complete(self, store: impl FnOnce(Locale) -> io::Result<()>) {
        let started = self.state.compare_exchange(
            MIRROR_QUEUED,
            MIRROR_STARTED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        let stored =
            started.is_ok() && Instant::now() < self.deadline && store(self.locale).is_ok();
        let _ = self.reply.try_send(stored);
    }
}

pub(super) fn start(
    snapshot: AuthorizedProfileSnapshot,
    session: Arc<SessionLeaseRevalidationHandle>,
    channel: UnixStream,
    child: SpawnedProcessPidfd,
    publisher: SyncSender<ConfirmedSettingsCommit>,
) -> Result<(SettingsBroker, Receiver<LocaleMirrorRequest>), Arc<ReleaseSettingsOwner>> {
    let (mirrors, requests) = sync_channel(1);
    SettingsBroker::start(
        SettingsOwner {
            scope: Mutex::new(snapshot),
            session,
            mirrors,
            publisher,
        },
        channel,
        move |owner, socket, stopped| {
            super::serve_app_saves(|| {
                if let Ok(child_fd) = child.as_raw_fd() {
                    let _ = serve(owner, socket, child_fd, stopped);
                }
            });
        },
    )
    .map(|broker| (broker, requests))
}

fn serve<Scope: SettingsSnapshotScope, Session: LiveSession>(
    owner: &SettingsOwner<Scope, Session>,
    socket: &UnixStream,
    child_fd: i32,
    stopped: &AtomicBool,
) -> io::Result<()> {
    let mut io = OwnerIo {
        socket,
        child_fd,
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
        let mut scope = owner.scope.lock().map_err(|_| unavailable())?;
        io.check_owner()?;
        if Instant::now() >= io.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        io.poll_socket(0, Duration::ZERO)?;
        // Storage calls run to a known or unknown result even if the app is
        // closed meanwhile. The Desktop joins this worker before it goes on.
        let reply = match request {
            SettingsOwnerRequest::Read => read_snapshot(&mut *scope),
            SettingsOwnerRequest::Replace {
                expected_revision,
                bytes,
            } => {
                let outcome = replace_snapshot(&mut *scope, expected_revision, &bytes);
                if let SettingsOwnerWriteOutcome::Applied { revision } = outcome {
                    if let Some(commit) = ConfirmedSettingsCommit::from_applied(revision, &bytes) {
                        // A full queue cannot delay the Settings reply. A
                        // missed revision forces the owner to resnapshot.
                        let _ = owner.publisher.try_send(commit);
                    }
                }
                SettingsOwnerReply::WriteOutcome { outcome }
            }
            SettingsOwnerRequest::MirrorStoredLocale => match stored_locale(&mut *scope) {
                Some(locale) if mirror_locale(&io, &owner.mirrors, locale)? => {
                    SettingsOwnerReply::Mirrored {
                        locale: locale.code().into(),
                    }
                }
                _ => SettingsOwnerReply::MirrorFailed,
            },
        };
        drop(scope);

        // A lost Session or child after a write leaves the client with an
        // unknown result. Never publish an Applied reply afterward.
        io.deadline = Instant::now() + TRANSFER_BUDGET;
        wire::write_reply(&mut io, &reply)?;
    }
}

fn read_snapshot(scope: &mut impl SettingsSnapshotScope) -> SettingsOwnerReply {
    match scope.with_settings_storage(|key, storage| storage.read(key).map_err(|_| ())) {
        Ok(Ok(None)) => SettingsOwnerReply::Snapshot { snapshot: None },
        Ok(Ok(Some(snapshot))) if snapshot.bytes.len() <= wire::MAX_SNAPSHOT_BYTES => {
            SettingsOwnerReply::Snapshot {
                snapshot: Some(WireSnapshot {
                    revision: snapshot.revision.get(),
                    bytes: snapshot.bytes,
                }),
            }
        }
        _ => SettingsOwnerReply::ReadUnavailable,
    }
}

/// Store only a valid successor of the expected revision. A choice-only
/// update may carry unchanged display fields from a legacy snapshot.
fn replace_snapshot(
    scope: &mut impl SettingsSnapshotScope,
    expected: Option<u64>,
    bytes: &[u8],
) -> SettingsOwnerWriteOutcome {
    let next = expected.unwrap_or(0).checked_add(1);
    let Ok(decoded) = codec::decode(bytes) else {
        return SettingsOwnerWriteOutcome::Rejected;
    };
    let expected = expected.map(Revision::new);
    if Some(decoded.revision.get()) != next || expected == Some(None) {
        return SettingsOwnerWriteOutcome::Rejected;
    }
    let expected = expected.flatten();
    let mut started = false;
    let outcome = scope.with_settings_storage(|key, storage| {
        if decoded.invalid_locale || decoded.invalid_theme {
            let Ok(current) = storage.read(key) else {
                return SettingsOwnerWriteOutcome::NotApplied;
            };
            let current_revision = current.as_ref().map(|snapshot| snapshot.revision);
            if current_revision != expected {
                return SettingsOwnerWriteOutcome::Conflict {
                    current_revision: current_revision.map(Revision::get),
                };
            }
            if !current
                .is_some_and(|snapshot| only_profile_choice_changed(&snapshot.bytes, &decoded))
            {
                return SettingsOwnerWriteOutcome::Rejected;
            }
        }
        started = true;
        match storage.compare_and_replace(key, expected, bytes) {
            ConditionalWriteOutcome::Applied { revision } => SettingsOwnerWriteOutcome::Applied {
                revision: revision.get(),
            },
            ConditionalWriteOutcome::Conflict { current_revision } => {
                SettingsOwnerWriteOutcome::Conflict {
                    current_revision: current_revision.map(Revision::get),
                }
            }
            ConditionalWriteOutcome::NotApplied { .. } => SettingsOwnerWriteOutcome::NotApplied,
            ConditionalWriteOutcome::OutcomeUnknown { .. } => {
                SettingsOwnerWriteOutcome::OutcomeUnknown
            }
        }
    });
    outcome.unwrap_or(if started {
        SettingsOwnerWriteOutcome::OutcomeUnknown
    } else {
        SettingsOwnerWriteOutcome::NotApplied
    })
}

/// The owner permits a legacy invalid display field to survive a Profile
/// choice update only when everything except that one choice is unchanged.
fn only_profile_choice_changed(current: &[u8], replacement: &codec::DecodedSettings<'_>) -> bool {
    let Ok(current) = codec::decode(current) else {
        return false;
    };
    let Ok(mut saved) =
        serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(current.payload)
    else {
        return false;
    };
    let Ok(mut next) =
        serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(replacement.payload)
    else {
        return false;
    };
    let mut changed = 0;
    for key in [
        codec::NOTIFICATIONS_ENABLED,
        codec::NOTIFICATION_FOCUS,
        codec::MODEL_PREFERENCE,
    ] {
        if saved.remove(key) != next.remove(key) {
            changed += 1;
        }
    }
    changed == 1 && saved == next
}

/// The locale in the stored snapshot, never one that the app claims.
fn stored_locale(scope: &mut impl SettingsSnapshotScope) -> Option<Locale> {
    let snapshot = scope
        .with_settings_storage(|key, storage| storage.read(key).ok().flatten())
        .ok()
        .flatten()?;
    let decoded = codec::decode(&snapshot.bytes).ok()?;
    (decoded.revision.get() == snapshot.revision.get() && !decoded.invalid_locale)
        .then_some(decoded.preferences.locale)
}

fn mirror_locale<Session: LiveSession>(
    io: &OwnerIo<'_, Session>,
    mirrors: &SyncSender<LocaleMirrorRequest>,
    locale: Locale,
) -> io::Result<bool> {
    let (reply, done) = sync_channel(1);
    let deadline = Instant::now() + MIRROR_BUDGET;
    let state = Arc::new(AtomicU8::new(MIRROR_QUEUED));
    if mirrors
        .try_send(LocaleMirrorRequest {
            locale,
            reply,
            deadline,
            state: Arc::clone(&state),
        })
        .is_err()
    {
        return Ok(false);
    }
    loop {
        if let Err(error) = io.check_owner() {
            cancel_queued_mirror(&state);
            return Err(error);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        match done.recv_timeout(POLL_SLICE.min(remaining)) {
            Ok(stored) => return Ok(stored),
            Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
            Err(_) => {
                if cancel_queued_mirror(&state) {
                    return Ok(false);
                }
                // Storage may already have started. Close this connection
                // without a definite failure reply, using the existing
                // transport-error path for a reply that cannot be confirmed.
                return Err(io::Error::other("Settings locale copy outcome is unknown"));
            }
        }
    }
}

fn cancel_queued_mirror(state: &AtomicU8) -> bool {
    state
        .compare_exchange(
            MIRROR_QUEUED,
            MIRROR_CANCELLED,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
}

trait LiveSession {
    /// Run `effect` only while the C1 Session lease is held live.
    fn with_live<R>(&self, effect: impl FnOnce() -> R) -> io::Result<R>;
}

impl LiveSession for Arc<SessionLeaseRevalidationHandle> {
    fn with_live<R>(&self, effect: impl FnOnce() -> R) -> io::Result<R> {
        self.with_live_session_effect(effect)
            .map_err(|_| unavailable())
    }
}

struct OwnerIo<'a, Session> {
    socket: &'a UnixStream,
    child_fd: i32,
    stopped: &'a AtomicBool,
    session: &'a Session,
    deadline: Instant,
}

impl<Session: LiveSession> OwnerIo<'_, Session> {
    fn check_owner(&self) -> io::Result<()> {
        self.session.with_live(|| self.check_child())?
    }

    fn check_child(&self) -> io::Result<()> {
        if self.stopped.load(Ordering::Acquire) || !super::poll_fd_is_quiet(self.child_fd)? {
            return Err(unavailable());
        }
        Ok(())
    }

    /// Whether the socket is ready. A closed peer or an exited child is an
    /// error even when unread bytes remain.
    fn poll_socket(&self, events: i16, timeout: Duration) -> io::Result<bool> {
        let mut fds = [
            libc::pollfd {
                fd: self.socket.as_raw_fd(),
                events: events | libc::POLLRDHUP,
                revents: 0,
            },
            libc::pollfd {
                fd: self.child_fd,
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
        if fds[0].revents & (libc::POLLRDHUP | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
        {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(fds[0].revents & events != 0)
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
            let result = self.session.with_live(|| {
                self.check_child()?;
                // The peer may close while C1 revalidates the Session.
                self.poll_socket(0, Duration::ZERO)?;
                operation(self.socket)
            })?;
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

impl<Session: LiveSession> Read for OwnerIo<'_, Session> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        self.transfer(libc::POLLIN, |mut socket| socket.read(bytes))
    }
}

impl<Session: LiveSession> Write for OwnerIo<'_, Session> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        self.transfer(libc::POLLOUT, |mut socket| socket.write(bytes))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn unavailable() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

#[cfg(test)]
#[path = "linux_release_settings_owner/tests.rs"]
mod tests;
