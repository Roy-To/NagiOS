//! PID 1 answers one admitted Home child on its owner channel.
//!
//! Home may ask for the apps it can show and for one of them to be opened. This
//! worker answers the first from a copy made when Home was started. For the
//! second, the launch thread checks the app and holds the choice; this worker
//! only tells Home. Resource searches use an independently bounded worker.
//!
//! The design is `docs/architecture/home-launch-0.2-design.md`.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use libnagi::launch::{GrantCheck, LaunchRecord};
use nagi_home_owner_channel::{
    FoundItem, HomeApp, HomeOperation, HomeResult, LocalAiResult, OwnerEnd, SearchTarget,
};
use nagi_identity_session::SessionLeaseRevalidationHandle;
use nagi_init_spawn_contract::SpawnedProcessPidfd;
use nagi_model::AppId;

#[path = "linux_release_home_owner/choice.rs"]
pub(super) mod choice;
#[path = "linux_release_home_owner/consent.rs"]
pub(super) mod consent;
#[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
#[path = "linux_release_home_owner/denials.rs"]
pub(super) mod denials;
#[path = "linux_release_home_owner/grants.rs"]
pub(super) mod grants;
#[path = "linux_release_home_owner/launching.rs"]
pub(super) mod launching;
#[cfg(test)]
#[path = "linux_release_home_owner/tests.rs"]
mod tests;

#[cfg(nagi_dev_local_ai)]
use crate::linux_init::linux_local_ai_request::Requests;
#[cfg(nagi_dev_local_ai)]
use crate::linux_init::linux_mount_prerequisites::development_model::DevelopmentModelMount;

#[cfg(feature = "linux-notes-app")]
#[path = "linux_release_home_owner/notes_search.rs"]
mod notes_search;

#[cfg(feature = "linux-files-app")]
#[path = "linux_release_home_owner/files_search.rs"]
mod files_search;

use choice::{Choice, Destination, Verdict};

const POLL_SLICE: Duration = Duration::from_millis(25);
/// For a request that has begun to arrive.
const REQUEST_LIMIT: Duration = Duration::from_secs(2);
/// For the launch thread to check an app.
const CHECK_LIMIT: Duration = Duration::from_secs(1);
/// From the request, or from the end of that check, until the answer is written.
/// Home waits longer than both together.
const ANSWER_LIMIT: Duration = Duration::from_secs(1);
const RESOURCE_SEARCH_LIMIT: Duration = Duration::from_secs(2);

// A provider stuck on I/O occupies only its own slot. Another launch can
// continue to use the other provider without creating more stuck workers.
fn search_slot(target: SearchTarget) -> &'static AtomicBool {
    static FILES: AtomicBool = AtomicBool::new(false);
    static NOTES: AtomicBool = AtomicBool::new(false);
    match target {
        SearchTarget::Files => &FILES,
        SearchTarget::Notes => &NOTES,
    }
}

/// An owner-provided lookup using its current Session authorization.
type ResourceLookup = dyn Fn(&str, SearchTarget, &AtomicBool) -> ResourceResult + Send + Sync;

struct ResourceResult {
    items: Vec<FoundItem>,
    unavailable: Vec<SearchTarget>,
    #[cfg(feature = "linux-files-app")]
    files: Vec<nagi_files::DurableSearchRecord>,
}

impl ResourceResult {
    fn unavailable(targets: &[SearchTarget]) -> Self {
        Self {
            items: Vec::new(),
            unavailable: targets.to_vec(),
            #[cfg(feature = "linux-files-app")]
            files: Vec::new(),
        }
    }

    fn add_provider(&mut self, target: SearchTarget, mut provider: Self) {
        if provider.unavailable.contains(&target) {
            return;
        }
        self.unavailable.retain(|requested| *requested != target);
        self.items.append(&mut provider.items);
        #[cfg(feature = "linux-files-app")]
        self.files.append(&mut provider.files);
    }

    #[cfg(not(feature = "linux-files-app"))]
    fn reply(self) -> HomeResult {
        HomeResult::Found {
            items: self.items,
            unavailable: self.unavailable,
        }
    }
}

struct SearchJob {
    target: SearchTarget,
    result: mpsc::Receiver<ResourceResult>,
    cancelled: Arc<AtomicBool>,
}

