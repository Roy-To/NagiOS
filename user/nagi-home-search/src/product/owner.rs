//! Home's side of the owner channel.
//!
//! A thread waits for each answer, so Home goes on reading keys and drawing.
//! Every request has a deadline. When it passes, or the channel breaks, the
//! channel is closed and an answer that comes later is never used.

use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nagi_home_owner_channel::{HomeEnd, HomeOperation, HomeResult};
use nagi_model::AppId;

use super::{registered_apps, Incoming, RegisteredApps};
use crate::registry::AppDescriptor;
use crate::{AppRegistry, RegistryError};

/// How long Home waits for the app list. The first wait counts from the start
/// of the process: PID 1 closes an app that has drawn nothing after 3 seconds,
/// and loading, connecting and drawing share that time.
///
/// Both limits are first guesses, to be measured on the product. See
/// `docs/architecture/home-launch-0.2-design.md`, section 4.
const LIST_LIMIT: Duration = Duration::from_secs(2);
/// Longer than PID 1 may take, so Home does not report an open that PID 1
/// accepted in time as failed.
const OPEN_LIMIT: Duration = Duration::from_secs(3);

/// What came of one request. Any error has ended the channel.
pub(super) type Answer = io::Result<HomeResult>;

pub(super) enum Event {
    /// The registry now has the list, or has none to give.
    AppsSettled,
    Opened,
    NotOpened(AppId),
}

struct Request {
    operation: HomeOperation,
    deadline: Instant,
}

#[derive(Clone, Copy)]
enum Waiting {
    Apps,
    Open(AppId),
}

/// The list that the owner gave. It is read once and kept.
#[derive(Default)]
struct OwnerApps(Mutex<Option<RegisteredApps>>);

impl OwnerApps {
    fn identifier(&self, app_id: AppId) -> Option<String> {
        let apps = self.0.lock().ok()?;
        apps.as_ref()?.identifiers.get(&app_id.0).cloned()
    }

    fn is_known(&self) -> bool {
        self.0.lock().is_ok_and(|apps| apps.is_some())
    }
}

impl AppRegistry for OwnerApps {
    fn list(&self) -> Result<Vec<AppDescriptor>, RegistryError> {
        let apps = self.0.lock().ok();
        apps.and_then(|apps| Some(apps.as_ref()?.descriptors.clone()))
            .ok_or(RegistryError::BackendUnavailable)
    }
}

pub(super) struct OwnerLink {
    apps: Arc<OwnerApps>,
    /// `None` once the channel has ended.
    requests: Option<mpsc::Sender<Request>>,
    waiting: Option<Waiting>,
    /// When to give up on the first list. Taken by the first request.
    first_list_deadline: Option<Instant>,
    /// An open was sent and its answer was not read.
    open_unanswered: bool,
    /// Ends a wait that Home no longer needs.
    stream: UnixStream,
    thread: JoinHandle<()>,
}

impl OwnerLink {
    pub(super) fn start(
        stream: UnixStream,
        started: Instant,
        answers: SyncSender<Incoming>,
    ) -> io::Result<Self> {
        let (requests, asked) = mpsc::channel::<Request>();
        let channel = stream.try_clone()?;
        let thread = std::thread::Builder::new()
            .name("nagi-home-owner".to_owned())
            .spawn(move || {
                let mut end = HomeEnd::new();
                for Request {
                    operation,
                    deadline,
                } in asked
                {
                    let mut limited = Limited {
                        stream: &channel,
                        deadline,
                    };
                    let answer = end.call(&mut limited, &operation);
                    let ended = matches!(answer, Err(_) | Ok(HomeResult::OpenAccepted));
                    if ended {
                        let _ = channel.shutdown(Shutdown::Both);
                    }
                    if answers.send(Incoming::Owner(answer)).is_err() || ended {
                        return;
                    }
                }
            })?;
        Ok(Self {
            apps: Arc::default(),
            requests: Some(requests),
            waiting: None,
            first_list_deadline: Some(started + LIST_LIMIT),
            open_unanswered: false,
            stream,
            thread,
        })
    }

    pub(super) fn registry(&self) -> Arc<dyn AppRegistry> {
        self.apps.clone()
    }

    pub(super) fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }

    /// Whether the list was asked for. It is not when it is known already, or
    /// when the owner cannot be asked.
    pub(super) fn ask_for_apps(&mut self) -> bool {
        if self.apps.is_known() {
            return false;
        }
        let deadline = self
            .first_list_deadline
            .take()
            .unwrap_or_else(|| Instant::now() + LIST_LIMIT);
        self.ask(HomeOperation::ListApps, deadline, Waiting::Apps)
    }

    /// Whether the owner was asked to open the app.
    pub(super) fn ask_to_open(&mut self, app_id: AppId) -> bool {
        let Some(id) = self.apps.identifier(app_id) else {
            return false;
        };
        let deadline = Instant::now() + OPEN_LIMIT;
        let asked = self.ask(
            HomeOperation::OpenApp { id },
            deadline,
            Waiting::Open(app_id),
        );
        self.open_unanswered |= asked;
        asked
    }

    fn ask(&mut self, operation: HomeOperation, deadline: Instant, waiting: Waiting) -> bool {
        let request = Request {
            operation,
            deadline,
        };
        let asked = self.waiting.is_none()
            && self
                .requests
                .as_ref()
                .is_some_and(|requests| requests.send(request).is_ok());
        if asked {
            self.waiting = Some(waiting);
        }
        asked
    }

    pub(super) fn receive(&mut self, answer: Answer) -> Event {
        let waiting = self.waiting.take();
        if answer.is_err() {
            self.requests = None;
        }
        // The channel lets through only an answer that fits the request.
        let Some(Waiting::Open(app_id)) = waiting else {
            if let Ok(HomeResult::Apps { apps }) = answer {
                if let (Ok(apps), Ok(mut known)) = (registered_apps(&apps), self.apps.0.lock()) {
                    *known = Some(apps);
                }
            }
            return Event::AppsSettled;
        };
        if answer.is_ok() {
            self.open_unanswered = false;
        }
        match answer {
            Ok(HomeResult::OpenAccepted) => Event::Opened,
            _ => Event::NotOpened(app_id),
        }
    }

    /// Closes the channel. Whether an open was sent and its answer not read.
    pub(super) fn finish(self) -> bool {
        drop(self.requests);
        let _ = self.stream.shutdown(Shutdown::Both);
        let _ = self.thread.join();
        self.open_unanswered
    }
}

/// The stream until a deadline that covers the whole request and its answer.
struct Limited<'a> {
    stream: &'a UnixStream,
    deadline: Instant,
}

impl Limited<'_> {
    fn remaining(&self) -> io::Result<Option<Duration>> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        Ok(Some(remaining))
    }
}

impl Read for Limited<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        unless_peer_left(self.stream.set_read_timeout(self.remaining()?))?;
        let mut stream = self.stream;
        stream.read(bytes)
    }
}

impl Write for Limited<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        unless_peer_left(self.stream.set_write_timeout(self.remaining()?))?;
        let mut stream = self.stream;
        stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// macOS refuses a timeout once the peer has closed. Nothing waits then: what
/// the peer sent can still be read. Linux accepts the timeout.
fn unless_peer_left(set: io::Result<()>) -> io::Result<()> {
    match set {
        Err(error) if error.kind() == ErrorKind::InvalidInput => Ok(()),
        set => set,
    }
}
