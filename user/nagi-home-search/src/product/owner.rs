//! Home's side of the owner channel.
//!
//! A thread waits for each answer, so Home goes on reading keys and drawing.
//! Every request has a deadline. An expired search keeps the channel usable
//! for an app launch, and its result rows are discarded.

use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nagi_home_owner_channel::{
    FoundItem, HomeEnd, HomeOperation, HomeResult, LocalAiOperation, LocalAiResult, SearchTarget,
    MAX_FRAME_BYTES,
};
use nagi_model::AppId;

use super::{registered_apps, Incoming, RegisteredApps};
use crate::registry::AppDescriptor;
use crate::search::SearchRequestId;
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
// Both resource providers have a two-second budget plus reply delivery.
const SEARCH_LIMIT: Duration = Duration::from_secs(5);
const SEARCH_READ_SLICE: Duration = Duration::from_millis(20);

/// What came of one request. Any error has ended the channel.
pub(super) type Answer = io::Result<HomeResult>;

pub(super) enum Event {
    /// The registry now has the list, or has none to give.
    AppsSettled,
    ActivitySettled(Option<u64>),
    LocalAi(LocalAiResult),
    SearchSettled {
        request: SearchRequestId,
        items: Vec<FoundItem>,
        unavailable: Vec<SearchTarget>,
    },
    Opened,
    NotOpened(AppId),
}