impl SearchJob {
    fn start(lookup: Arc<ResourceLookup>, text: String, target: SearchTarget) -> Option<Self> {
        let busy = search_slot(target);
        busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;

        struct SearchSlot(&'static AtomicBool);
        impl Drop for SearchSlot {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }

        let slot = SearchSlot(busy);
        let (sender, result) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&cancelled);
        std::thread::Builder::new()
            .name("nagi-home-resource-search".into())
            .spawn(move || {
                let _slot = slot;
                let response = lookup(&text, target, &cancel);
                if !cancel.load(Ordering::Acquire) {
                    let _ = sender.send(response);
                }
            })
            .ok()?;
        Some(Self {
            target,
            result,
            cancelled,
        })
    }
}

impl Drop for SearchJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

enum ResourceOutcome {
    Results(ResourceResult),
    Overtaken(HomeOperation),
}

/// Never listed: Home itself, and the login screen.
const NOT_LISTED: [&str; 2] = ["org.nagi.home", "org.nagi.login"];

pub(super) type HomeBroker<App> =
    super::worker::files::OwnerWorker<HomeOwner<App, Arc<SessionLeaseRevalidationHandle>>>;

pub(super) struct HomeOwner<App, Session> {
    /// `None` when the installed list could not be read.
    apps: Option<Vec<HomeApp>>,
    app_id: AppId,
    /// What the Supervisor says about this launch, asked for every request.
    grant: Box<dyn Fn(&[u8]) -> GrantCheck + Send + Sync>,
    choice: Arc<Choice<App>>,
    session: Session,
    resource_lookup: Option<Arc<ResourceLookup>>,
    #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
    consent: Arc<consent::SearchConsent>,
    #[cfg(feature = "linux-files-app")]
    files_search: Option<Arc<files_search::FilesSearch>>,
    #[cfg(feature = "linux-notes-app")]
    notes_search: Option<Arc<notes_search::NotesSearch>>,
    #[cfg(feature = "linux-notes-app")]
    activity: Option<super::notes_owner::HomeNotesActivity>,
}

pub(super) fn start<App: Clone + Send + 'static>(
    apps: Option<Vec<HomeApp>>,
    record: LaunchRecord,
    choice: Arc<Choice<App>>,
    session: Arc<SessionLeaseRevalidationHandle>,
    channel: UnixStream,
    child: SpawnedProcessPidfd,
    #[cfg(nagi_dev_local_ai)] development_model_mount: Option<Arc<DevelopmentModelMount>>,
    #[cfg(feature = "linux-notes-app")] activity: Option<super::notes_owner::HomeNotesActivity>,
    #[cfg(feature = "linux-notes-app")] notes: Option<super::notes_owner::HomeNotesSearch>,
    #[cfg(feature = "linux-files-app")] files: Option<
        crate::profile_volume_notes_owner::AuthorizedFilesRoot,
    >,
    #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))] consent: Arc<
        consent::SearchConsent,
    >,
    #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))] denials: Arc<
        denials::SavedDenials,
    >,
) -> Result<HomeBroker<App>, Arc<HomeOwner<App, Arc<SessionLeaseRevalidationHandle>>>> {
    #[cfg(feature = "linux-notes-app")]
    let notes_search = notes.map(|notes| {
        Arc::new(notes_search::NotesSearch::new(
            notes,
            record,
            Arc::clone(&session),
            Arc::clone(&consent),
            Arc::clone(&denials),
        ))
    });
    #[cfg(feature = "linux-files-app")]
    let files_search = files.map(|files| {
        Arc::new(files_search::FilesSearch::new(
            files,
            record,
            Arc::clone(&session),
            Arc::clone(&consent),
            Arc::clone(&denials),
        ))
    });
    #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
    let resource_lookup: Option<Arc<ResourceLookup>> = {
        #[cfg(feature = "linux-notes-app")]
        let notes = notes_search.clone();
        #[cfg(feature = "linux-files-app")]
        let files = files_search.clone();
        Some(Arc::new(move |text, target, cancelled| {
            let mut result = ResourceResult::unavailable(&[target]);
            match target {
                #[cfg(feature = "linux-notes-app")]
                SearchTarget::Notes => {
                    if let Some(notes) = &notes {
                        notes.lookup(text, cancelled, &mut result);
                    }
                }
                #[cfg(feature = "linux-files-app")]
                SearchTarget::Files => {
                    if let Some(files) = &files {
                        files.lookup(text, cancelled, &mut result);
                    }
                }
                #[allow(unreachable_patterns)]
                _ => {}
            }
            result
        }))
    };
    #[cfg(not(any(feature = "linux-notes-app", feature = "linux-files-app")))]
    let resource_lookup = None;
    HomeBroker::start(
        HomeOwner {
            apps,
            app_id: record.app_id,
            grant: Box::new(move |capability| {
                crate::supervisor::check_grant(record.app_id, record.app_session_id, capability)
            }),
            choice,
            session,
            resource_lookup,
            #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
            consent,
            #[cfg(feature = "linux-files-app")]
            files_search,
            #[cfg(feature = "linux-notes-app")]
            notes_search,
            #[cfg(feature = "linux-notes-app")]
            activity,
        },
        channel,
        move |owner, socket, stopped| {
            #[cfg(nagi_dev_local_ai)]
            let mut requests = development_model_mount.and_then(|mount| {
                Requests::start(Arc::clone(&owner.session), mount, record.app_session_id.0)
            });
            let _ = child.as_raw_fd().and_then(|child_fd| {
                serve(
                    owner,
                    socket,
                    child_fd,
                    stopped,
                    #[cfg(nagi_dev_local_ai)]
                    requests.as_mut(),
                )
            });
            // However the answering ended, a choice that Home was not told
            // about is gone.
            owner.choice.answering_ended();
        },
    )
}

