//! PID 1 side of the Notes-only channel handed to one exact C3 child.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use nagi_app_context_contract::checkpoint::{restore_or_create, RestoreError};
use nagi_app_context_contract::ContextSession;
use nagi_init_spawn_contract::SpawnedProcessPidfd;
use nagi_model::{AppSessionId, ExecutionInstanceId, ObjectId};
use nagi_notes::owner_channel as wire;
use nagi_notes::{NotesObjectAccess, NotesObjectIo, ProfileNotesObjectStore, StoreError};
use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, SnapshotStorage};
use nagi_profile_volume_notes_owner::{SingleObjectSnapshotStorageError, SnapshotStorageError};

use crate::profile_volume_notes_owner::{
    AuthorizedAppStorageSessionGuard, AuthorizedNotesAttachment, AuthorizedProfileSnapshot,
};

// Consumed when the Activity provider is connected to the Notes lifecycle.
#[allow(dead_code)]
#[path = "linux_release_notes_owner/activity_snapshot.rs"]
mod activity_snapshot;

#[cfg(feature = "linux-home-app")]
pub(super) struct HomeActivitySelection(activity_snapshot::DisplayedNotesEdit);

#[cfg(feature = "linux-home-app")]
impl HomeActivitySelection {
    pub(super) fn event_id(&self) -> u64 {
        self.0.id().get()
    }
}

#[cfg(feature = "linux-home-app")]
pub(super) struct HomeNotesActivity {
    activity: std::sync::Mutex<AuthorizedProfileSnapshot>,
    notes: ProfileNotesObjectStore<C1NotesObjectAccess>,
}

#[cfg(feature = "linux-home-app")]
impl HomeNotesActivity {
    pub(super) fn new(
        snapshot: AuthorizedProfileSnapshot,
        notes: Arc<AuthorizedNotesAttachment>,
    ) -> Self {
        Self {
            activity: std::sync::Mutex::new(snapshot),
            notes: ProfileNotesObjectStore::new(C1NotesObjectAccess { attachment: notes }),
        }
    }

    pub(super) fn latest_visible(&self) -> Result<Option<HomeActivitySelection>, ()> {
        let event = self
            .activity
            .lock()
            .map_err(|_| ())?
            .with_storage(|key, storage| activity_snapshot::latest(key, storage))
            .map_err(|_| ())?
            .map_err(|_| ())?;
        let Some(event) = event else {
            return Ok(None);
        };
        let selection = activity_snapshot::DisplayedNotesEdit::from_visible(event).ok_or(())?;
        Ok(self
            .has_live_note(selection.target())?
            .then_some(HomeActivitySelection(selection)))
    }

    pub(super) fn resolve_selection(
        &self,
        selection: &HomeActivitySelection,
        event_id: u64,
    ) -> Option<ObjectId> {
        let requested = nagi_history::activity::EventId::new(event_id).ok()?;
        if requested != selection.0.id() {
            return None;
        }
        let current = self
            .activity
            .lock()
            .ok()?
            .with_storage(|key, storage| activity_snapshot::lookup(key, storage, requested))
            .ok()?
            .ok()??;
        let target = selection.0.resolve(requested, &current)?;
        self.has_live_note(target).ok()?.then_some(target)
    }

    fn has_live_note(&self, target: ObjectId) -> Result<bool, ()> {
        load_live_note(&self.notes, target).map_err(|_| ())
    }
}

#[cfg(feature = "linux-home-app")]
pub(super) struct HomeNotesSearch {
    attachment: Arc<AuthorizedNotesAttachment>,
    provider: nagi_notes::NotesSearchProvider,
}

#[cfg(feature = "linux-home-app")]
impl HomeNotesSearch {
    pub(super) fn new(attachment: Arc<AuthorizedNotesAttachment>) -> Self {
        let store = ProfileNotesObjectStore::new(C1NotesObjectAccess {
            attachment: Arc::clone(&attachment),
        });
        Self {
            attachment,
            provider: nagi_notes::NotesSearchProvider::new(Arc::new(store)),
        }
    }