struct Request {
    operation: HomeOperation,
    deadline: Instant,
    waiting: Waiting,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Waiting {
    Apps,
    Activity,
    LocalAi,
    Search(SearchRequestId),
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
                while let Ok(request) = asked.recv() {
                    let (waiting, answer) =
                        complete_request(&mut end, &channel, request, &asked, &answers);
                    let ended = matches!(answer, Err(_) | Ok(HomeResult::OpenAccepted));
                    if ended {
                        let _ = channel.shutdown(Shutdown::Both);
                    }
                    if answers.send(Incoming::Owner(waiting, answer)).is_err() || ended {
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

    pub(super) fn can_open(&self) -> bool {
        matches!(self.waiting, None | Some(Waiting::Search(_)))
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

    pub(super) fn ask_for_activity(&mut self) -> bool {
        self.ask(
            HomeOperation::LatestActivity,
            Instant::now() + LIST_LIMIT,
            Waiting::Activity,
        )
    }

    pub(super) fn ask_to_open_activity(&mut self, event_id: u64) -> bool {
        let asked = self.ask(
            HomeOperation::OpenActivity { event_id },
            Instant::now() + OPEN_LIMIT,
            Waiting::Open(AppId::from_identifier(b"org.nagi.notes")),
        );
        self.open_unanswered |= asked;
        asked
    }

    pub(super) fn local_ai(&mut self, operation: LocalAiOperation) -> bool {
        self.ask(
            HomeOperation::LocalAi(operation),
            Instant::now() + LIST_LIMIT,
            Waiting::LocalAi,
        )
    }

    pub(super) fn resource_targets(&self) -> Vec<SearchTarget> {
        [SearchTarget::Files, SearchTarget::Notes]
            .into_iter()
            .filter(|target| {
                self.apps
                    .identifier(AppId::from_identifier(target.owner_app_id().as_bytes()))
                    .is_some()
            })
            .collect()
    }

    pub(super) fn ask_for_resources(&mut self, request: SearchRequestId, text: String) -> bool {
        let targets = self.resource_targets();
        !targets.is_empty()
            && self.ask(
                HomeOperation::Search { text, targets },
                Instant::now() + SEARCH_LIMIT,
                Waiting::Search(request),
            )
    }

    pub(super) fn ask_to_open_resource(&mut self, item: &FoundItem) -> bool {
        let target = item.kind.target();
        let asked = self.ask(
            HomeOperation::OpenSearchObject {
                target,
                object_id: item.object_id.clone(),
            },
            Instant::now() + OPEN_LIMIT,
            Waiting::Open(AppId::from_identifier(target.owner_app_id().as_bytes())),
        );
        self.open_unanswered |= asked;
        asked
    }

    fn ask(&mut self, operation: HomeOperation, deadline: Instant, waiting: Waiting) -> bool {
        let request = Request {
            operation,
            deadline,
            waiting,
        };
        let asked = (self.waiting.is_none()
            || (matches!(waiting, Waiting::Open(_)) && self.can_open()))
            && self
                .requests
                .as_ref()
                .is_some_and(|requests| requests.send(request).is_ok());
        if asked {
            self.waiting = Some(waiting);
        }
        asked
    }

    pub(super) fn receive(&mut self, completed: Waiting, answer: Answer) -> Option<Event> {
        if self.waiting != Some(completed) && answer.is_ok() {
            return None;
        }
        let waiting = self.waiting.take();
        if answer.is_err() {
            self.requests = None;
        }
        if matches!(waiting, Some(Waiting::LocalAi)) {
            return Some(Event::LocalAi(match answer {
                Ok(HomeResult::LocalAi(result)) => result,
                _ => LocalAiResult::Unavailable,
            }));
        }
        // The channel lets through only an answer that fits the request.
        if matches!(waiting, Some(Waiting::Activity)) {
            let event = match answer {
                Ok(HomeResult::LatestNotesEdit { event_id }) => Some(event_id),
                _ => None,
            };
            return Some(Event::ActivitySettled(event));
        }
        if let Some(Waiting::Search(request)) = waiting {
            let (items, unavailable) = match answer {
                Ok(HomeResult::Found { items, unavailable }) => (items, unavailable),
                _ => (Vec::new(), self.resource_targets()),
            };
            return Some(Event::SearchSettled {
                request,
                items,
                unavailable,
            });
        }
        let Some(Waiting::Open(app_id)) = waiting else {
            if let Ok(HomeResult::Apps { apps }) = answer {
                if let (Ok(apps), Ok(mut known)) = (registered_apps(&apps), self.apps.0.lock()) {
                    *known = Some(apps);
                }
            }
            return Some(Event::AppsSettled);
        };
        if answer.is_ok() {
            self.open_unanswered = false;
        }
        Some(match answer {
            Ok(HomeResult::OpenAccepted) => Event::Opened,
            _ => Event::NotOpened(app_id),
        })
    }

    /// Closes the channel. Whether an open was sent and its answer not read.
    pub(super) fn finish(self) -> bool {
        drop(self.requests);
        let _ = self.stream.shutdown(Shutdown::Both);
        let _ = self.thread.join();
        self.open_unanswered
    }
}

fn complete_request(
    end: &mut HomeEnd,
    channel: &UnixStream,
    request: Request,
    requests: &mpsc::Receiver<Request>,
    answers: &SyncSender<Incoming>,
) -> (Waiting, Answer) {
    let mut waiting = request.waiting;
    let mut limited = Limited {
        stream: channel,
        deadline: request.deadline,
    };
    let answer = if let (Waiting::Search(id), HomeOperation::Search { targets, .. }) =
        (waiting, &request.operation)
    {
        read_search_or_open(
            end,
            &mut limited,
            &request.operation,
            requests,
            &mut waiting,
            || {
                answers
                    .send(Incoming::ResourceSearchExpired(id, targets.clone()))
                    .map_err(|_| ErrorKind::BrokenPipe.into())
            },
        )
    } else {
        call_until(end, &mut limited, &request.operation, request.deadline)
    };
    (waiting, answer)
}

// Read one bounded search frame in slices. An open can be written between
// slices, but the old reply must be drained first to preserve wire order.
fn read_search_or_open(
    end: &mut HomeEnd,
    stream: &mut Limited<'_>,
    operation: &HomeOperation,
    requests: &mpsc::Receiver<Request>,
    waiting: &mut Waiting,
    report_expiry: impl FnOnce() -> io::Result<()>,
) -> Answer {
    const HEADER_BYTES: usize = std::mem::size_of::<u32>();

    end.send(stream, operation)?;
    let search_deadline = stream.deadline;
    let mut report_expiry = Some(report_expiry);
    let mut open_deadline = None;
    let mut drain_deadline = None;
    let mut reply = vec![0; HEADER_BYTES];
    let mut filled = 0;
    loop {
        if open_deadline.is_none() {
            match requests.try_recv() {
                Ok(request) => {
                    *waiting = request.waiting;
                    stream.deadline = request.deadline;
                    end.send(stream, &request.operation)?;
                    open_deadline = Some(request.deadline);
                }
                Err(mpsc::TryRecvError::Disconnected) => return Err(ErrorKind::BrokenPipe.into()),
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let now = Instant::now();
        let slice_end = now + SEARCH_READ_SLICE;
        let deadline = if let Some(deadline) = open_deadline {
            deadline
        } else if now < search_deadline {
            search_deadline
        } else {
            if let Some(report) = report_expiry.take() {
                // Keep the request in HomeEnd so an Open can still overtake it.
                report()?;
            }
            if filled == 0 {
                slice_end
            } else {
                *drain_deadline.get_or_insert(now + LIST_LIMIT)
            }
        };
        remaining(deadline)?;
        let mut slice = Limited {
            stream: stream.stream,
            deadline: deadline.min(slice_end),
        };
        match slice.read(&mut reply[filled..]) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(bytes) => filled += bytes,
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(error) => return Err(error),
        }
        if filled == reply.len() {
            if filled != HEADER_BYTES {
                break;
            }
            let header: [u8; HEADER_BYTES] = reply.as_slice().try_into().unwrap();
            let body_size = u32::from_be_bytes(header) as usize;
            if !(1..=MAX_FRAME_BYTES - HEADER_BYTES).contains(&body_size) {
                return Err(ErrorKind::InvalidData.into());
            }
            reply.resize(HEADER_BYTES + body_size, 0);
        }
    }

    let answer = end.receive(&mut reply.as_slice())?;
    if let Some(deadline) = open_deadline {
        if answer.is_some() {
            return Err(ErrorKind::InvalidData.into());
        }
        let opened = end.receive(stream)?;
        remaining(deadline)?;
        return opened.ok_or_else(|| ErrorKind::InvalidData.into());
    }
    if Instant::now() >= search_deadline {
        if let Some(report) = report_expiry {
            report()?;
        }
        return Ok(HomeResult::Found {
            items: Vec::new(),
            unavailable: Vec::new(),
        });
    }
    answer.ok_or_else(|| ErrorKind::InvalidData.into())
}

/// The clock is read again once the whole answer is here. The thread may have
/// been held up after `Limited` last read it.
fn call_until(
    end: &mut HomeEnd,
    stream: &mut (impl Read + Write),
    operation: &HomeOperation,
    deadline: Instant,
) -> Answer {
    let result = end.call(stream, operation)?;
    remaining(deadline)?;
    Ok(result)
}

/// The time left. `TimedOut` when there is none.
fn remaining(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(ErrorKind::TimedOut.into());
    }
    Ok(remaining)
}

/// The stream until a deadline that covers the whole request and its answer.
struct Limited<'a> {
    stream: &'a UnixStream,
    deadline: Instant,
}

impl Read for Limited<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        unless_peer_left(
            self.stream
                .set_read_timeout(Some(remaining(self.deadline)?)),
        )?;
        let mut stream = self.stream;
        stream.read(bytes)
    }
}

impl Write for Limited<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        unless_peer_left(
            self.stream
                .set_write_timeout(Some(remaining(self.deadline)?)),
        )?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_home_owner_channel::OwnerEnd;