/// The apps Home may show, from the installed ones as `(id, name)`. `startable`
/// must be the rule that the launch itself uses.
pub(super) fn listed_apps<'a>(
    installed: impl IntoIterator<Item = (&'a [u8], &'a [u8])>,
    startable: impl Fn(&str) -> bool,
) -> Vec<HomeApp> {
    installed
        .into_iter()
        .filter_map(|(id, name)| Some((std::str::from_utf8(id).ok()?, name)))
        .filter(|(id, _)| !NOT_LISTED.contains(id) && startable(id))
        .map(|(id, name)| HomeApp::from_manifest(id, name))
        .collect()
}

fn serve<App: Clone, Session: LiveSession>(
    owner: &HomeOwner<App, Session>,
    socket: &UnixStream,
    child_fd: i32,
    stopped: &AtomicBool,
    #[cfg(nagi_dev_local_ai)] mut requests: Option<&mut Requests>,
) -> io::Result<()> {
    let mut io = OwnerIo {
        socket,
        child_fd,
        stopped,
        session: &owner.session,
        deadline: Instant::now(),
        next_may_come: true,
    };
    let mut end = OwnerEnd::new();
    #[cfg(feature = "linux-notes-app")]
    let mut displayed = None;
    #[cfg(feature = "linux-files-app")]
    let mut files_selection = files_search::Selection::default();
    let mut overtaking = None;
    loop {
        io.check_owner()?;
        let operation = if let Some(operation) = overtaking.take() {
            operation
        } else {
            if !io.poll_socket(libc::POLLIN, POLL_SLICE)? {
                continue;
            }
            io.deadline = Instant::now() + REQUEST_LIMIT;
            io.next_may_come = true;
            end.receive(&mut io)?
        };
        io.next_may_come = matches!(operation, HomeOperation::Search { .. });
        io.deadline = Instant::now() + ANSWER_LIMIT;
        let result = match operation {
            HomeOperation::LocalAi(action) => {
                #[cfg(nagi_dev_local_ai)]
                if let Some(requests) = requests.as_deref_mut() {
                    let result = requests.handle(action, || {
                        io.check_child()?;
                        io.check_order()
                    })?;
                    let reply = HomeResult::LocalAi(result);
                    end.reply(&mut io, &reply)?;
                    if let HomeResult::LocalAi(result) = &reply {
                        requests.reply_written(result);
                    }
                    continue;
                }
                let _ = action;
                HomeResult::LocalAi(LocalAiResult::Unavailable)
            }
            HomeOperation::ListApps => owner.list(),
            HomeOperation::OpenApp { id } => {
                if owner.reply_to_open(&mut io, &mut end, Some(Destination::App(id)))? {
                    return Ok(());
                }
                continue;
            }
            HomeOperation::LatestActivity => {
                #[cfg(feature = "linux-notes-app")]
                {
                    let (reply, next_displayed) = owner.latest_activity();
                    end.reply(&mut io, &reply)?;
                    displayed = next_displayed;
                    continue;
                }
                #[cfg(not(feature = "linux-notes-app"))]
                HomeResult::ActivityUnavailable
            }
            HomeOperation::OpenActivity { event_id } => {
                #[cfg(feature = "linux-notes-app")]
                {
                    let target = displayed.take().and_then(|selection| {
                        if !owner.permits(grants::DISCOVER) || !owner.permits(grants::LAUNCH) {
                            return None;
                        }
                        owner
                            .activity
                            .as_ref()?
                            .resolve_selection(&selection, event_id)
                    });
                    if owner.reply_to_open(&mut io, &mut end, target.map(Destination::Note))? {
                        return Ok(());
                    }
                    continue;
                }
                #[cfg(not(feature = "linux-notes-app"))]
                {
                    let _ = event_id;
                    HomeResult::OpenRefused
                }
            }
            HomeOperation::OpenSearchObject { .. } => {
                let destination =
                    end.returned_resource_selection()
                        .and_then(|(target, id)| match target {
                            #[cfg(feature = "linux-notes-app")]
                            SearchTarget::Notes => {
                                owner.notes_search.as_ref()?.open(id).map(Destination::Note)
                            }
                            #[cfg(feature = "linux-files-app")]
                            SearchTarget::Files => {
                                let row = files_selection.take(id)?;
                                owner
                                    .files_search
                                    .as_ref()?
                                    .open(row)
                                    .map(Destination::FilesItem)
                            }
                            #[allow(unreachable_patterns)]
                            _ => None,
                        });
                if owner.reply_to_open(&mut io, &mut end, destination)? {
                    return Ok(());
                }
                continue;
            }
            HomeOperation::Search { text, targets } => {
                #[cfg(feature = "linux-files-app")]
                files_selection.start()?;
                match lookup_resources(
                    owner.resource_lookup.as_ref(),
                    text,
                    &targets,
                    &mut io,
                    &mut end,
                )? {
                    ResourceOutcome::Results(mut result) => {
                        // A refusal comes before these checks or after the reply.
                        #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
                        let _delivery = owner.consent.delivery();
                        #[cfg(feature = "linux-notes-app")]
                        if let Some(notes) = owner
                            .notes_search
                            .as_ref()
                            .filter(|_| targets.contains(&SearchTarget::Notes))
                        {
                            notes.check_reply(&mut result);
                        }
                        #[cfg(feature = "linux-files-app")]
                        if let Some(files) = owner
                            .files_search
                            .as_ref()
                            .filter(|_| targets.contains(&SearchTarget::Files))
                        {
                            files.check_reply(&mut result);
                        }
                        #[cfg(feature = "linux-files-app")]
                        let result = files_selection.reply(result);
                        #[cfg(not(feature = "linux-files-app"))]
                        let result = result.reply();
                        reply_resource_search(&mut end, &mut io, &result, &targets)?;
                    }
                    ResourceOutcome::Overtaken(operation) => overtaking = Some(operation),
                }
                continue;
            }
        };
        end.reply(&mut io, &result)?;
    }
}