    pub(super) fn search(
        &self,
        query: &str,
        limit: usize,
        permitted: impl Fn() -> bool,
    ) -> Result<Vec<nagi_notes::HomeNoteTitle>, StoreError> {
        self.provider.search_titles_for_home(query, limit, || {
            permitted()
                .then_some(())
                .ok_or(StoreError::SessionGateRejected)
        })
    }

    pub(super) fn open(&self, id: ObjectId, permitted: impl Fn() -> bool) -> Option<ObjectId> {
        (permitted() && has_live_note(&self.attachment, id) && permitted()).then_some(id)
    }
}

pub(super) fn has_live_note(attachment: &Arc<AuthorizedNotesAttachment>, target: ObjectId) -> bool {
    let store = ProfileNotesObjectStore::new(C1NotesObjectAccess {
        attachment: Arc::clone(attachment),
    });
    load_live_note(&store, target).unwrap_or(false)
}

fn load_live_note(
    store: &impl nagi_notes::NoteStore,
    target: ObjectId,
) -> Result<bool, StoreError> {
    Ok(store
        .load(target)?
        .is_some_and(|note| note.id == target && !note.deleted))
}

const POLL_SLICE: Duration = Duration::from_millis(25);
const TRANSFER_BUDGET: Duration = Duration::from_secs(2);
const WRITE_CHUNK: usize = 16 * 1024;
const NOTES_OBJECT_BUDGET: Duration = Duration::from_secs(2);

// Desktop placement numbering restarts on each login. Context execution
// identities must remain distinct for the full lifetime of the PID 1 owner.
static NEXT_CONTEXT_EXECUTION: AtomicU64 = AtomicU64::new(1);

fn next_context_execution(counter: &AtomicU64) -> Option<ExecutionInstanceId> {
    counter
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .ok()
        .filter(|id| *id != 0)
        .map(ExecutionInstanceId)
}

pub(super) type NotesBroker = super::worker::files::OwnerWorker<NotesOwner>;

pub(super) struct NotesOwner {
    store: ProfileNotesObjectStore<C1NotesObjectAccess>,
    session: AuthorizedAppStorageSessionGuard,
}

struct C1NotesObjectAccess {
    attachment: Arc<AuthorizedNotesAttachment>,
}

type NotesSnapshotStorage<'a> =
    dyn SnapshotStorage<Error = SingleObjectSnapshotStorageError<SnapshotStorageError>> + 'a;

struct C1NotesObjectIo<'a> {
    key: ObjectId,
    storage: &'a mut NotesSnapshotStorage<'a>,
    read_revision: Option<Revision>,
}

impl NotesObjectAccess for C1NotesObjectAccess {
    fn with_notes_object<R>(
        &self,
        operation: impl FnOnce(&mut dyn NotesObjectIo) -> Result<R, StoreError>,
    ) -> Result<R, StoreError> {
        self.attachment
            .with_notes_snapshot_storage(|key, storage| {
                operation(&mut C1NotesObjectIo {
                    key,
                    storage,
                    read_revision: None,
                })
            })
            .map_err(|_| StoreError::SessionGateRejected)?
    }

    fn initialize_notes_object(
        &self,
        empty_index: &[u8],
        validate: &mut dyn FnMut(&[u8]) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        self.attachment
            .with_notes_object(NOTES_OBJECT_BUDGET, |mut object| {
                object.initialize(empty_index, |bytes| {
                    validate(bytes)
                        .map_err(|_| nagi_profile_volume_notes_owner::NotesObjectError::Unavailable)
                })
            })
            .map_err(|_| StoreError::SessionGateRejected)?
            .map_err(|_| StoreError::Unavailable)
    }
}

