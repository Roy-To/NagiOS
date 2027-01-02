use super::super::worker::{AppKey, AppKeyInput};
use super::super::ApplicationChildState;
use super::launching::{answer_question, open_in_turn, take_turn, wait_for_exit};
use super::*;
use libnagi::launch::{AppManifest, LaunchPlacement, LaunchRegistry};
use nagi_home_owner_channel::{HomeEnd, SearchTarget};
use nagi_model::{AppSessionId, NodeId};
use std::cell::Cell;
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender};
use std::thread;

const HOME: &str = "org.nagi.home";
const MARGIN: Duration = Duration::from_millis(500);
const SECOND: Duration = Duration::from_secs(1);

/// The launch thread's name for an app.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Shell {
    Notes,
    Files,
}

struct FakeSession(Arc<AtomicBool>);

impl LiveSession for FakeSession {
    fn with_live<R>(&self, effect: impl FnOnce() -> R) -> io::Result<R> {
        if !self.0.load(Ordering::SeqCst) {
            return Err(unavailable());
        }
        Ok(effect())
    }
}

/// One answered Home. The threads stand for the child and for PID 1's worker.
struct Fixture {
    home: UnixStream,
    end: HomeEnd,
    choice: Arc<Choice<Shell>>,
    session: Arc<AtomicBool>,
    #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
    consent: Arc<consent::SearchConsent>,
    answering: Receiver<io::Result<()>>,
    /// Closing it is the exit of the child.
    child: Option<UnixStream>,
}

impl Fixture {
    fn new() -> Self {
        Self::with(Some(apps()), |_| GrantCheck::ConsentRequired, |_| {})
    }

    fn with(
        apps: Option<Vec<HomeApp>>,
        grant: impl Fn(&[u8]) -> GrantCheck + Send + Sync + 'static,
        prepare: impl FnOnce(&UnixStream),
    ) -> Self {
        Self::with_lookup(apps, grant, prepare, None)
    }

    fn with_lookup(
        apps: Option<Vec<HomeApp>>,
        grant: impl Fn(&[u8]) -> GrantCheck + Send + Sync + 'static,
        prepare: impl FnOnce(&UnixStream),
        resource_lookup: Option<Arc<ResourceLookup>>,
    ) -> Self {
        let (home, socket) = UnixStream::pair().unwrap();
        home.set_read_timeout(Some(5 * SECOND)).unwrap();
        socket.set_nonblocking(true).unwrap();
        prepare(&socket);
        // A socket that turns readable when its peer closes, like a pidfd.
        let (quiet, child) = UnixStream::pair().unwrap();
        let choice = Arc::new(Choice::new());
        let session = Arc::new(AtomicBool::new(true));
        #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
        let consent: Arc<consent::SearchConsent> = Arc::default();
        let owner = HomeOwner {
            apps,
            app_id: AppId::from_identifier(HOME.as_bytes()),
            grant: Box::new(grant),
            choice: Arc::clone(&choice),
            session: FakeSession(Arc::clone(&session)),
            resource_lookup,
            #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
            consent: Arc::clone(&consent),
            #[cfg(feature = "linux-files-app")]
            files_search: None,
            #[cfg(feature = "linux-notes-app")]
            notes_search: None,
            #[cfg(feature = "linux-notes-app")]
            activity: None,
        };
        let (ended, answering): (Sender<io::Result<()>>, _) = channel();
        thread::spawn(move || {
            let result = serve(
                &owner,
                &socket,
                quiet.as_raw_fd(),
                &AtomicBool::new(false),
                #[cfg(nagi_dev_local_ai)]
                None,
            );
            owner.choice.answering_ended();
            let _ = ended.send(result);
        });
        Self {
            home,
            end: HomeEnd::new(),
            choice,
            session,
            #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
            consent,
            answering,
            child: Some(child),
        }
    }

    fn send(&mut self, operation: HomeOperation) {
        self.end.send(&mut self.home, &operation).unwrap();
    }

    fn receive(&mut self) -> io::Result<Option<HomeResult>> {
        self.end.receive(&mut self.home)
    }

    fn call(&mut self, operation: HomeOperation) -> HomeResult {
        self.end.call(&mut self.home, &operation).unwrap()
    }