fn unavailable_resource_search(targets: &[SearchTarget]) -> HomeResult {
    HomeResult::Found {
        items: Vec::new(),
        unavailable: targets.to_vec(),
    }
}

fn reply_resource_search(
    end: &mut OwnerEnd,
    writer: &mut impl Write,
    result: &HomeResult,
    targets: &[SearchTarget],
) -> io::Result<()> {
    match end.reply(writer, result) {
        // OwnerEnd rejected the provider's result without writing. Keep the
        // channel usable and report only that the requested sources failed.
        Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
            end.reply(writer, &unavailable_resource_search(targets))
        }
        outcome => outcome,
    }
}

fn lookup_resources<Session: LiveSession>(
    lookup: Option<&Arc<ResourceLookup>>,
    text: String,
    targets: &[SearchTarget],
    io: &mut OwnerIo<'_, Session>,
    end: &mut OwnerEnd,
) -> io::Result<ResourceOutcome> {
    let mut result = ResourceResult::unavailable(targets);
    let Some(lookup) = lookup else {
        return Ok(ResourceOutcome::Results(result));
    };
    let mut jobs: Vec<_> = targets
        .iter()
        .filter_map(|&target| SearchJob::start(Arc::clone(lookup), text.clone(), target))
        .collect();
    let until = Instant::now() + RESOURCE_SEARCH_LIMIT;
    while !jobs.is_empty() {
        io.check_owner()?;
        let remaining = until.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        if io.poll_socket(libc::POLLIN, POLL_SLICE.min(remaining))? {
            drop(jobs);
            io.deadline = Instant::now() + REQUEST_LIMIT;
            let next = end.receive(io)?;
            io.deadline = Instant::now() + ANSWER_LIMIT;
            end.supersede(io)?;
            return Ok(ResourceOutcome::Overtaken(next));
        }
        if Instant::now() >= until {
            break;
        }
        jobs.retain(|job| match job.result.try_recv() {
            Ok(provider) => {
                result.add_provider(job.target, provider);
                false
            }
            Err(mpsc::TryRecvError::Disconnected) => false,
            Err(mpsc::TryRecvError::Empty) => true,
        });
    }
    io.deadline = Instant::now() + ANSWER_LIMIT;
    Ok(ResourceOutcome::Results(result))
}