impl NotesObjectIo for C1NotesObjectIo<'_> {
    fn read(&mut self) -> Result<Vec<u8>, StoreError> {
        let snapshot = self
            .storage
            .read(self.key)
            .map_err(|_| StoreError::Unavailable)?
            .ok_or(StoreError::Unavailable)?;
        self.read_revision = Some(snapshot.revision);
        Ok(snapshot.bytes)
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), StoreError> {
        let expected = self
            .read_revision
            .take()
            .ok_or(StoreError::SnapshotNotApplied)?;
        match self
            .storage
            .compare_and_replace(self.key, Some(expected), bytes)
        {
            ConditionalWriteOutcome::Applied { revision } => {
                if self
                    .storage
                    .read(self.key)
                    .ok()
                    .flatten()
                    .is_some_and(|snapshot| {
                        snapshot.revision == revision && snapshot.bytes == bytes
                    })
                {
                    Ok(())
                } else {
                    Err(StoreError::OutcomeUnknown)
                }
            }
            ConditionalWriteOutcome::Conflict { current_revision } => {
                Err(StoreError::SnapshotConflict {
                    current_revision: current_revision.map(Revision::get),
                })
            }
            ConditionalWriteOutcome::NotApplied { .. } => Err(StoreError::SnapshotNotApplied),
            ConditionalWriteOutcome::OutcomeUnknown { .. } => Err(StoreError::OutcomeUnknown),
        }
    }

    fn confirm_directory_sync(&mut self) -> Result<(), StoreError> {
        // The scoped snapshot API cannot certify a previous ambiguous write.
        Err(StoreError::OutcomeUnknown)
    }

    fn initialize(
        &mut self,
        _empty_index: &[u8],
        _validate: &mut dyn FnMut(&[u8]) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        // First creation goes through the C1 marker and initialization policy.
        Err(StoreError::SnapshotNotApplied)
    }
}

pub(super) fn start(
    attachment: Arc<AuthorizedNotesAttachment>,
    session: AuthorizedAppStorageSessionGuard,
    channel: UnixStream,
    child: SpawnedProcessPidfd,
    record: libnagi::launch::LaunchRecord,
    mut activity: Option<AuthorizedProfileSnapshot>,
    mut logical_sessions: Option<AuthorizedProfileSnapshot>,
) -> Result<NotesBroker, Arc<NotesOwner>> {
    let owner = NotesOwner {
        store: ProfileNotesObjectStore::new(C1NotesObjectAccess { attachment }),
        session,
    };
    NotesBroker::start(owner, channel, move |owner, channel, stopped| {
        super::serve_app_saves(|| {
            let mut context = logical_sessions
                .as_mut()
                .and_then(|snapshot| restore_launch_context(snapshot, record, &child, stopped));
            let _ = serve(owner, channel, &child, stopped, record, activity.as_mut());
            if let Some((execution, context)) = context.as_mut() {
                let _ = context.detach(*execution);
            }
        });
    })
}

fn restore_launch_context(
    snapshot: &mut AuthorizedProfileSnapshot,
    record: libnagi::launch::LaunchRecord,
    child: &SpawnedProcessPidfd,
    stopped: &AtomicBool,
) -> Option<(ExecutionInstanceId, ContextSession)> {
    if record.app_session_id.0 == 0 || record.process_id != child.identity().process_id() {
        return None;
    }
    snapshot
        .with_storage(|key, storage| {
            let live = || !stopped.load(Ordering::Acquire) && child_is_live(child).is_ok();
            if !live() {
                return None;
            }
            let saved = restore_or_create(key, storage, record.app_id, || {
                if !live() {
                    return Err(RestoreError::Unavailable);
                }
                allocate_logical_session_id()
            })
            .ok()?;
            if !live() {
                return None;
            }
            let execution = next_context_execution(&NEXT_CONTEXT_EXECUTION)?;
            let context = ContextSession::resume(saved, saved.scope, execution).ok()?;
            Some((execution, context))
        })
        .ok()?
}

