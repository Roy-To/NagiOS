//! PID 1 side of the Files-only channel handed to one exact C3 child.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
use std::time::{Duration, Instant};

use libnagi::launch::LaunchRecord;
use nagi_files::{
    owner_channel::{self as wire, Reply, Request},
    Actor, CapabilityAuthorizer, CapabilityRequest, CapabilityRight, DurableResourceId, FilesError,
    FilesErrorKind, FilesSearchProvider, FilesService, FilesystemProvider, Location,
    OwnerScopedSandboxProvider, PermissionDecision, ResourceId,
};
use nagi_init_spawn_contract::SpawnedProcessPidfd;
use nagi_profile_volume_notes_owner::FilesRootScope;

use super::super::files_app::LinuxUserFilesAuthorizer;
use super::super::linux_task24_endpoint_launch::RetainedLoginChild;
use crate::profile_volume_notes_owner::{AuthorizedAppStorageSessionGuard, AuthorizedFilesRoot};

#[path = "linux_release_files_index.rs"]
mod index;

const POLL_SLICE: Duration = Duration::from_millis(25);
const TRANSFER_BUDGET: Duration = Duration::from_secs(2);
const INDEX_REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const INDEX_HINT_BUDGET: Duration = Duration::from_millis(25);

struct SearchIndexRefresh {
    dirty: bool,
    last_attempt: Option<Instant>,
}

impl SearchIndexRefresh {
    fn note_mutation(&mut self, reply: &Reply) {
        self.dirty |= matches!(
            reply,
            Reply::Changed { .. }
                | Reply::Trashed { .. }
                | Reply::PermanentlyDeleted
                | Reply::ReconciliationRequired
        );
    }