    /// A thread that is held up between its last look at the clock and the
    /// read of the answer, which is there by then.
    struct HeldUp {
        stream: UnixStream,
        until: Instant,
        reads_before: usize,
    }

    impl Read for HeldUp {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            if self.reads_before == 0 {
                std::thread::sleep(self.until.saturating_duration_since(Instant::now()));
            }
            self.reads_before = self.reads_before.saturating_sub(1);
            self.stream.read(bytes)
        }
    }

    impl Write for HeldUp {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.stream.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Calls the owner, which accepts at once, with the read number `held_up`
    /// ending `late` after the deadline or, without it, in time.
    fn open_with(held_up: usize, late: Option<Duration>) -> Answer {
        let (home, mut owner) = UnixStream::pair().unwrap();
        let answering = std::thread::spawn(move || {
            let mut end = OwnerEnd::new();
            end.receive(&mut owner).unwrap();
            end.reply(&mut owner, &HomeResult::OpenAccepted).unwrap();
            owner
        });
        let now = Instant::now();
        let deadline = match late {
            Some(_) => now + Duration::from_millis(50),
            None => now + Duration::from_secs(60),
        };
        let mut stream = HeldUp {
            stream: home,
            until: late.map_or(now, |late| deadline + late),
            reads_before: held_up,
        };
        let operation = HomeOperation::OpenApp {
            id: "org.nagi.notes".into(),
        };
        let answer = call_until(&mut HomeEnd::new(), &mut stream, &operation, deadline);
        answering.join().unwrap();
        answer
    }

    #[test]
    fn an_expired_search_still_lets_the_user_open_a_listed_app() {
        open_after_search_expiry(false);
    }

    #[test]
    fn a_search_frame_that_spans_its_deadline_does_not_close_the_launch_channel() {
        open_after_search_expiry(true);
    }

    fn open_after_search_expiry(fragmented: bool) {
        use nagi_home_owner_channel::{FoundKind, HomeApp};

        let (home, mut peer) = UnixStream::pair().unwrap();
        let time_limit = Duration::from_secs(2);
        peer.set_read_timeout(Some(time_limit)).unwrap();
        let (sender, inbox) = mpsc::sync_channel(4);
        let mut owner = OwnerLink::start(home, Instant::now(), sender).unwrap();
        let mut end = OwnerEnd::new();

        assert!(owner.ask_for_apps());
        assert_eq!(end.receive(&mut peer).unwrap(), HomeOperation::ListApps);
        end.reply(
            &mut peer,
            &HomeResult::Apps {
                apps: vec![HomeApp::from_manifest("org.nagi.files", b"Files")],
            },
        )
        .unwrap();
        let Incoming::Owner(waiting, answer) = inbox.recv_timeout(time_limit).unwrap() else {
            panic!("expected the app list");
        };
        assert!(matches!(
            owner.receive(waiting, answer),
            Some(Event::AppsSettled)
        ));

        let request = SearchRequestId(1);
        let targets = vec![SearchTarget::Files];
        let search = HomeOperation::Search {
            text: "report".into(),
            targets: targets.clone(),
        };
        assert!(owner.ask(
            search.clone(),
            Instant::now() + Duration::from_millis(250),
            Waiting::Search(request),
        ));
        assert_eq!(end.receive(&mut peer).unwrap(), search);
        let mut reply = Vec::new();
        if fragmented {
            end.reply(
                &mut reply,
                &HomeResult::Found {
                    items: vec![FoundItem {
                        kind: FoundKind::File,
                        object_id: "fixture-report".into(),
                        title: "Report".into(),
                        title_cut: false,
                        location: String::new(),
                        location_cut: false,
                        modified_unix_seconds: None,
                        app_id: "org.nagi.files".into(),
                    }],
                    unavailable: Vec::new(),
                },
            )
            .unwrap();
            peer.write_all(&reply[..5]).unwrap();
        }
        let Incoming::ResourceSearchExpired(id, unavailable) =
            inbox.recv_timeout(time_limit).unwrap()
        else {
            panic!("the search must expire without closing the owner channel");
        };
        assert_eq!(id, request);
        assert_eq!(unavailable, targets);

        if fragmented {
            peer.write_all(&reply[5..]).unwrap();
            let Incoming::Owner(waiting, answer) = inbox.recv_timeout(time_limit).unwrap() else {
                panic!("expected the search frame to be drained");
            };
            assert!(matches!(
                owner.receive(waiting, answer),
                Some(Event::SearchSettled { request: actual, items, unavailable })
                    if actual == request && items.is_empty() && unavailable.is_empty()
            ));
        }

        assert!(owner.ask_to_open(AppId::from_identifier(b"org.nagi.files")));
        assert_eq!(
            end.receive(&mut peer).unwrap(),
            HomeOperation::OpenApp {
                id: "org.nagi.files".into()
            },
        );
        if !fragmented {
            end.supersede(&mut peer).unwrap();
        }
        end.reply(&mut peer, &HomeResult::OpenAccepted).unwrap();
        let Incoming::Owner(waiting, answer) = inbox.recv_timeout(time_limit).unwrap() else {
            panic!("expected the launch answer");
        };
        assert!(matches!(
            owner.receive(waiting, answer),
            Some(Event::Opened)
        ));
        assert!(!owner.finish());
    }

    #[test]
    fn an_answer_read_after_the_deadline_is_not_used() {
        assert_eq!(open_with(0, None).unwrap(), HomeResult::OpenAccepted);
        // The length of the frame, and then the frame itself.
        for held_up in [0, 1] {
            for late in [Duration::ZERO, Duration::from_millis(20)] {
                let error = open_with(held_up, Some(late)).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::TimedOut);
            }
        }
    }
}