fn allocate_logical_session_id() -> Result<AppSessionId, RestoreError> {
    let mut bytes = [0; 8];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|_| RestoreError::Unavailable)?;
    let id = u64::from_le_bytes(bytes);
    if id == 0 {
        return Err(RestoreError::Unavailable);
    }
    Ok(AppSessionId(id))
}

fn serve(
    owner: &NotesOwner,
    channel: &UnixStream,
    child: &SpawnedProcessPidfd,
    stopped: &AtomicBool,
    record: libnagi::launch::LaunchRecord,
    mut activity: Option<&mut AuthorizedProfileSnapshot>,
) -> io::Result<()> {
    let check_child = || revalidate_request_owner(owner, channel, child, stopped);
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

        dispatch_and_reply(
            request,
            &mut initialized,
            || revalidate_request_owner(owner, channel, child, stopped),
            || owner.store.ensure_initialized(),
            |request| {
                if let wire::Request::RestoreRevision {
                    id,
                    saved_revision,
                    expected_revision,
                } = request
                {
                    let Some(time) = activity_time() else {
                        return wire::rejected(StoreError::Unavailable);
                    };
                    let restored_at = (time.seconds() as u64)
                        .saturating_mul(1_000)
                        .saturating_add(u64::from(time.nanos() / 1_000_000));
                    return match owner.store.restore_saved_revision(
                        ObjectId(id),
                        saved_revision,
                        expected_revision,
                        nagi_notes::Timestamp(restored_at),
                    ) {
                        Ok(note) => {
                            let activity_recorded = check_child().is_ok()
                                && activity.as_deref_mut().is_some_and(|snapshot| {
                                    let restored = notes_activity_event(record, note.id, time);
                                    snapshot
                                        .with_storage(|key, storage| {
                                            activity_snapshot::append_restore(
                                                key, storage, restored,
                                            )
                                        })
                                        .is_ok_and(|result| result.is_ok())
                                });
                            wire::restored(&note, activity_recorded)
                        }
                        Err(error) => wire::rejected(error),
                    };
                }
                wire::dispatch_observing_commit(&owner.store, request, |expected, note| {
                    if expected == 0 || note.deleted {
                        return;
                    }
                    if let Some(activity) = activity.as_deref_mut() {
                        if check_child().is_ok() {
                            record_edit(activity, record, note.id);
                        }
                    }
                })
            },
            |frame| write_frame(owner, channel, child, stopped, frame),
        )?;
    }
}

fn record_edit(
    snapshot: &mut AuthorizedProfileSnapshot,
    record: libnagi::launch::LaunchRecord,
    note: ObjectId,
) {
    let Some(time) = activity_time() else {
        return;
    };
    let edit = notes_activity_event(record, note, time);
    // The Notes commit has returned and released its C1 effect. Enter the
    // same Session for Activity separately and never retry an uncertain write.
    let _ = snapshot.with_storage(|key, storage| activity_snapshot::append(key, storage, edit));
}

fn activity_time() -> Option<nagi_history::activity::Timestamp> {
    let time = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?;
    nagi_history::activity::Timestamp::new(i64::try_from(time.as_secs()).ok()?, time.subsec_nanos())
        .ok()
}

fn notes_activity_event(
    record: libnagi::launch::LaunchRecord,
    note: ObjectId,
    time: nagi_history::activity::Timestamp,
) -> nagi_history::activity_notes_snapshot::NotesEdit {
    nagi_history::activity_notes_snapshot::NotesEdit {
        actor: nagi_history::activity::ActorId(record.app_id.0),
        app_session: record.app_session_id,
        node: record.node_id,
        note,
        time,
    }
}