    fn start_after_search(&mut self, reply: &Reply, eligible: bool, now: Instant) -> bool {
        if !eligible
            || !matches!(reply, Reply::SearchResults { .. })
            || !self.dirty
            || self
                .last_attempt
                .is_some_and(|last| now.duration_since(last) < INDEX_REFRESH_INTERVAL)
        {
            return false;
        }
        self.last_attempt = Some(now);
        true
    }
    fn finish(&mut self, result: &io::Result<()>) {
        self.dirty = result.as_ref().err().is_some_and(|error| {
            matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted | io::ErrorKind::TimedOut
            )
        });
    }
}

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
        login: &RetainedLoginChild,
        surface_live: impl FnOnce() -> bool,
    ) -> io::Result<()> {
        session
            .with_live_session_effect(|| {
                crate::supervisor::commit_files_search_consent(login.record(), &self.record, || {
                    login.pidfd_is_live() && surface_live() && self.state.allow_once()
                })
                .map_err(|_| revoked())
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

pub(super) struct DeletePrompt {
    pub(super) label: String,
    pub(super) deadline: Instant,
    pub(super) answer: mpsc::SyncSender<bool>,
}

#[derive(Clone, Default)]
struct FilesBrokerAuthorizer(Rc<RefCell<Option<Location>>>);

impl CapabilityAuthorizer for FilesBrokerAuthorizer {
    fn decide(&self, request: &CapabilityRequest) -> PermissionDecision {
        if request.right == CapabilityRight::PermanentDelete
            && self.0.borrow().as_ref() == Some(&request.location)
        {
            return PermissionDecision::Allow;
        }
        LinuxUserFilesAuthorizer.decide(request)
    }
}

impl FilesBrokerAuthorizer {
    fn for_target<T>(&self, target: &Location, action: impl FnOnce() -> T) -> T {
        self.0.replace(Some(target.clone()));
        let result = action();
        self.0.replace(None);
        result
    }
}

pub(super) fn start(
    root: AuthorizedFilesRoot,
    channel: UnixStream,
    child: SpawnedProcessPidfd,
    consent: Arc<SearchConsent>,
    delete_prompts: mpsc::SyncSender<DeletePrompt>,
) -> Result<FilesBroker, Arc<AuthorizedFilesRoot>> {
    FilesBroker::start(root, channel, move |root, channel, stopped| {
        let _ = serve(root, channel, &child, stopped, &consent, &delete_prompts);
    })
}

fn serve(
    root: &AuthorizedFilesRoot,
    channel: &UnixStream,
    child: &SpawnedProcessPidfd,
    stopped: &AtomicBool,
    consent: &SearchConsent,
    delete_prompts: &mpsc::SyncSender<DeletePrompt>,
) -> io::Result<()> {
    let session = root.broker_session_guard();
    let authorizer = FilesBrokerAuthorizer::default();
    let mut service = FilesService::new(
        OwnerScopedSandboxProvider::new(root.owner_only_scope()),
        authorizer.clone(),
    );
    let mut index_refresh = SearchIndexRefresh {
        dirty: true,
        last_attempt: None,
    };
    let mut index_hints: Option<BTreeMap<Location, DurableResourceId>> = None;
    let mut last_index_hint_attempt = None;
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
        let mut searchable_query = false;
        let reply = wire::complete_request(request, check_child, |request| match request {
            Request::Search { query } => {
                let deadline = Instant::now() + TRANSFER_BUDGET;
                searchable_query = query.len() <= wire::MAX_SEARCH_QUERY_BYTES
                    && query.chars().any(|character| !character.is_whitespace());
                wire::dispatch_search_with_index_hints(
                    &mut service,
                    &query,
                    &|location| {
                        index_hints
                            .as_ref()
                            .and_then(|hints| hints.get(location))
                            .copied()
                    },
                    &mut || {
                        if Instant::now() >= deadline {
                            return Err(io::Error::from(io::ErrorKind::TimedOut));
                        }
                        check_listing()?;
                        consent.request_if_needed()
                    },
                )
            }
            Request::RequestPermanentDelete { trash_id } => {
                let check_live = || {
                    check_child()?;
                    channel_is_live(channel)?;
                    crate::supervisor::authorize_launch_and_commit(&consent.record, &[], || {
                        Ok::<_, io::Error>(())
                    })
                    .map_err(|_| revoked())
                };
                let mut admission = crate::supervisor::FilesDeleteAdmission::new(consent.record);
                let reply = confirm_delete(
                    &mut service,
                    &authorizer,
                    &trash_id,
                    delete_prompts,
                    || {
                        check_live()?;
                        session
                            .as_app_session()
                            .with_live_session_effect(|| ())
                            .map_err(|_| revoked())
                    },
                    // The provider invokes this inside the C1 scope, just
                    // before its first unlink. Supervisor serializes admission
                    // with launch retirement, without holding its lock for I/O.
                    |deadline| {
                        admission
                            .start(|| {
                                if Instant::now() >= deadline {
                                    return Err(io::ErrorKind::TimedOut.into());
                                }
                                check_child()?;
                                channel_is_live(channel)
                            })
                            .map_err(|_| revoked())
                    },
                );
                match reply {
                    Reply::PermanentlyDeleted | Reply::ReconciliationRequired => {
                        admission.finish(reply).unwrap_or(Reply::Rejected)
                    }
                    _ => reply,
                }
            }
            operation => wire::dispatch_with_check(&mut service, operation, &mut check_listing),
        })?;
        index_refresh.note_mutation(&reply);
        let search_results = matches!(&reply, Reply::SearchResults { .. });
        let encoded = wire::encode_message(&reply, wire::MAX_REPLY);
        let eligible_search = searchable_query && encoded.is_ok();
        let frame = encoded.or_else(|_| wire::encode_message(&Reply::Rejected, wire::MAX_REPLY))?;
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
        if eligible_search && search_results && index_hints.is_none() {
            // Load optional hints only after the existing reply is sent.
            // Skipped or discarded reads leave the hint cache unloaded.
            let pending = || channel_has_input(channel).unwrap_or(true);
            let load = || {
                let owner = root.owner_only_scope();
                let read = session.as_app_session().with_live_session_effect(|| {
                    check_child()?;
                    channel_is_live(channel)?;
                    consent.with_declarations(|| consent.allowed())?;
                    owner
                        .with_files_root(|view| {
                            index::read_search_hints(
                                &view,
                                consent.record.app_id,
                                consent.record.app_session_id,
                            )
                        })
                        .map_err(|_| revoked())?
                });
                read.ok().and_then(Result::ok)
            };
            index_hints =
                load_idle_search_hints(&mut last_index_hint_attempt, pending, Instant::now, load);
        }
        if eligible_search
            && !channel_has_input(channel).unwrap_or(true)
            && index_refresh.start_after_search(&reply, eligible_search, Instant::now())
        {
            // Keep the reply independent of index maintenance. Mutations
            // coalesce until a later authorized search, even when it has no hits.
            let deadline = Instant::now() + TRANSFER_BUDGET;
            let check_connection = || {
                if Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                check_child()?;
                index_channel_is_idle(channel)
            };
            let check_active = || {
                check_connection()?;
                consent.with_declarations(|| consent.allowed())
            };
            let publish = |replace: &mut dyn FnMut() -> io::Result<()>| {
                // Slot I/O and sync run outside the launch registry lock.
                // Only the final atomic rename is ordered with retirement.
                consent.with_declarations(|| {
                    check_connection()?;
                    consent.allowed()?;
                    replace()
                })
            };
            let result = refresh_search_index(root, check_active, publish).map(|hints| {
                index_hints = Some(hints);
            });
            index_refresh.finish(&result);
        }
    }
}

fn load_idle_search_hints<T>(
    last_attempt: &mut Option<Instant>,
    input_pending: impl Fn() -> bool,
    now: impl Fn() -> Instant,
    load: impl FnOnce() -> Option<T>,
) -> Option<T> {
    if input_pending() {
        return None;
    }
    let started = now();
    if last_attempt.is_some_and(|last| started.duration_since(last) < INDEX_REFRESH_INTERVAL) {
        return None;
    }
    *last_attempt = Some(started);
    let deadline = started + INDEX_HINT_BUDGET;
    let hints = load()?;
    (now() < deadline && !input_pending()).then_some(hints)
}

fn refresh_search_index(
    root: &AuthorizedFilesRoot,
    check_active: impl Fn() -> io::Result<()>,
    publish: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
) -> io::Result<BTreeMap<Location, DurableResourceId>> {
    let owner = root.owner_only_scope();
    let session = root.broker_session_guard();
    let session = session.as_app_session();
    let baseline = session
        .with_live_session_effect(|| {
            check_active()?;
            owner
                .with_files_root(|view| index::read_index_baseline(&view))
                .map_err(|_| revoked())?
        })
        .map_err(|_| revoked())??;

    // The provider takes the C1 gate itself for every capture operation.
    let mut service = FilesService::new(
        OwnerScopedSandboxProvider::new(root.owner_only_scope()),
        LinuxUserFilesAuthorizer,
    );
    let mut stopped = None;
    let inventory = FilesSearchProvider::default().capture_durable_index(
        &mut service,
        index::MAX_INDEX_ENTRIES,
        &mut || {
            check_active().map_err(|error| {
                stopped = Some(error);
                FilesError::new(FilesErrorKind::ProviderUnavailable)
            })
        },
    );
    let inventory = inventory.map_err(|error| {
        stopped.unwrap_or_else(|| match error.kind {
            FilesErrorKind::Conflict | FilesErrorKind::NotFound | FilesErrorKind::NotDirectory => {
                io::Error::new(io::ErrorKind::WouldBlock, error)
            }
            _ => io::Error::other(error),
        })
    })?;
    let records = index::inventory_records(inventory)?;
    let hints = index::search_hints_from_inventory(&records);
    session
        .with_live_session_effect(|| {
            check_active()?;
            owner
                .with_files_root(|view| {
                    index::commit_index_records(&view, &baseline, records, publish)
                })
                .map_err(|_| revoked())?
        })
        .map_err(|_| revoked())??;
    // A successful commit also covers an identical verified generation.
    // Reuse its in-memory projection without reopening the index.
    Ok(hints)
}

fn confirm_delete<P: FilesystemProvider>(
    service: &mut FilesService<P, FilesBrokerAuthorizer>,
    authorizer: &FilesBrokerAuthorizer,
    trash_id: &str,
    prompts: &mpsc::SyncSender<DeletePrompt>,
    wait_live: impl Fn() -> io::Result<()>,
    commit_live: impl FnOnce(Instant) -> io::Result<()>,
) -> Reply {
    let Ok(raw_id) = u128::from_str_radix(trash_id, 16) else {
        return Reply::Rejected;
    };
    if trash_id.len() != 32 {
        return Reply::Rejected;
    }
    let id = ResourceId(raw_id);
    let Ok(entries) = service.list_trash() else {
        return Reply::Rejected;
    };
    let Some(target) = entries.into_iter().find(|entry| entry.id == id) else {
        return Reply::Rejected;
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let (answer, response) = mpsc::sync_channel(1);
    let label = target.original_location.as_str().to_owned();
    let prompt = DeletePrompt {
        label,
        deadline,
        answer,
    };
    if prompts.try_send(prompt).is_err() {
        return Reply::Rejected;
    }

    loop {
        if Instant::now() >= deadline || wait_live().is_err() {
            return Reply::Rejected;
        }
        match response.recv_timeout(POLL_SLICE) {
            Ok(true) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => return Reply::Rejected,
        }
    }

    // Resolve the selected trash item again before producing the one-use
    // service challenge. Only the trusted answer reaches this branch.
    let Ok(current) = service.list_trash() else {
        return Reply::Rejected;
    };
    if !current.contains(&target) {
        return Reply::Rejected;
    }
    let location = &target.original_location;
    let result = authorizer.for_target(location, || {
        let challenge = service.request_permanent_delete(id)?;
        service.confirm_permanent_delete_with_check(challenge, Actor::User, || {
            if commit_live(deadline).is_err() {
                return Err(FilesError::new(FilesErrorKind::InvalidConfirmation));
            }
            Ok(())
        })
    });
    match result {
        Ok(_) => Reply::PermanentlyDeleted,
        Err(error) if error.kind == FilesErrorKind::PartialFailure => Reply::ReconciliationRequired,
        Err(_) => Reply::Rejected,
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
    channel_has_input(channel).map(|_| ())
}

fn index_channel_is_idle(channel: &UnixStream) -> io::Result<()> {
    if channel_has_input(channel)? {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    Ok(())
}

fn channel_has_input(channel: &UnixStream) -> io::Result<bool> {
    let mut fd = libc::pollfd {
        fd: channel.as_raw_fd(),
        events: libc::POLLIN,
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
    Ok(fd.revents & libc::POLLIN != 0)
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
    use nagi_files::InMemoryProvider;

    #[test]
    fn files_index_refresh_coalesces_mutations_and_ignores_failed_changes() {
        let mut refresh = SearchIndexRefresh {
            dirty: true,
            last_attempt: None,
        };
        let now = Instant::now();
        let empty = Reply::SearchResults {
            entries: Vec::new(),
        };
        assert!(!refresh.start_after_search(&empty, false, now));
        assert!(!refresh.start_after_search(&Reply::Rejected, true, now));
        assert!(refresh.start_after_search(&empty, true, now));
        refresh.finish(&Ok(()));

        refresh.note_mutation(&Reply::Conflict);
        refresh.note_mutation(&Reply::Rejected);
        assert!(!refresh.start_after_search(&empty, true, now + INDEX_REFRESH_INTERVAL));

        refresh.note_mutation(&Reply::Trashed { id: "trash".into() });
        refresh.note_mutation(&Reply::ReconciliationRequired);
        assert!(!refresh.start_after_search(&empty, true, now + INDEX_REFRESH_INTERVAL / 2));
        assert!(refresh.start_after_search(&empty, true, now + INDEX_REFRESH_INTERVAL));
        refresh.finish(&Ok(()));
        assert!(!refresh.start_after_search(&empty, true, now + INDEX_REFRESH_INTERVAL * 2));
    }

    #[test]
    fn files_index_refresh_retries_busy_storage_without_repeating_denied_work() {
        let mut refresh = SearchIndexRefresh {
            dirty: true,
            last_attempt: None,
        };
        let now = Instant::now();
        let search = Reply::SearchResults {
            entries: Vec::new(),
        };
        assert!(refresh.start_after_search(&search, true, now));

        refresh.finish(&Err(io::ErrorKind::WouldBlock.into()));
        assert!(!refresh.start_after_search(&search, true, now + INDEX_REFRESH_INTERVAL / 2));
        assert!(!refresh.start_after_search(&Reply::Rejected, true, now + INDEX_REFRESH_INTERVAL));
        assert!(refresh.start_after_search(&search, true, now + INDEX_REFRESH_INTERVAL));

        refresh.finish(&Ok(()));
        assert!(!refresh.start_after_search(&search, true, now + INDEX_REFRESH_INTERVAL * 2));

        refresh.note_mutation(&Reply::Trashed { id: "trash".into() });
        assert!(refresh.start_after_search(&search, true, now + INDEX_REFRESH_INTERVAL * 2));
        refresh.finish(&Err(io::ErrorKind::PermissionDenied.into()));
        assert!(!refresh.start_after_search(&search, true, now + INDEX_REFRESH_INTERVAL * 3));
    }

    #[test]
    fn files_index_hints_yield_to_queued_input_and_discard_late_reads() {
        use std::cell::Cell;

        let start = Instant::now();
        let time = Cell::new(start);
        let pending = Cell::new(true);
        let attempts = Cell::new(0);
        let mut last_attempt = None;
        let mut read = |load: &dyn Fn() -> Option<u32>| {
            load_idle_search_hints(
                &mut last_attempt,
                || pending.get(),
                || time.get(),
                || {
                    attempts.set(attempts.get() + 1);
                    load()
                },
            )
        };

        assert_eq!(read(&|| Some(42)), None);
        assert_eq!(attempts.get(), 0);

        pending.set(false);
        assert_eq!(
            read(&|| {
                time.set(start + INDEX_HINT_BUDGET);
                Some(42)
            }),
            None,
        );
        assert_eq!(read(&|| Some(42)), None);
        assert_eq!(attempts.get(), 1);

        time.set(start + INDEX_REFRESH_INTERVAL);
        assert_eq!(
            read(&|| {
                pending.set(true);
                Some(42)
            }),
            None,
        );
        assert_eq!(attempts.get(), 2);

        pending.set(false);
        time.set(start + INDEX_REFRESH_INTERVAL * 2);
        assert_eq!(read(&|| Some(42)), Some(42));
        assert_eq!(attempts.get(), 3);
    }

    #[test]
    fn files_index_capture_yields_to_a_queued_list_request() {
        let (channel, mut peer) = UnixStream::pair().unwrap();
        let request = Request::List {
            directory: String::new(),
            trash: false,
            after: None,
            before: None,
        };
        let frame = wire::encode_message(&request, wire::MAX_REQUEST).unwrap();
        let mut provider = InMemoryProvider::new();
        provider
            .insert_file(&Location::parse("report").unwrap(), b"fixture body")
            .unwrap();
        let mut service = FilesService::new(provider, LinuxUserFilesAuthorizer);
        let mut checks = 0;
        let mut deferred = None;
        let result = FilesSearchProvider::default().capture_durable_index(
            &mut service,
            index::MAX_INDEX_ENTRIES,
            &mut || {
                checks += 1;
                if checks == 3 {
                    // The inventory has begun visiting the root directory.
                    peer.write_all(&frame).unwrap();
                }
                index_channel_is_idle(&channel).map_err(|error| {
                    deferred = Some(error.kind());
                    FilesError::new(FilesErrorKind::ProviderUnavailable)
                })
            },
        );
        assert!(result.is_err());
        assert_eq!(deferred, Some(io::ErrorKind::WouldBlock));

        let request = wire::read_message(&channel, wire::MAX_REQUEST).unwrap();
        let reply = wire::dispatch_with_check(&mut service, request, &mut || Ok(()));
        assert!(matches!(reply, Reply::Listed { entries, .. } if entries.len() == 1));
        index_channel_is_idle(&channel).unwrap();
    }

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

    #[test]
    fn permanent_delete_requires_the_trusted_answer_and_live_commit() {
        for (answer, live, deleted) in [
            (false, true, false),
            (true, false, false),
            (true, true, true),
        ] {
            let authorizer = FilesBrokerAuthorizer::default();
            let mut provider = InMemoryProvider::new();
            let target = provider
                .insert_file(&Location::parse("retain.txt").unwrap(), b"test content")
                .unwrap();
            let mut service = FilesService::new(provider, authorizer.clone());
            let (trash, _) = service.trash(&target, Actor::User).unwrap();
            let (prompt_tx, prompt_rx) = mpsc::sync_channel(1);
            let response = std::thread::spawn(move || {
                let prompt: DeletePrompt = prompt_rx.recv_timeout(Duration::from_secs(1)).unwrap();
                assert_eq!(prompt.label, "retain.txt");
                prompt.answer.send(answer).unwrap();
            });
            let reply = confirm_delete(
                &mut service,
                &authorizer,
                &trash.id.to_string(),
                &prompt_tx,
                || Ok(()),
                |_| if live { Ok(()) } else { Err(revoked()) },
            );
            response.join().unwrap();
            assert_eq!(deleted, matches!(reply, Reply::PermanentlyDeleted));
            let remaining = service.list_trash().unwrap();
            if deleted {
                assert!(remaining.is_empty());
            } else {
                assert_eq!(remaining, vec![trash]);
            }
            assert_eq!(
                authorizer.decide(&CapabilityRequest {
                    right: CapabilityRight::PermanentDelete,
                    location: Location::parse("retain.txt").unwrap(),
                }),
                PermissionDecision::Deny
            );
        }
    }
}
