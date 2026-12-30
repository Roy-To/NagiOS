//! PID 1 answers one admitted Home child on its owner channel.
//!
//! Home may ask for the apps it can show and for one of them to be opened. This
//! worker answers the first from a copy made when Home was started. For the
//! second, the launch thread checks the app and holds the choice; this worker
//! only tells Home. Searching is not available yet.
//!
//! The design is `docs/architecture/home-launch-0.2-design.md`.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use libnagi::launch::{GrantCheck, LaunchRecord};
use nagi_home_owner_channel::{HomeApp, HomeOperation, HomeResult, LocalAiResult, OwnerEnd};
use nagi_identity_session::SessionLeaseRevalidationHandle;
use nagi_init_spawn_contract::SpawnedProcessPidfd;
use nagi_model::AppId;

#[path = "linux_release_home_owner/choice.rs"]
pub(super) mod choice;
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
use choice::{Choice, Destination, Verdict};

const POLL_SLICE: Duration = Duration::from_millis(25);
/// For a request that has begun to arrive.
const REQUEST_LIMIT: Duration = Duration::from_secs(2);
/// For the launch thread to check an app.
const CHECK_LIMIT: Duration = Duration::from_secs(1);
/// From the request, or from the end of that check, until the answer is written.
/// Home waits longer than both together.
const ANSWER_LIMIT: Duration = Duration::from_secs(1);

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
    #[cfg(feature = "linux-notes-app")]
    activity: Option<super::notes_owner::HomeNotesActivity>,
}

pub(super) fn start<App: Copy + Send + 'static>(
    apps: Option<Vec<HomeApp>>,
    record: LaunchRecord,
    choice: Arc<Choice<App>>,
    session: Arc<SessionLeaseRevalidationHandle>,
    channel: UnixStream,
    child: SpawnedProcessPidfd,
    #[cfg(nagi_dev_local_ai)] development_model_mount: Option<Arc<DevelopmentModelMount>>,
    #[cfg(feature = "linux-notes-app")] activity: Option<super::notes_owner::HomeNotesActivity>,
) -> Result<HomeBroker<App>, Arc<HomeOwner<App, Arc<SessionLeaseRevalidationHandle>>>> {
    HomeBroker::start(
        HomeOwner {
            apps,
            app_id: record.app_id,
            grant: Box::new(move |capability| {
                crate::supervisor::check_grant(record.app_id, record.app_session_id, capability)
            }),
            choice,
            session,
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

fn serve<App: Copy, Session: LiveSession>(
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
    loop {
        io.check_owner()?;
        if !io.poll_socket(libc::POLLIN, POLL_SLICE)? {
            continue;
        }
        io.deadline = Instant::now() + REQUEST_LIMIT;
        io.next_may_come = true;
        let operation = end.receive(&mut io)?;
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
            // No resource provider has issued a visible selection on this channel yet.
            HomeOperation::OpenSearchObject { .. } => HomeResult::OpenRefused,
            HomeOperation::Search { targets, .. } => HomeResult::Found {
                items: Vec::new(),
                unavailable: targets,
            },
        };
        end.reply(&mut io, &result)?;
    }
}

impl<App: Copy, Session: LiveSession> HomeOwner<App, Session> {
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