fn dispatch_and_reply(
    request: wire::Request,
    initialized: &mut bool,
    revalidate: impl FnMut() -> io::Result<()>,
    initialize: impl FnOnce() -> Result<(), StoreError>,
    dispatch: impl FnOnce(wire::Request) -> wire::Reply,
    write_frame: impl FnOnce(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let reply = wire::dispatch_after_owner_revalidation(
        request,
        initialized,
        revalidate,
        initialize,
        dispatch,
    )?;
    let frame = wire::encode_reply_frame_or_unavailable(&reply)?;
    write_frame(&frame)
}

fn revalidate_request_owner(
    owner: &NotesOwner,
    channel: &UnixStream,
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
                child_is_live(child)?;
                peer_is_open(channel)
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
                    write_reply_chunk(channel, &frame[sent..end])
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

fn write_reply_chunk(channel: &UnixStream, bytes: &[u8]) -> io::Result<usize> {
    // The peer may half-close while Session revalidation is doing storage I/O.
    peer_is_open(channel)?;
    (&*channel).write(bytes)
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

const CHANNEL_STOP_EVENTS: i16 = libc::POLLRDHUP | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;

fn peer_is_open(channel: &UnixStream) -> io::Result<()> {
    let mut fd = libc::pollfd {
        fd: channel.as_raw_fd(),
        events: libc::POLLRDHUP,
        revents: 0,
    };
    // SAFETY: poll borrows one writable slot and the socket stays open.
    if unsafe { libc::poll(&mut fd, 1, 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if fd.revents & CHANNEL_STOP_EVENTS != 0 {
        return Err(io::Error::from(io::ErrorKind::BrokenPipe));
    }
    Ok(())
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
            events: event | libc::POLLRDHUP,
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
    if descriptors[0].revents & CHANNEL_STOP_EVENTS != 0 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_notes::{InMemoryNoteStore, NoteDocument, NoteStore, Timestamp};
    use std::net::Shutdown;

    struct FixtureNotesAccess(
        std::sync::Mutex<nagi_profile_volume_notes_owner::ProfileSnapshotStorage>,
    );

    impl NotesObjectAccess for FixtureNotesAccess {
        fn with_notes_object<R>(
            &self,
            operation: impl FnOnce(&mut dyn NotesObjectIo) -> Result<R, StoreError>,
        ) -> Result<R, StoreError> {
            self.0
                .lock()
                .unwrap()
                .with_active_snapshot(|key, storage| {
                    operation(&mut C1NotesObjectIo {
                        key,
                        storage,
                        read_revision: None,
                    })
                })
                .map_err(|_| StoreError::SessionGateRejected)?
        }
    }

    #[test]
    fn context_execution_ids_cannot_be_reused_or_wrap() {
        let next = AtomicU64::new(1);
        assert_eq!(next_context_execution(&next), Some(ExecutionInstanceId(1)));
        assert_eq!(next_context_execution(&next), Some(ExecutionInstanceId(2)));

        let exhausted = AtomicU64::new(u64::MAX);
        assert_eq!(next_context_execution(&exhausted), None);
        assert_eq!(next_context_execution(&exhausted), None);
    }

    #[test]
    #[ignore = "requires root on Linux to provision a synthetic profile volume"]
    fn notes_autosave_owner_failure_preserves_revisions_and_references() {
        use nagi_notes::{Block, BlockKind, NotesApp, SaveStatus};
        use nagi_profile_volume_notes_owner::{ProfileSnapshotStorage, ProfileVolumeAppOwner};
        use rustix::fs::{statx, AtFlags, StatxFlags};
        use std::fs::{self, DirBuilder, File};
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        use std::path::PathBuf;

        struct TestDirectory(PathBuf);
        impl Drop for TestDirectory {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let path =
            std::env::temp_dir().join(format!("nagi-notes-autosave-owner-{}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        let directory = TestDirectory(path);
        let root = File::open(&directory.0).unwrap();
        assert_eq!(root.metadata().unwrap().uid(), 0, "run as root");
        let mount_id = statx(&root, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
            .unwrap()
            .stx_mnt_id;
        assert_ne!(mount_id, 0);

        let open_owner = || {
            let mut owner = ProfileVolumeAppOwner::pending();
            owner
                .attach_linux_profile(
                    &root,
                    mount_id,
                    &[0x42; 32],
                    nagi_model::UserId(3),
                    "profile_fixture",
                    "principal_fixture",
                )
                .unwrap();
            owner
        };
        let mut owner = open_owner();
        let bundle = owner.issue_bundle().unwrap();
        let object_id = bundle.notes_object_id();
        bundle
            .with_notes_object(NOTES_OBJECT_BUDGET, |mut object| {
                let empty = nagi_notes::empty_profile_notes_object();
                object.initialize(&empty, |bytes| {
                    assert_eq!(bytes, empty);
                    Ok(())
                })
            })
            .unwrap()
            .unwrap();
        let open_store = |owner: &ProfileVolumeAppOwner| {
            let bundle = owner.issue_bundle().unwrap();
            assert_eq!(bundle.notes_object_id(), object_id);
            Arc::new(ProfileNotesObjectStore::new(FixtureNotesAccess(
                std::sync::Mutex::new(ProfileSnapshotStorage::open_notes(bundle).unwrap()),
            )))
        };
        let store = open_store(&owner);
        let app = NotesApp::new(store.clone());
        let session = app.create_note("saved title").unwrap();
        let reference = BlockKind::FileReference {
            label: "synthetic reference".to_owned(),
            object_id: ObjectId(0x42),
        };
        session
            .append_block(Block::new(app.new_block_id(), reference.clone()))
            .unwrap();
        let first = session.flush().unwrap();
        session.set_title("second title").unwrap();
        let second = session.flush().unwrap();
        assert_eq!((first.revision, second.revision), (1, 2));
        drop(bundle);

        owner.revoke().unwrap();
        session.set_title("unsaved draft").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let failure = loop {
            let status = session.status();
            if let SaveStatus::Failed(error) = status {
                break error;
            }
            assert!(
                Instant::now() < deadline,
                "autosave did not fail: {status:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(failure.source, StoreError::SessionGateRejected);
        assert!(session.is_dirty());
        assert_eq!(session.note().title, "unsaved draft");
        assert_eq!(session.note().revision, second.revision);
        drop(session);
        drop(app);
        drop(store);
        drop(owner);

        let owner = open_owner();
        let persisted = open_store(&owner);
        let (client, mut peer) = UnixStream::pair().unwrap();
        let worker_store = persisted.clone();
        let worker = std::thread::spawn(move || {
            while let Ok(request) = wire::read_request(&mut peer) {
                let reply = wire::dispatch(&*worker_store, request);
                wire::write_reply(&mut peer, &reply).unwrap();
            }
        });
        let store = Arc::new(wire::OwnerChannelNoteStore::new(client).unwrap());
        let app = NotesApp::new(store.clone());
        assert_eq!(store.load(first.id).unwrap(), Some(second.clone()));
        assert_eq!(
            store.load_revision(first.id, 1).unwrap(),
            Some(first.clone())
        );
        assert_eq!(store.load_revision(first.id, 3).unwrap(), None);
        let restored = app.restore_revision(first.id, 1).unwrap();
        assert_eq!(restored.revision, 3);
        assert_eq!(restored.title, first.title);
        assert_eq!(restored.blocks[0].kind, reference);
        assert_eq!(
            store.load_revision(first.id, 2).unwrap(),
            Some(second.clone())
        );
        let copy = app.restore_as_copy(first.id, 1).unwrap();
        assert_ne!(copy.id, first.id);
        assert_ne!(copy.blocks[0].id, first.blocks[0].id);
        assert_eq!(copy.blocks[0].kind, reference);
        drop(app);
        drop(store);
        worker.join().unwrap();
        drop(persisted);
        drop(owner);

        let owner = open_owner();
        let reopened = open_store(&owner);
        assert_eq!(reopened.load(first.id).unwrap(), Some(restored));
        assert_eq!(reopened.load_revision(first.id, 1).unwrap(), Some(first));
        assert_eq!(reopened.load_revision(second.id, 2).unwrap(), Some(second));
        assert_eq!(reopened.load(copy.id).unwrap(), Some(copy));
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ReplyBoundary {
        BeforeDispatch,
        AfterDispatch,
        Open,
    }

    fn check_first_commit_reply_boundary(boundary: ReplyBoundary) {
        let (mut owner, child) = UnixStream::pair().unwrap();
        owner.set_read_timeout(Some(TRANSFER_BUDGET)).unwrap();
        child.set_read_timeout(Some(TRANSFER_BUDGET)).unwrap();
        let child_control = child.try_clone().unwrap();
        let note_id = ObjectId(12);
        let client = std::thread::spawn(move || {
            let client = wire::OwnerChannelNoteStore::new(child).unwrap();
            let note = NoteDocument::new(note_id, "Synthetic note".to_owned(), Timestamp(1));
            client.commit(&note, 0)
        });
        let request = wire::read_request(&mut owner).unwrap();
        assert!(matches!(
            request,
            wire::Request::Commit {
                expected_revision: 0,
                ..
            }
        ));
        let store = InMemoryNoteStore::new();

        if boundary == ReplyBoundary::BeforeDispatch {
            child_control.shutdown(Shutdown::Write).unwrap();
        }
        let mut initialized = true; // The worker has already handled the initial List.
        let mut dispatches = 0;
        let mut reply_attempts = 0;
        let result = dispatch_and_reply(
            request,
            &mut initialized,
            || peer_is_open(&owner),
            || panic!("the initialized worker must not reinitialize"),
            |request| {
                dispatches += 1;
                let reply = wire::dispatch(&store, request);
                assert!(matches!(reply, wire::Reply::Committed { .. }));
                if boundary == ReplyBoundary::AfterDispatch {
                    child_control.shutdown(Shutdown::Write).unwrap();
                }
                reply
            },
            |frame| {
                reply_attempts += 1;
                assert_eq!(write_reply_chunk(&owner, frame)?, frame.len());
                Ok(())
            },
        );
        drop(owner);

        let persisted = store.load_revision(note_id, 1).unwrap();
        let response = client.join().unwrap();
        match boundary {
            ReplyBoundary::BeforeDispatch => {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
                assert_eq!((dispatches, reply_attempts), (0, 0));
                assert_eq!(persisted, None);
                assert_eq!(response, Err(StoreError::OutcomeUnknown));
            }
            ReplyBoundary::AfterDispatch => {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
                assert_eq!((dispatches, reply_attempts), (1, 1));
                assert_eq!(persisted.unwrap().title, "Synthetic note");
                assert_eq!(response, Err(StoreError::OutcomeUnknown));
            }
            ReplyBoundary::Open => {
                result.unwrap();
                assert_eq!((dispatches, reply_attempts), (1, 1));
                let committed = response.unwrap();
                assert_eq!(committed.revision, 1);
                assert_eq!(persisted, Some(committed));
            }
        }
    }

    #[test]
    fn notes_commit_distinguishes_dispatch_and_reply_outcomes() {
        check_first_commit_reply_boundary(ReplyBoundary::BeforeDispatch);
        check_first_commit_reply_boundary(ReplyBoundary::AfterDispatch);
        check_first_commit_reply_boundary(ReplyBoundary::Open);
    }

    #[test]
    fn half_closed_notes_peer_cannot_dispatch_buffered_requests() {
        let (owner, mut child) = UnixStream::pair().unwrap();
        child.write_all(b"buffered Notes request").unwrap();
        peer_is_open(&owner).unwrap();
        assert_eq!(write_reply_chunk(&owner, b"live reply").unwrap(), 10);
        let mut reply = [0; 10];
        child.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"live reply");

        // The peer was open at the earlier readiness check and remains
        // able to receive bytes after closing its own write direction.
        child.shutdown(Shutdown::Write).unwrap();
        assert_eq!(
            peer_is_open(&owner).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert_eq!(
            write_reply_chunk(&owner, b"late reply").unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        child.set_nonblocking(true).unwrap();
        assert_eq!(
            child.read(&mut reply).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}