impl<App: Clone, Session: LiveSession> HomeOwner<App, Session> {
    /// Home learns only that it was refused; the reason stays in PID 1's log.
    fn permits(&self, capability: &[u8]) -> bool {
        let check = (self.grant)(capability);
        let permitted = grants::permitted(self.app_id, capability, check);
        if !permitted {
            eprintln!(
                "nagi-init: Home request refused: {} {check:?}",
                String::from_utf8_lossy(capability)
            );
        }
        permitted
    }

    fn list(&self) -> HomeResult {
        match &self.apps {
            Some(apps) if self.permits(grants::DISCOVER) => HomeResult::Apps { apps: apps.clone() },
            _ => HomeResult::AppsUnavailable,
        }
    }

    #[cfg(feature = "linux-notes-app")]
    fn latest_activity(
        &self,
    ) -> (
        HomeResult,
        Option<super::notes_owner::HomeActivitySelection>,
    ) {
        let activity = self
            .activity
            .as_ref()
            .filter(|_| self.permits(grants::DISCOVER));
        match activity.map(|activity| activity.latest_visible()) {
            Some(Ok(Some(selection))) => (
                HomeResult::LatestNotesEdit {
                    event_id: selection.event_id(),
                },
                Some(selection),
            ),
            Some(Ok(None)) => (HomeResult::NoActivity, None),
            _ => (HomeResult::ActivityUnavailable, None),
        }
    }

    fn reply_to_open(
        &self,
        io: &mut OwnerIo<'_, Session>,
        end: &mut OwnerEnd,
        destination: Option<Destination>,
    ) -> io::Result<bool> {
        let accepted = match destination {
            Some(destination) if self.permits(grants::LAUNCH) => {
                self.ask_to_open(io, destination)?
            }
            _ => false,
        };
        let reply_started = Instant::now();
        io.deadline = reply_started + ANSWER_LIMIT;
        if accepted {
            if !self.choice.begin_delivery(reply_started, ANSWER_LIMIT) {
                return Err(unavailable());
            }
            end.reply(io, &HomeResult::OpenAccepted)?;
            self.choice.answer_written(Instant::now());
        } else {
            end.reply(io, &HomeResult::OpenRefused)?;
        }
        Ok(accepted)
    }

    fn ask_to_open(&self, io: &OwnerIo<'_, Session>, destination: Destination) -> io::Result<bool> {
        io.check_owner()?;
        io.check_order()?;
        let deadline = Instant::now() + CHECK_LIMIT;
        let number = self.choice.ask(destination).ok_or_else(unavailable)?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let verdict = if remaining.is_zero() {
                self.choice.give_up(number)
            } else {
                self.choice.verdict(number, POLL_SLICE.min(remaining))
            };
            match verdict {
                Verdict::Waiting => {
                    io.check_owner()?;
                    io.check_order()?;
                }
                Verdict::Refused => return Ok(false),
                Verdict::Approved => return Ok(true),
                Verdict::Dropped => return Err(unavailable()),
            }
        }
    }
}

pub(super) trait LiveSession {
    /// Run `effect` only while the C1 Session lease is held live.
    fn with_live<R>(&self, effect: impl FnOnce() -> R) -> io::Result<R>;
}

impl LiveSession for Arc<SessionLeaseRevalidationHandle> {
    fn with_live<R>(&self, effect: impl FnOnce() -> R) -> io::Result<R> {
        self.with_live_session_effect(effect)
            .map_err(|_| unavailable())
    }
}

/// The channel, bound to one child and one Session.
struct OwnerIo<'a, Session> {
    socket: &'a UnixStream,
    child_fd: i32,
    stopped: &'a AtomicBool,
    session: &'a Session,
    deadline: Instant,
    /// Whether Home may send its next request now. It may not while anything
    /// but a search is unanswered.
    next_may_come: bool,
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

    /// Ends the channel if Home sent something before the answer it has to wait
    /// for. Even a valid frame would break the contract, so nothing is read.
    fn check_order(&self) -> io::Result<()> {
        loop {
            // The peer may have closed, which is an error here as well.
            let events = if self.next_may_come { 0 } else { libc::POLLIN };
            return match self.poll_socket(events, Duration::ZERO) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Ok(true) => Err(io::ErrorKind::InvalidData.into()),
                result => result.map(|_| ()),
            };
        }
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
            if error.kind() == io::ErrorKind::Interrupted && !timeout.is_zero() {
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
            self.check_order()?;
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if !self.poll_socket(event, POLL_SLICE.min(remaining))? {
                continue;
            }
            let result = self.session.with_live(|| {
                self.check_child()?;
                // C1 revalidation may outlast the socket readiness and
                // deadline observed outside this lease.
                self.check_order()?;
                if Instant::now() >= self.deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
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