    /// The launch thread's look at the next question.
    fn question(&self) -> (u64, Destination) {
        let started = Instant::now();
        loop {
            if let Some(question) = self.choice.question() {
                return question;
            }
            assert!(started.elapsed() < 5 * SECOND, "nothing was asked");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn answering_result(&self) -> io::Result<()> {
        self.answering.recv_timeout(5 * SECOND).unwrap()
    }

    /// Nothing is left to open, and Home was not told otherwise.
    fn assert_dropped(&mut self) {
        assert!(self.answering_result().is_err());
        assert_eq!(self.choice.take(Some(0)), None);
    }
}

fn apps() -> Vec<HomeApp> {
    listed_apps(
        [
            (&b"org.nagi.notes"[..], &b"Notes"[..]),
            (b"org.nagi.files", b"Files"),
        ],
        |_| true,
    )
}

fn open(id: &str) -> HomeOperation {
    HomeOperation::OpenApp { id: id.into() }
}

#[test]
fn home_without_activity_owner_keeps_normal_app_discovery() {
    let mut fixture = Fixture::new();
    assert_eq!(
        fixture.call(HomeOperation::LatestActivity),
        HomeResult::ActivityUnavailable,
    );
    assert_eq!(
        fixture.call(HomeOperation::OpenActivity { event_id: 1 }),
        HomeResult::OpenRefused,
    );
    assert_eq!(
        fixture.call(HomeOperation::ListApps),
        HomeResult::Apps { apps: apps() },
    );
}

#[test]
fn home_search_choices_are_independent_and_start_denied_each_session() {
    let session = consent::SearchConsent::default();
    let next_session = consent::SearchConsent::default();
    assert!(!session.allows(SearchTarget::Files));
    assert!(!session.allows(SearchTarget::Notes));
    session.set(SearchTarget::Notes, true);
    assert!(session.allows(SearchTarget::Notes));
    assert!(!session.allows(SearchTarget::Files));
    session.set(SearchTarget::Files, true);
    session.set(SearchTarget::Notes, false);
    assert!(session.allows(SearchTarget::Files));
    assert!(!session.allows(SearchTarget::Notes));

    assert!(!next_session.allows(SearchTarget::Files));
    assert!(!next_session.allows(SearchTarget::Notes));

    #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
    {
        denials::tests::check_all();
        consent::tests::check_refusal_order();
        a_search_reply_waits_for_the_delivery_guard();
    }
}

#[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
#[test]
fn a_search_reply_waits_for_the_delivery_guard() {
    let _serial = MOCK_RESOURCE_SEARCH.lock().unwrap();
    let target = SearchTarget::Notes;
    let lookup: Arc<ResourceLookup> =
        Arc::new(move |_, _, _| ResourceResult::unavailable(&[target]));
    let mut fixture = Fixture::with_lookup(
        Some(apps()),
        |_| GrantCheck::ConsentRequired,
        |_| {},
        Some(lookup),
    );
    let consent = Arc::clone(&fixture.consent);
    let delivery = consent.delivery();
    fixture.send(HomeOperation::Search {
        text: "held".into(),
        targets: vec![target],
    });
    let mut home = libc::pollfd {
        fd: fixture.home.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: the fixture holds the socket throughout this bounded poll.
    assert_eq!(unsafe { libc::poll(&mut home, 1, 200) }, 0);
    drop(delivery);
    assert_eq!(
        fixture.receive().unwrap(),
        Some(HomeResult::Found {
            items: vec![],
            unavailable: vec![target]
        })
    );
    wait_for_resource_slot(target);
}

#[test]
fn a_signed_home_search_declaration_does_not_supply_provider_consent() {
    let home = AppId::from_identifier(HOME.as_bytes());
    let wrong_app = AppId::from_identifier(b"org.nagi.notes");
    for state in [
        GrantCheck::NotLive,
        GrantCheck::NotDeclared,
        GrantCheck::Denied,
    ] {
        assert!(!grants::may_request_resource_search(home, state));
    }
    for state in [GrantCheck::Granted, GrantCheck::ConsentRequired] {
        assert!(grants::may_request_resource_search(home, state));
    }
    assert!(!grants::may_request_resource_search(
        wrong_app,
        GrantCheck::Granted
    ));
    assert!(!grants::permitted(
        home,
        grants::RESOURCE_SEARCH,
        GrantCheck::ConsentRequired
    ));
}

// Permission (ADR 0076).

/// U-10 and U-11, against the Supervisor's own registry.
#[test]
fn only_home_may_list_and_open_without_a_decision() {
    let app = |id: &str| AppId::from_identifier(id.as_bytes());
    let placement = LaunchPlacement {
        app_session_id: AppSessionId(7),
        node_id: NodeId(1),
        workspace_id: None,
    };
    // A live launch of `id` whose signed manifest declares `declared`.
    let live = |id: &str, declared: &[&[u8]]| {
        let mut registry = LaunchRegistry::new();
        let manifest =
            AppManifest::from_declaration(id.as_bytes(), declared.iter().copied()).unwrap();
        registry.register_manifest(manifest).unwrap();
        registry.record_launch(40, app(id), placement).unwrap();
        registry
    };
    let may = |registry: &LaunchRegistry, id: &str, capability: &[u8]| {
        let check = registry.check_grant(app(id), placement.app_session_id, capability);
        grants::permitted(app(id), capability, check)
    };
    let both = [grants::DISCOVER, grants::LAUNCH];

    let home = live(HOME, &both);
    let undeclared = live(HOME, &[]);
    for capability in both {
        assert!(may(&home, HOME, capability));
        assert!(!may(&undeclared, HOME, capability));
        // Each needs its own declaration.
        let one = live(HOME, &[capability]);
        for other in both {
            assert_eq!(may(&one, HOME, other), other == capability);
        }
    }

    // Another app gets neither, even if the user allowed it.
    for id in ["org.nagi.notes", "org.nagi.home2", "org.nagi"] {
        let registry = live(id, &both);
        for capability in both {
            assert!(!may(&registry, id, capability));
            assert!(!grants::permitted(app(id), capability, GrantCheck::Granted));
        }
    }

    // Nothing else that Home declares is exempt.
    let others: [&[u8]; 4] = [
        b"search.query",
        b"files.search",
        b"notes.search",
        b"apps.remove",
    ];
    let declaring = live(HOME, &others);
    for capability in others {
        assert!(!may(&declaring, HOME, capability));
        let check = declaring.check_grant(app(HOME), placement.app_session_id, capability);
        assert_eq!(check, GrantCheck::ConsentRequired);
    }

    // The user's refusal stands, and an ended launch may nothing.
    for capability in both {
        assert!(grants::permitted(
            app(HOME),
            capability,
            GrantCheck::Granted
        ));
        assert!(!grants::permitted(
            app(HOME),
            capability,
            GrantCheck::Denied
        ));
    }
    let mut ended = live(HOME, &both);
    ended.record_exit(40);
    assert!(both.iter().all(|capability| !may(&ended, HOME, capability)));
}

#[test]
fn home_is_told_nothing_about_a_missing_permission() {
    for check in [
        GrantCheck::NotDeclared,
        GrantCheck::Denied,
        GrantCheck::NotLive,
    ] {
        let mut fixture = Fixture::with(Some(apps()), move |_| check, |_| {});
        let listed = fixture.call(HomeOperation::ListApps);
        assert_eq!(listed, HomeResult::AppsUnavailable);
        let asked = Instant::now();
        let opened = fixture.call(open("org.nagi.notes"));
        assert_eq!(opened, HomeResult::OpenRefused);
        // The launch thread was not asked, so nobody waited for it.
        assert!(asked.elapsed() < MARGIN);
    }
}

#[test]
fn permission_is_checked_for_every_request() {
    let allowed = Arc::new(AtomicBool::new(true));
    let now = Arc::clone(&allowed);
    let grant = move |_: &[u8]| {
        if now.load(Ordering::SeqCst) {
            GrantCheck::ConsentRequired
        } else {
            GrantCheck::Denied
        }
    };
    let mut fixture = Fixture::with(Some(apps()), grant, |_| {});
    let listed = fixture.call(HomeOperation::ListApps);
    assert_eq!(listed, HomeResult::Apps { apps: apps() });
    allowed.store(false, Ordering::SeqCst);
    let listed = fixture.call(HomeOperation::ListApps);
    assert_eq!(listed, HomeResult::AppsUnavailable);
}

// The list, and what is not answered.

#[test]
fn the_list_has_only_apps_that_home_can_open() {
    let installed: [(&[u8], &[u8]); 6] = [
        (b"org.nagi.login", b"Login"),
        (b"org.nagi.home", b"Home"),
        (b"org.nagi.notes", b"Notes"),
        (b"org.nagi.unknown", b"Unknown"),
        (b"org.nagi.files", b"\n"),
        (b"\xff", b"Broken"),
    ];
    let listed = listed_apps(installed, |id| id != "org.nagi.unknown");
    let listed: Vec<_> = listed
        .iter()
        .map(|app| (app.id.as_str(), app.name.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("org.nagi.notes", "Notes"),
            ("org.nagi.files", "org.nagi.files")
        ]
    );
}

#[test]
fn a_list_that_could_not_be_read_is_not_an_empty_list() {
    let allowed = |_: &[u8]| GrantCheck::ConsentRequired;
    let mut unread = Fixture::with(None, allowed, |_| {});
    let listed = unread.call(HomeOperation::ListApps);
    assert_eq!(listed, HomeResult::AppsUnavailable);
    let mut empty = Fixture::with(Some(Vec::new()), allowed, |_| {});
    let listed = empty.call(HomeOperation::ListApps);
    assert_eq!(listed, HomeResult::Apps { apps: Vec::new() });
}

#[test]
fn a_resource_without_an_owner_search_result_cannot_open() {
    let mut fixture = Fixture::new();
    assert_eq!(
        fixture.call(HomeOperation::OpenSearchObject {
            target: SearchTarget::Notes,
            object_id: "note-07".into(),
        }),
        HomeResult::OpenRefused,
    );
    assert_eq!(
        fixture.call(HomeOperation::ListApps),
        HomeResult::Apps { apps: apps() },
    );
}

#[test]
fn a_search_finds_nothing_yet_and_says_so() {
    let mut fixture = Fixture::new();
    let targets = vec![SearchTarget::Notes, SearchTarget::Files];
    let found = fixture.call(HomeOperation::Search {
        text: "a".into(),
        targets: targets.clone(),
    });
    let nothing = HomeResult::Found {
        items: Vec::new(),
        unavailable: targets,
    };
    assert_eq!(found, nothing);
}

#[test]
fn a_broken_request_ends_the_channel_without_an_answer() {
    let mut fixture = Fixture::new();
    fixture.home.write_all(&[0, 0, 0, 2, b'[', b']']).unwrap();
    assert!(fixture.answering_result().is_err());
    assert_eq!(fixture.home.read(&mut [0]).unwrap(), 0);
}

/// T-13: only a search may be followed by a request before its answer. The
/// owner notices at any point until it has written the answer.
#[test]
fn a_request_before_the_answer_ends_the_channel() {
    let second = br#"{"operation":"open_app","version":1,"request_id":2,"id":"org.nagi.files"}"#;
    let mut frame = (second.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(second);

    // While the launch thread checks the app. The first byte is enough.
    for sent in [&frame[..], &frame[..1]] {
        let mut checking = Fixture::new();
        checking.send(open("org.nagi.notes"));
        let (number, _) = checking.question();
        checking.home.write_all(sent).unwrap();
        let sent = Instant::now();
        checking.assert_dropped();
        assert!(sent.elapsed() < MARGIN);
        checking.choice.answer(number, Some(Shell::Notes), sent);
        assert!(!checking.choice.is_held());
        assert!(checking.receive().is_err());
    }

    // While the answer cannot be written yet, for an approval and a refusal.
    let fill = |mut socket: &UnixStream| while socket.write(&[0; 4096]).is_ok() {};
    let grant = |_: &[u8]| GrantCheck::ConsentRequired;
    for approved in [Some(Shell::Notes), None] {
        let mut writing = Fixture::with(Some(apps()), grant, fill);
        writing.send(open("org.nagi.notes"));
        let (number, _) = writing.question();
        writing.choice.answer(number, approved, Instant::now());
        // Longer than the wait for a verdict, so the worker is writing.
        thread::sleep(Duration::from_millis(100));
        writing.home.write_all(&frame).unwrap();
        let sent = Instant::now();
        writing.assert_dropped();
        assert!(sent.elapsed() < MARGIN);
    }

    // Together with the request before it, which nobody has to check.
    let mut together = Fixture::new();
    let mut frames = Vec::new();
    together
        .end
        .send(&mut frames, &HomeOperation::ListApps)
        .unwrap();
    frames.extend_from_slice(&frame);
    together.home.write_all(&frames).unwrap();
    together.assert_dropped();
    assert!(together.receive().is_err());
}

#[test]
fn a_search_may_be_followed_before_its_answer() {
    let mut fixture = Fixture::new();
    let mut frames = Vec::new();
    for operation in [
        HomeOperation::Search {
            text: "a".into(),
            targets: vec![SearchTarget::Notes],
        },
        HomeOperation::ListApps,
    ] {
        fixture.end.send(&mut frames, &operation).unwrap();
    }
    fixture.home.write_all(&frames).unwrap();
    assert_eq!(fixture.receive().unwrap(), None);
    let listed = fixture.receive().unwrap();
    assert_eq!(listed, Some(HomeResult::Apps { apps: apps() }));
}

#[test]
fn a_lost_session_or_child_gets_no_answer() {
    for session_lost in [true, false] {
        let mut fixture = Fixture::new();
        fixture.send(open("org.nagi.notes"));
        let (number, _) = fixture.question();
        if session_lost {
            fixture.session.store(false, Ordering::SeqCst);
        } else {
            fixture.child = None;
        }
        let lost = Instant::now();
        fixture.assert_dropped();
        assert!(lost.elapsed() < MARGIN);
        fixture.choice.answer(number, Some(Shell::Notes), lost);
        assert!(!fixture.choice.is_held());
        assert!(fixture.receive().is_err());
    }
}

/// Linux Host: the exact child exits while the launch thread is deciding.
#[test]
fn a_real_child_exit_ends_a_pending_open_without_a_reply() {
    real_child_exit_ends_a_pending_open_without_a_reply(1);
}

#[test]
fn a_clean_home_exit_does_not_release_an_unanswered_choice() {
    real_child_exit_ends_a_pending_open_without_a_reply(0);
}

fn real_child_exit_ends_a_pending_open_without_a_reply(exit_code: i32) {
    use nagi_init_spawn_contract::test_pidfd_for_existing_process;
    use std::process::{Command, Stdio};

    let (mut home, socket) = UnixStream::pair().unwrap();
    home.set_read_timeout(Some(5 * SECOND)).unwrap();
    socket.set_nonblocking(true).unwrap();
    let owner = HomeOwner {
        apps: Some(apps()),
        app_id: AppId::from_identifier(HOME.as_bytes()),
        grant: Box::new(|_| GrantCheck::ConsentRequired),
        choice: Arc::new(Choice::<Shell>::new()),
        session: FakeSession(Arc::new(AtomicBool::new(true))),
        resource_lookup: None,
        #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
        consent: Arc::default(),
        #[cfg(feature = "linux-files-app")]
        files_search: None,
        #[cfg(feature = "linux-notes-app")]
        notes_search: None,
        #[cfg(feature = "linux-notes-app")]
        activity: None,
    };
    let mut child = Command::new("/bin/sh")
        .args(["-c", "read -r line; exit \"$1\"", "home-fixture"])
        .arg(exit_code.to_string())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let child_fd = test_pidfd_for_existing_process(child.id());
    let stdin = child.stdin.take().unwrap();
    thread::scope(|scope| {
        let owner = &owner;
        let worker = scope.spawn(move || {
            let child_fd = child_fd.unwrap();
            let result = serve(
                owner,
                &socket,
                child_fd.as_raw_fd().unwrap(),
                &AtomicBool::new(false),
                #[cfg(nagi_dev_local_ai)]
                None,
            );
            owner.choice.answering_ended();
            result
        });
        let mut end = HomeEnd::new();
        let request = end.send(&mut home, &open("org.nagi.notes"));
        let until = Instant::now() + MARGIN;
        let question = loop {
            if let Some(question) = owner.choice.question() {
                break Some(question);
            }
            if Instant::now() >= until {
                break None;
            }
            thread::sleep(Duration::from_millis(2));
        };
        drop(stdin);
        let status = child.wait().unwrap();
        assert_eq!(status.code(), Some(exit_code), "the fixture exited on EOF");
        request.unwrap();
        let (number, _) = question.expect("open was pending before the child exited");
        assert!(end.receive(&mut home).is_err());
        assert_eq!(
            worker.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        owner
            .choice
            .answer(number, Some(Shell::Notes), Instant::now());
        assert_eq!(owner.choice.take(Some(0)), None);
    });
}

static MOCK_RESOURCE_SEARCH: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_slow_provider_leaves_the_completed_provider_available() {
    use nagi_home_owner_channel::FoundKind;
    let _serial = MOCK_RESOURCE_SEARCH.lock().unwrap();
    for (slow, fast, kind) in [
        (SearchTarget::Files, SearchTarget::Notes, FoundKind::Note),
        (SearchTarget::Notes, SearchTarget::Files, FoundKind::File),
    ] {
        let (release, release_rx) = channel();
        let (cancelled, cancelled_rx) = channel();
        let release_rx = std::sync::Mutex::new(release_rx);
        let row = FoundItem {
            object_id: "completed".into(),
            title: "Completed resource".into(),
            title_cut: false,
            kind,
            location: String::new(),
            location_cut: false,
            modified_unix_seconds: None,
            app_id: fast.owner_app_id().into(),
        };
        let completed = row.clone();
        let lookup: Arc<ResourceLookup> = Arc::new(move |_, target, cancel| {
            if target == slow {
                let _ = release_rx.lock().unwrap().recv();
                let _ = cancelled.send(cancel.load(Ordering::Acquire));
                return ResourceResult::unavailable(&[slow]);
            }
            ResourceResult {
                items: vec![completed.clone()],
                ..ResourceResult::unavailable(&[])
            }
        });
        let mut fixture = Fixture::with_lookup(
            Some(apps()),
            |_| GrantCheck::ConsentRequired,
            |_| {},
            Some(lookup),
        );
        fixture.send(HomeOperation::Search {
            text: "completed".into(),
            targets: vec![SearchTarget::Files, SearchTarget::Notes],
        });
        let reply = fixture.receive().unwrap();
        release.send(()).unwrap();
        assert!(cancelled_rx.recv_timeout(5 * SECOND).unwrap());
        assert_eq!(
            reply,
            Some(HomeResult::Found {
                items: vec![row],
                unavailable: vec![slow]
            })
        );
        wait_for_resource_slot(slow);
    }
}

#[test]
fn home_app_open_stays_available_during_or_after_a_resource_lookup() {
    let _serial = MOCK_RESOURCE_SEARCH.lock().unwrap();
    check_open_with_blocked_resource_lookup(true);
    check_open_with_blocked_resource_lookup(false);
}

fn check_open_with_blocked_resource_lookup(overtake: bool) {
    let (started, started_rx) = channel();
    let (release, release_rx) = channel();
    let (cancelled, cancelled_rx) = channel();
    let release_rx = std::sync::Mutex::new(release_rx);
    let lookup: Arc<ResourceLookup> = Arc::new(move |_, target, cancel| {
        started.send(()).unwrap();
        let _ = release_rx.lock().unwrap().recv();
        let _ = cancelled.send(cancel.load(Ordering::Acquire));
        ResourceResult::unavailable(&[target])
    });
    let mut fixture = Fixture::with_lookup(
        Some(apps()),
        |_| GrantCheck::ConsentRequired,
        |_| {},
        Some(lookup),
    );
    fixture.send(HomeOperation::Search {
        text: "report".into(),
        targets: vec![SearchTarget::Files],
    });
    started_rx.recv_timeout(5 * SECOND).unwrap();
    if !overtake {
        assert_eq!(
            fixture.receive().unwrap(),
            Some(HomeResult::Found {
                items: Vec::new(),
                unavailable: vec![SearchTarget::Files],
            }),
        );
    }
    fixture.send(open("org.nagi.files"));
    if overtake {
        assert_eq!(fixture.receive().unwrap(), None);
    }
    let (number, destination) = fixture.question();
    assert_eq!(destination, Destination::App("org.nagi.files".into()));
    fixture
        .choice
        .answer(number, Some(Shell::Files), Instant::now());
    assert_eq!(fixture.receive().unwrap(), Some(HomeResult::OpenAccepted));
    assert!(fixture.answering_result().is_ok());
    assert_eq!(fixture.choice.take(Some(0)), Some(Shell::Files));
    release.send(()).unwrap();
    assert!(cancelled_rx.recv_timeout(5 * SECOND).unwrap());
    wait_for_resource_slot(SearchTarget::Files);
}

fn wait_for_resource_slot(target: SearchTarget) {
    let started = Instant::now();
    while search_slot(target).load(Ordering::Acquire) {
        assert!(started.elapsed() < SECOND);
        thread::yield_now();
    }
}

#[test]
fn a_rejected_provider_result_does_not_break_app_open() {
    use nagi_home_owner_channel::FoundKind;

    let mut wire = Vec::new();
    let search = HomeOperation::Search {
        text: "report".into(),
        targets: vec![SearchTarget::Files],
    };
    let mut home = HomeEnd::new();
    let mut owner = OwnerEnd::new();
    home.send(&mut wire, &search).unwrap();
    assert_eq!(owner.receive(&mut wire.as_slice()).unwrap(), search);

    wire.clear();
    let wrong_source = HomeResult::Found {
        items: vec![FoundItem {
            object_id: "other-source".into(),
            kind: FoundKind::Note,
            title: "Not requested".into(),
            title_cut: false,
            location: String::new(),
            location_cut: false,
            modified_unix_seconds: None,
            app_id: SearchTarget::Notes.owner_app_id().into(),
        }],
        unavailable: Vec::new(),
    };
    reply_resource_search(&mut owner, &mut wire, &wrong_source, &[SearchTarget::Files]).unwrap();
    assert_eq!(
        home.receive(&mut wire.as_slice()).unwrap(),
        Some(HomeResult::Found {
            items: Vec::new(),
            unavailable: vec![SearchTarget::Files],
        }),
    );

    wire.clear();
    let app = open("org.nagi.files");
    home.send(&mut wire, &app).unwrap();
    assert_eq!(owner.receive(&mut wire.as_slice()).unwrap(), app);
    wire.clear();
    owner.reply(&mut wire, &HomeResult::OpenAccepted).unwrap();
    assert_eq!(
        home.receive(&mut wire.as_slice()).unwrap(),
        Some(HomeResult::OpenAccepted),
    );
}

#[test]
fn missing_local_ai_leaves_files_available_on_the_same_home_channel() {
    use nagi_home_owner_channel::LocalAiOperation;

    let mut fixture = Fixture::new();
    assert_eq!(
        fixture.call(HomeOperation::LocalAi(LocalAiOperation::Start {
            prompt: "test question".into(),
        })),
        HomeResult::LocalAi(LocalAiResult::Unavailable),
    );
    assert!(fixture.choice.question().is_none());
    assert_eq!(
        fixture.call(HomeOperation::ListApps),
        HomeResult::Apps { apps: apps() },
    );

    fixture.send(open("org.nagi.files"));
    let (number, destination) = fixture.question();
    assert_eq!(destination, Destination::App("org.nagi.files".into()));
    fixture
        .choice
        .answer(number, Some(Shell::Files), Instant::now());
    assert_eq!(fixture.receive().unwrap(), Some(HomeResult::OpenAccepted));
    assert!(fixture.answering_result().is_ok());
    assert_eq!(fixture.choice.take(Some(0)), Some(Shell::Files));
    assert_eq!(fixture.choice.take(Some(0)), None);
}

// Opening an app.

/// U-1: Home may close its screen and exit as soon as it read the answer.
#[test]
fn an_accepted_app_is_opened_once_after_home_exits() {
    let mut fixture = Fixture::new();
    fixture.send(open("org.nagi.files"));
    let (number, id) = fixture.question();
    assert_eq!(id, Destination::App("org.nagi.files".into()));
    assert!(!fixture.choice.is_held());
    let now = Instant::now();
    fixture.choice.answer(number, Some(Shell::Files), now);
    assert_eq!(fixture.receive().unwrap(), Some(HomeResult::OpenAccepted));
    assert!(fixture.answering_result().is_ok());
    // The worker has ended, which does not take the choice back.
    assert!(!fixture.choice.is_unsettled());
    assert!(fixture.choice.exit_limit().unwrap() > Instant::now() + SECOND);
    assert_eq!(fixture.choice.take(Some(0)), Some(Shell::Files));
    assert_eq!(fixture.choice.take(Some(0)), None);
}

/// U-1, with the worker stopped between writing the answer and noting it. The
/// screen, and then the child, end in that gap.
#[test]
fn a_home_that_is_faster_than_the_worker_keeps_its_choice() {
    for child_ends_too in [false, true] {
        let choice = Choice::new();
        let number = choice
            .ask(Destination::App("org.nagi.notes".into()))
            .unwrap();
        let start = Instant::now();
        choice.answer(number, Some(Shell::Notes), start);
        assert_eq!(choice.verdict(number, Duration::ZERO), Verdict::Approved);
        assert_eq!(choice.exit_limit(), Some(start + 2 * SECOND));
        assert!(choice.begin_delivery(start, ANSWER_LIMIT));
        // The answer is written here, and Home reads it.
        if child_ends_too {
            assert!(choice.is_unsettled(), "the launch thread must still wait");
        }
        choice.answer_written(start + 2 * MARGIN);
        choice.answering_ended();
        assert!(!choice.is_unsettled());
        assert_eq!(choice.take(Some(0)), Some(Shell::Notes));
    }
}

/// U-2, as far as the choice decides it.
#[test]
fn a_home_that_does_not_end_well_opens_nothing() {
    for (exit_code, opens) in [(Some(0), true), (Some(1), false), (None, false)] {
        let choice = held(true);
        assert_eq!(choice.take(exit_code).is_some(), opens, "{exit_code:?}");
        assert_eq!(choice.take(Some(0)), None);
    }
    // Home was not told, as far as PID 1 knows.
    assert_eq!(held(false).take(Some(0)), None);
}

#[test]
fn deadline_is_checked_again_after_session_revalidation_before_writing() {
    struct DelayedSession {
        checks: Cell<usize>,
        deadline: Instant,
    }

    impl LiveSession for DelayedSession {
        fn with_live<R>(&self, effect: impl FnOnce() -> R) -> io::Result<R> {
            let checks = self.checks.get() + 1;
            self.checks.set(checks);
            if checks == 2 {
                // The socket is already writable when revalidation starts.
                while Instant::now() < self.deadline {
                    thread::sleep(self.deadline.saturating_duration_since(Instant::now()));
                }
            }
            Ok(effect())
        }
    }

    let (mut home, socket) = UnixStream::pair().unwrap();
    home.set_nonblocking(true).unwrap();
    socket.set_nonblocking(true).unwrap();
    let (child, _peer) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + MARGIN;
    let session = DelayedSession {
        checks: Cell::new(0),
        deadline,
    };
    let mut io = OwnerIo {
        socket: &socket,
        child_fd: child.as_raw_fd(),
        stopped: &AtomicBool::new(false),
        session: &session,
        deadline,
        next_may_come: false,
    };
    let result = io.write(b"reply");
    assert_eq!(session.checks.get(), 2);
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(
        home.read(&mut [0]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

/// U-3: the answer cannot be written, because Home does not read or is gone.
#[test]
fn an_answer_that_was_not_written_opens_nothing() {
    let fill = |mut socket: &UnixStream| while socket.write(&[0; 4096]).is_ok() {};
    let grant = |_: &[u8]| GrantCheck::ConsentRequired;
    let mut stuck = Fixture::with(Some(apps()), grant, fill);
    stuck.send(open("org.nagi.notes"));
    let (number, _) = stuck.question();
    let approved = Instant::now();
    stuck.choice.answer(number, Some(Shell::Notes), approved);
    assert!(stuck.choice.is_unsettled());
    stuck.assert_dropped();
    let took = approved.elapsed();
    assert!(
        took >= SECOND - MARGIN && took < SECOND + MARGIN,
        "{took:?}"
    );

    let mut gone = Fixture::with(Some(apps()), grant, fill);
    gone.send(open("org.nagi.notes"));
    let (number, _) = gone.question();
    let now = Instant::now();
    gone.choice.answer(number, Some(Shell::Notes), now);
    gone.home = UnixStream::pair().unwrap().0;
    gone.assert_dropped();
    assert!(now.elapsed() < MARGIN);
}

/// The launch thread does not wait for the worker without a limit.
#[test]
fn a_choice_that_is_never_settled_is_dropped() {
    let choice = Choice::new();
    let number = choice
        .ask(Destination::App("org.nagi.notes".into()))
        .unwrap();
    let start = Instant::now();
    choice.answer(number, Some(Shell::Notes), start);
    assert_eq!(choice.exit_limit(), Some(start + 2 * SECOND));
    choice.cancel();
    // The worker comes back too late.
    choice.answer_written(start + 2 * SECOND);
    assert_eq!(choice.verdict(number, Duration::ZERO), Verdict::Dropped);
    assert_eq!(choice.take(Some(0)), None);
}

/// U-4, as far as the choice decides it, and a screen that ends early.
#[test]
fn a_cancelled_choice_opens_nothing() {
    type Step = fn(&Choice<Shell>, u64);
    let steps: [Step; 4] = [
        |_, _| {},
        |choice, number| choice.answer(number, None, Instant::now()),
        |choice, number| choice.answer(number, Some(Shell::Notes), Instant::now()),
        |choice, number| {
            let now = Instant::now();
            choice.answer(number, Some(Shell::Notes), now);
            assert!(choice.begin_delivery(now, ANSWER_LIMIT));
            choice.answer_written(now);
        },
    ];
    for (index, step) in steps.into_iter().enumerate() {
        let choice = Choice::new();
        let number = choice
            .ask(Destination::App("org.nagi.notes".into()))
            .unwrap();
        step(&choice, number);
        choice.cancel();
        assert_eq!(choice.verdict(number, SECOND), Verdict::Dropped);
        choice.answer(number, Some(Shell::Notes), Instant::now());
        choice.answer_written(Instant::now());
        assert!(!choice.is_held());
        assert_eq!(choice.ask(Destination::App("org.nagi.files".into())), None);
        assert_eq!(choice.take(Some(0)), None);

        // When the screen ends, only a held choice survives.
        let choice = Choice::new();
        let number = choice
            .ask(Destination::App("org.nagi.notes".into()))
            .unwrap();
        step(&choice, number);
        assert_eq!(choice.exit_limit().is_some(), index >= 2);
        // When the worker ends, only one that Home was told about does.
        choice.answering_ended();
        assert_eq!(choice.is_held(), index == 3);
    }
}

/// U-6: a check that takes too long is a refusal, and the next one works.
#[test]
fn a_late_check_is_a_refusal_and_changes_nothing_later() {
    let mut fixture = Fixture::new();
    let asked = Instant::now();
    let refused = fixture.call(open("org.nagi.notes"));
    let took = asked.elapsed();
    assert_eq!(refused, HomeResult::OpenRefused);
    assert!(took >= SECOND && took < SECOND + MARGIN, "{took:?}");
    assert_eq!(fixture.choice.question(), None);

    // The late approval of Notes must not become an approval of Files.
    fixture.send(open("org.nagi.files"));
    let (number, id) = fixture.question();
    let now = Instant::now();
    fixture.choice.answer(number - 1, Some(Shell::Notes), now);
    assert_eq!(fixture.choice.question(), Some((number, id)));
    fixture.choice.answer(number, None, now);
    assert_eq!(fixture.receive().unwrap(), Some(HomeResult::OpenRefused));

    fixture.send(open("org.nagi.files"));
    let (number, _) = fixture.question();
    fixture.choice.answer(number, Some(Shell::Files), now);
    assert_eq!(fixture.receive().unwrap(), Some(HomeResult::OpenAccepted));
    assert!(fixture.answering_result().is_ok());
    assert_eq!(fixture.choice.take(Some(0)), Some(Shell::Files));
}

/// U-6: whichever takes the lock first decides, for both sides.
#[test]
fn the_deadline_and_an_approval_never_disagree() {
    let choice = Choice::new();
    let number = choice
        .ask(Destination::App("org.nagi.notes".into()))
        .unwrap();
    choice.answer(number, Some(Shell::Notes), Instant::now());
    assert_eq!(choice.give_up(number), Verdict::Approved);
    assert!(choice.is_held());

    let choice = Choice::new();
    let number = choice
        .ask(Destination::App("org.nagi.notes".into()))
        .unwrap();
    assert_eq!(choice.give_up(number), Verdict::Refused);
    choice.answer(number, Some(Shell::Notes), Instant::now());
    assert!(!choice.is_held());

    for _ in 0..200 {
        let choice = Arc::new(Choice::new());
        let number = choice
            .ask(Destination::App("org.nagi.notes".into()))
            .unwrap();
        let launch = Arc::clone(&choice);
        let answered = thread::spawn(move || {
            launch.answer(number, Some(Shell::Notes), Instant::now());
        });
        let told = choice.give_up(number);
        answered.join().unwrap();
        assert_eq!(told == Verdict::Approved, choice.is_held());
        assert_ne!(told, Verdict::Waiting);
    }
}

// The launch thread.

const LIVE: ApplicationChildState = ApplicationChildState::Live;
const EXITED: ApplicationChildState = ApplicationChildState::Exited;

fn idle() -> bool {
    thread::sleep(Duration::from_millis(2));
    true
}

#[test]
#[cfg(feature = "linux-notes-app")]
fn a_note_destination_survives_only_the_accepted_home_exit() {
    use nagi_model::ObjectId;

    let target = ObjectId(42);
    for exit in [0, 1] {
        let choice = Choice::new();
        let number = choice.ask(Destination::Note(target)).unwrap();
        assert!(answer_question(&choice, |destination| {
            match destination {
                Destination::Note(id) if *id == target => Some(*id),
                _ => None,
            }
        }));
        assert_eq!(choice.verdict(number, Duration::ZERO), Verdict::Approved);
        let now = Instant::now();
        assert!(choice.begin_delivery(now, ANSWER_LIMIT));
        choice.answer_written(now);
        assert_eq!(choice.take(Some(exit)), (exit == 0).then_some(target));
        assert_eq!(choice.take(Some(0)), None);
    }
}

/// A choice that is held, and that Home was told about if `written`.
fn held(written: bool) -> Choice<Shell> {
    let choice = Choice::new();
    choice
        .ask(Destination::App("org.nagi.notes".into()))
        .unwrap();
    assert!(answer_question(&choice, |_| Some(Shell::Notes)));
    if written {
        let now = Instant::now();
        assert!(choice.begin_delivery(now, ANSWER_LIMIT));
        choice.answer_written(now);
    }
    choice
}

#[test]
fn the_launch_thread_checks_each_question_once() {
    let choice = Choice::new();
    assert!(!answer_question(&choice, |_| panic!("nothing was asked")));

    let number = choice
        .ask(Destination::App("org.nagi.files".into()))
        .unwrap();
    let mut asked = None;
    assert!(!answer_question(&choice, |id| {
        asked = Some(id.clone());
        None
    }));
    assert_eq!(asked, Some(Destination::App("org.nagi.files".into())));
    assert!(!answer_question(&choice, |_| panic!("already answered")));
    assert_eq!(choice.verdict(number, SECOND), Verdict::Refused);

    choice
        .ask(Destination::App("org.nagi.files".into()))
        .unwrap();
    assert!(answer_question(&choice, |_| Some(Shell::Files)));
    assert!(answer_question(&choice, |_| panic!("already answered")));
}

/// U-5: Home reads no keys, so the queue stays full and one more key waits. A
/// refused and an accepted app are still answered in time, and once an app is
/// held, no key is sent even if there is room again.
#[test]
fn a_full_key_queue_does_not_delay_the_answer() {
    let key = |code| AppKey {
        code,
        pressed: true,
        monotonic_ns: None,
    };
    let (keys, queued) = sync_channel(16);
    for code in 0..16 {
        keys.try_send(key(code)).unwrap();
    }
    let mut input = AppKeyInput::default();
    input.queue(key(16));

    let mut home = Fixture::new();
    let choice = Arc::clone(&home.choice);
    let launch = thread::spawn(move || {
        let started = Instant::now();
        let check = |destination: &Destination| {
            matches!(destination, Destination::App(id) if id == "org.nagi.notes")
                .then_some(Shell::Notes)
        };
        while let Some(sent) = take_turn(&choice, check, || true, || input.flush(&keys)) {
            assert_eq!(sent, Ok(false), "the queue must stay full");
            assert!(started.elapsed() < 5 * SECOND, "no app was held");
            thread::park_timeout(Duration::from_millis(10));
        }
        (input, keys)
    });

    for (id, answer) in [
        ("org.nagi.files", HomeResult::OpenRefused),
        ("org.nagi.notes", HomeResult::OpenAccepted),
    ] {
        let asked = Instant::now();
        assert_eq!(home.call(open(id)), answer);
        assert!(asked.elapsed() < MARGIN, "{:?}", asked.elapsed());
    }

    let (mut input, keys) = launch.join().unwrap();
    assert_eq!(queued.try_recv(), Ok(key(0)));
    let sent = take_turn(&home.choice, |_| None, || true, || input.flush(&keys));
    assert_eq!(sent, None);
    assert!(queued.try_iter().map(|key| key.code).eq(1..16));
}

/// U-5: drawing has no time limit and can fail, so the question comes first.
#[test]
fn a_question_is_answered_before_a_frame_is_drawn() {
    // Held: the frame that has already arrived is not drawn.
    let choice = Choice::new();
    choice
        .ask(Destination::App("org.nagi.notes".into()))
        .unwrap();
    let draw = || panic!("Home shows no new frame");
    let keys = || panic!("Home gets no more keys");
    let notes = |_: &Destination| Some(Shell::Notes);
    assert_eq!(take_turn(&choice, notes, draw, keys), None::<()>);
    assert!(choice.is_held());

    // Refused: Home knows before the frame is drawn, even if that fails.
    for drawn in [true, false] {
        let choice: Choice<Shell> = Choice::new();
        let number = choice
            .ask(Destination::App("org.nagi.files".into()))
            .unwrap();
        let draw = || {
            let verdict = choice.verdict(number, Duration::ZERO);
            assert_eq!(verdict, Verdict::Refused);
            drawn
        };
        let sent = take_turn(&choice, |_| None, draw, || "keys");
        assert_eq!(sent, drawn.then_some("keys"));
    }

    // Asked while a frame is drawn: answered before the keys are sent, and also
    // if drawing fails. The choice then survives the wait for Home.
    for drawn in [true, false] {
        let choice = Choice::new();
        let draw = || {
            choice
                .ask(Destination::App("org.nagi.notes".into()))
                .is_some()
                && drawn
        };
        assert_eq!(take_turn(&choice, notes, draw, keys), None::<()>);
        assert!(choice.is_held());
        let now = Instant::now();
        assert!(choice.begin_delivery(now, ANSWER_LIMIT));
        choice.answer_written(now);
        assert!(wait_for_exit(&choice, || true, || EXITED, idle));
        assert_eq!(choice.take(Some(0)), Some(Shell::Notes));
    }
}

/// U-5, with the worker: a frame that takes longer than the check may take does
/// not turn an app that can be opened into a refusal.
#[test]
fn a_slow_frame_does_not_refuse_the_app() {
    let mut home = Fixture::new();
    home.send(open("org.nagi.notes"));
    while home.choice.question().is_none() {
        thread::sleep(Duration::from_millis(1));
    }
    let slow = || {
        thread::sleep(SECOND + MARGIN);
        true
    };
    let sent = take_turn(&home.choice, |_| Some(Shell::Notes), slow, || ());
    assert_eq!(sent, None);
    assert_eq!(home.receive().unwrap(), Some(HomeResult::OpenAccepted));
}

/// U-6: an app asked for while a frame is drawn for too long is refused, and
/// nothing is held. The channel goes on, and the next try opens the app.
#[test]
fn an_app_asked_for_during_a_slow_frame_can_be_asked_for_again() {
    let mut home = Fixture::new();
    let choice = Arc::clone(&home.choice);
    let notes = |_: &Destination| Some(Shell::Notes);
    let slow = || {
        home.send(open("org.nagi.notes"));
        thread::sleep(SECOND + MARGIN);
        true
    };
    assert_eq!(take_turn(&choice, notes, slow, || "keys"), Some("keys"));
    assert!(!choice.is_held());
    assert_eq!(home.receive().unwrap(), Some(HomeResult::OpenRefused));

    home.send(open("org.nagi.notes"));
    home.question();
    assert_eq!(take_turn(&choice, notes, || true, || "keys"), None);
    assert_eq!(home.receive().unwrap(), Some(HomeResult::OpenAccepted));
}

/// U-1, with both threads: Home exits before or after the answer is noted.
#[test]
fn the_choice_survives_until_home_exited() {
    for exits_first in [true, false] {
        let choice = Arc::new(held(false));
        assert!(choice.begin_delivery(Instant::now(), ANSWER_LIMIT));
        let exited = Arc::new(AtomicBool::new(exits_first));
        let (worker_choice, child) = (Arc::clone(&choice), Arc::clone(&exited));
        let worker = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            worker_choice.answer_written(Instant::now());
            worker_choice.answering_ended();
            thread::sleep(Duration::from_millis(100));
            child.store(true, Ordering::SeqCst);
        });
        let child = || match exited.load(Ordering::SeqCst) {
            true => EXITED,
            false => LIVE,
        };
        assert!(wait_for_exit(&choice, || true, child, idle));
        assert!(!choice.is_unsettled());
        worker.join().unwrap();
        assert_eq!(choice.take(Some(0)), Some(Shell::Notes));
    }
}

/// U-2: ship the exit result from the observed Home child into the held choice.
#[test]
fn real_home_child_status_starts_the_chosen_app_only_after_a_clean_exit() {
    use super::super::{application_child_state_from_poll, poll_fd_is_quiet};
    use nagi_init_spawn_contract::test_pidfd_for_existing_process;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};

    for (script, exit_code, signal, expected) in [
        ("read -r line; exit 0", Some(0), None, Some(Shell::Notes)),
        ("read -r line; exit 1", Some(1), None, None),
        (
            "read -r line; kill -TERM $$",
            None,
            Some(libc::SIGTERM),
            None,
        ),
    ] {
        let choice = held(true);
        let mut home = Command::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let input = home.stdin.take().unwrap();
        let pidfd = test_pidfd_for_existing_process(home.id()).unwrap();
        let fd = pidfd.as_raw_fd().unwrap();
        let observe = || application_child_state_from_poll(poll_fd_is_quiet(fd));
        let before = observe();
        drop(input);
        let exited = wait_for_exit(&choice, || true, observe, idle);
        let status = home.wait().unwrap();

        assert!(matches!(before, ApplicationChildState::Live));
        assert!(exited);
        assert_eq!((status.code(), status.signal()), (exit_code, signal));
        assert_eq!(choice.take(status.code()), expected);
        assert_eq!(choice.take(status.code()), None);
    }
}

#[test]
fn a_successful_sibling_exit_does_not_release_a_choice_held_for_home() {
    use super::super::{application_child_state_from_poll, poll_fd_is_quiet};
    use nagi_init_spawn_contract::test_pidfd_for_existing_process;
    use std::process::{Command, Stdio};

    let choice = held(true);
    let mut home = Command::new("/bin/sh")
        .args(["-c", "read -r line; exit 0"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let input = home.stdin.take().unwrap();
    let pidfd = test_pidfd_for_existing_process(home.id()).unwrap();
    let fd = pidfd.as_raw_fd().unwrap();
    let observe = || application_child_state_from_poll(poll_fd_is_quiet(fd));

    let sibling = Command::new("/bin/sh").args(["-c", "exit 0"]).status();
    let after_sibling = observe();
    let held_after_sibling = choice.is_held();
    drop(input);
    let home_exited = wait_for_exit(&choice, || true, observe, idle);
    let status = home.wait().unwrap();

    assert!(sibling.unwrap().success());
    assert!(matches!(after_sibling, ApplicationChildState::Live));
    assert!(held_after_sibling);
    assert!(home_exited);
    assert_eq!(choice.take(status.code()), Some(Shell::Notes));
    assert_eq!(choice.take(status.code()), None);
}

#[test]
fn a_clean_exit_after_the_first_expired_poll_does_not_release_the_choice() {
    use super::super::{application_child_state_from_poll, poll_fd_is_quiet};
    use nagi_init_spawn_contract::test_pidfd_for_existing_process;
    use std::process::{Command, Stdio};

    let choice = Choice::new();
    let question = choice
        .ask(Destination::App("org.nagi.notes".into()))
        .unwrap();
    let now = Instant::now();
    let delivered = now - 10 * SECOND;
    choice.answer(question, Some(Shell::Notes), delivered);
    assert!(choice.begin_delivery(delivered, ANSWER_LIMIT));
    choice.answer_written(delivered);
    assert!(choice.exit_limit().unwrap() < now);

    let mut home = Command::new("/bin/sh")
        .args(["-c", "read -r line; exit 0"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let input = home.stdin.take().unwrap();
    let pidfd = test_pidfd_for_existing_process(home.id()).unwrap();
    let fd = pidfd.as_raw_fd().unwrap();
    let first_observation = Cell::new(None);
    let idle = Cell::new(false);
    let exited = wait_for_exit(
        &choice,
        || true,
        || {
            let observed = application_child_state_from_poll(poll_fd_is_quiet(fd));
            first_observation.set(Some(matches!(observed, ApplicationChildState::Live)));
            observed
        },
        || {
            idle.set(true);
            false
        },
    );
    drop(input);
    let status = home.wait().unwrap();

    assert_eq!(first_observation.get(), Some(true));
    assert!(!idle.get());
    assert!(!exited);
    assert_eq!(status.code(), Some(0));
    assert_eq!(choice.take(status.code()), None);
}

#[test]
fn delivery_that_crosses_the_approval_deadline_keeps_the_choice() {
    let choice = Choice::new();
    let number = choice
        .ask(Destination::App("org.nagi.notes".into()))
        .unwrap();
    let approved = Instant::now() - 2 * SECOND;
    choice.answer(number, Some(Shell::Notes), approved);
    assert!(choice.begin_delivery(approved + 2 * SECOND - MARGIN, ANSWER_LIMIT));
    let looks = Cell::new(0);
    let child = || {
        looks.set(looks.get() + 1);
        if looks.get() == 1 {
            choice.answer_written(Instant::now());
            LIVE
        } else {
            EXITED
        }
    };
    assert!(wait_for_exit(&choice, || true, child, || true));
    assert_eq!(choice.take(Some(0)), Some(Shell::Notes));
    assert_eq!(choice.take(Some(0)), None);
}

#[test]
fn a_cancelled_approval_cannot_begin_delivery() {
    let now = Instant::now();
    let choice = Choice::new();
    let number = choice
        .ask(Destination::App("org.nagi.notes".into()))
        .unwrap();
    choice.answer(number, Some(Shell::Notes), now);
    choice.cancel();
    assert!(!choice.begin_delivery(now, ANSWER_LIMIT));
    assert_eq!(choice.take(Some(0)), None);
}

#[test]
fn a_stalled_delivery_is_dropped_at_its_last_deadline() {
    let now = Instant::now();
    let choice = Choice::new();
    let number = choice
        .ask(Destination::App("org.nagi.notes".into()))
        .unwrap();
    let started = now - 2 * SECOND;
    choice.answer(number, Some(Shell::Notes), started);
    assert!(choice.begin_delivery(started, ANSWER_LIMIT));
    assert!(choice.exit_limit().unwrap() < now);
    assert!(!wait_for_exit(&choice, || true, || EXITED, || true));
    choice.answer_written(now);
    assert_eq!(choice.take(Some(0)), None);
}

#[test]
fn delivery_is_dropped_on_safety_stop_or_write_failure() {
    for failed_write in [false, true] {
        let now = Instant::now();
        let choice = Choice::new();
        let number = choice
            .ask(Destination::App("org.nagi.notes".into()))
            .unwrap();
        choice.answer(number, Some(Shell::Notes), now);
        assert!(choice.begin_delivery(now, ANSWER_LIMIT));
        assert!(!choice.begin_delivery(now, ANSWER_LIMIT));
        if failed_write {
            choice.answering_ended();
        } else {
            assert!(!wait_for_exit(&choice, || false, || LIVE, || true));
        }
        choice.answer_written(now);
        assert_eq!(choice.take(Some(0)), None);
    }
}

fn delivered_at(written: Instant) -> Choice<Shell> {
    let choice = Choice::new();
    let number = choice
        .ask(Destination::App("org.nagi.notes".into()))
        .unwrap();
    choice.answer(number, Some(Shell::Notes), written);
    assert!(choice.begin_delivery(written, ANSWER_LIMIT));
    choice.answer_written(written);
    choice
}

/// U-2: a Home that does not exit is stopped after two seconds.
#[test]
fn the_wait_for_home_is_limited() {
    for written in [true, false] {
        let choice = held(written);
        let started = Instant::now();
        assert!(!wait_for_exit(&choice, || true, || LIVE, idle));
        let took = started.elapsed();
        assert!(
            took >= 2 * SECOND - MARGIN && took < 2 * SECOND + MARGIN,
            "{took:?}"
        );
        assert_eq!(choice.take(Some(0)), None);
    }
}

/// U-2: Home exits just before the limit, and the launch thread looks only
/// after it. A Home that has not exited by that look is too late.
#[test]
fn an_exit_just_before_the_limit_counts() {
    for exits in [true, false] {
        // 50 ms are left.
        let choice = delivered_at(Instant::now() - (2 * SECOND - Duration::from_millis(50)));
        let exited = Cell::new(false);
        let looks = Cell::new(0);
        let child = || {
            looks.set(looks.get() + 1);
            if exited.get() {
                return EXITED;
            }
            // Home exits right after this look, which itself ends too late.
            exited.set(exits);
            thread::sleep(Duration::from_millis(100));
            LIVE
        };
        assert_eq!(wait_for_exit(&choice, || true, child, idle), exits);
        assert_eq!(looks.get(), 2, "one look follows the limit");
        assert_eq!(choice.take(Some(0)).is_some(), exits);
    }

    // The launch thread was held up before its first look.
    let choice = delivered_at(Instant::now() - 3 * SECOND);
    assert!(wait_for_exit(&choice, || true, || EXITED, idle));

    // A lost Session still wins over an exit.
    let choice = delivered_at(Instant::now() - 3 * SECOND);
    assert!(!wait_for_exit(&choice, || false, || EXITED, idle));
    assert_eq!(choice.take(Some(0)), None);
}

#[test]
fn home_must_have_exited_on_the_first_lookup_after_slow_revalidation() {
    for exited_at_first_lookup in [false, true] {
        let choice = delivered_at(Instant::now() - (2 * SECOND - MARGIN));
        let deadline = choice.exit_limit().unwrap();
        let revalidate = || {
            thread::sleep(deadline.saturating_duration_since(Instant::now()));
            true
        };
        let looks = Cell::new(0);
        let child = || {
            assert!(Instant::now() >= deadline);
            looks.set(looks.get() + 1);
            if exited_at_first_lookup || looks.get() > 1 {
                EXITED
            } else {
                LIVE
            }
        };
        assert_eq!(
            wait_for_exit(&choice, revalidate, child, || true),
            exited_at_first_lookup
        );
        assert_eq!(looks.get(), 1);
        assert_eq!(
            choice.take(Some(0)),
            exited_at_first_lookup.then_some(Shell::Notes)
        );
    }
}

/// U-4: a lost Session or login, an unknown child and a broken keyboard end the
/// wait at once, whether or not Home was told.
#[test]
fn the_wait_ends_at_once_when_anything_is_lost() {
    for written in [true, false] {
        for lost in ["session", "child", "input"] {
            let choice = held(written);
            if !written {
                assert!(choice.begin_delivery(Instant::now(), ANSWER_LIMIT));
            }
            let started = Instant::now();
            let turns = Cell::new(0);
            let works = |part| turns.get() < 3 || part != lost;
            let live = || {
                turns.set(turns.get() + 1);
                works("session")
            };
            let child = || match works("child") {
                true => LIVE,
                false => ApplicationChildState::Unknown,
            };
            let exited = wait_for_exit(&choice, live, child, || works("input") && idle());
            assert!(!exited, "{lost}");
            assert!(started.elapsed() < MARGIN, "{lost}");
            assert_eq!(choice.take(Some(0)), None, "{lost}");
        }
    }
}

/// Without a held choice, the usual cleanup must not be delayed. An app that is
/// still being checked is no longer opened.
#[test]
fn home_without_a_choice_is_not_waited_for() {
    let choice: Choice<Shell> = Choice::new();
    let number = choice
        .ask(Destination::App("org.nagi.notes".into()))
        .unwrap();
    let never = || panic!("there is nothing to wait for");
    assert!(!wait_for_exit(&choice, never, || LIVE, idle));
    choice.answer(number, Some(Shell::Notes), Instant::now());
    assert!(!choice.is_held());
}

/// Exercises both delivery boundaries through the Home-enabled open_in_turn.
#[test]
fn home_and_its_chosen_app_receive_only_their_own_pointer_input() {
    super::super::pointer::exercise_two_application_pointer_handoff();
}

/// U-1 and U-8: the chosen app is opened once, and nothing is opened from it.
#[test]
fn one_app_is_opened_after_home() {
    let mut opened = Vec::new();
    let result = open_in_turn(Shell::Notes, |app| {
        opened.push(app);
        Ok::<_, ()>(Some(Shell::Files))
    });
    assert_eq!(result, Ok(()));
    assert_eq!(opened, [Shell::Notes, Shell::Files]);

    let mut opened = 0;
    let mut fail = |failing| {
        opened = 0;
        open_in_turn(Shell::Notes, |_| {
            opened += 1;
            if opened == failing {
                return Err(opened);
            }
            Ok((failing != 0).then_some(Shell::Files))
        })
    };
    assert_eq!(fail(0), Ok(()));
    assert_eq!(fail(1), Err(1));
    assert_eq!(fail(2), Err(2));
}
