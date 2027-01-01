//! The product session against the real Desktop side of the surface contract.
#![cfg(all(unix, feature = "linux-product-entry"))]

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nagi_desktop_surface_contract::{
    InputSecurityMode, SurfaceClientConfig, SurfaceClientError, SurfaceInputKind,
    SurfaceOwnerBinding, SurfaceReady, SurfaceServer, DESKTOP_SURFACE_APP_ID,
};
use nagi_home_owner_channel::{
    FoundItem, FoundKind, HomeApp as OwnerApp, HomeOperation, HomeResult, OwnerEnd, SearchTarget,
};
use nagi_home_search::product::{
    run_owner_surface, run_surface, NoAppList, SessionEnd, APP_IDENTIFIER,
};
use nagi_home_search::registry::{AppAvailability, AppDescriptor, IconMetadata, RegistrySnapshot};
use nagi_home_search::{
    AppRegistry, CapabilityContext, CapabilityId, Locale, RegistryError, TypedAction,
};
use nagi_model::AppId;

const ESC: u16 = 1;
const BACKSPACE: u16 = 14;
const TAB: u16 = 15;
const ENTER: u16 = 28;
const LEFT_SHIFT: u16 = 42;
const UP: u16 = 103;
const DOWN: u16 = 108;
/// f
const FILES_INITIAL: u16 = 33;
/// n, o, t, e, s
const NOTES: [u16; 5] = [49, 24, 20, 18, 31];

/// A picture or an end that does not come fails the test instead of hanging it.
const TIMEOUT: Duration = Duration::from_secs(10);

type End = Result<SessionEnd, SurfaceClientError>;

fn surface_pair((max_width, max_height): (u16, u16)) -> (UnixStream, SurfaceServer) {
    let (app_stream, desktop_stream) = UnixStream::pair().unwrap();
    desktop_stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    let ready = SurfaceReady {
        surface_id: 5,
        surface_generation: 2,
        max_width,
        max_height,
    };
    let owner = SurfaceOwnerBinding::new("home-test-session", 40, 3, 5, 2).unwrap();
    let config = SurfaceClientConfig {
        app_id: nagi_sdk::AppId::from_identifier(APP_IDENTIFIER),
        desktop_id: DESKTOP_SURFACE_APP_ID,
        correlation_id: ready.correlation_id(),
    };
    let server = SurfaceServer::new(desktop_stream, owner, config, ready).unwrap();
    (app_stream, server)
}

struct Desktop {
    server: SurfaceServer,
    app: Receiver<End>,
}

impl Desktop {
    fn start(size: (u16, u16), locale: Locale, registry: impl AppRegistry + 'static) -> Self {
        Self::start_with(size, locale, registry, may_find_apps())
    }

    fn start_with(
        (max_width, max_height): (u16, u16),
        locale: Locale,
        registry: impl AppRegistry + 'static,
        capabilities: CapabilityContext,
    ) -> Self {
        let (app_stream, mut server) = surface_pair((max_width, max_height));
        server.initialize().unwrap();
        server.focus(1).unwrap();
        let (ended, app) = channel();
        std::thread::spawn(move || {
            let _ = ended.send(run_surface(
                app_stream,
                locale,
                Arc::new(registry),
                capabilities,
            ));
        });
        Self { server, app }
    }

    fn start_owner(
        (max_width, max_height): (u16, u16),
        locale: Locale,
        owner_stream: UnixStream,
        capabilities: CapabilityContext,
    ) -> Self {
        let timing = (Instant::now(), Duration::ZERO);
        Self::start_owner_at(
            timing,
            (max_width, max_height),
            locale,
            owner_stream,
            capabilities,
        )
    }

    /// The process started at `started`, and the surface takes `connecting` to
    /// answer it.
    fn start_owner_at(
        (started, connecting): (Instant, Duration),
        (max_width, max_height): (u16, u16),
        locale: Locale,
        owner_stream: UnixStream,
        capabilities: CapabilityContext,
    ) -> Self {
        let (app_stream, mut server) = surface_pair((max_width, max_height));
        let (ended, app) = channel();
        std::thread::spawn(move || {
            let _ = ended.send(run_owner_surface(
                started,
                app_stream,
                owner_stream,
                locale,
                capabilities,
            ));
        });
        std::thread::sleep(connecting);
        server.initialize().unwrap();
        server.focus(1).unwrap();
        Self { server, app }
    }

    fn frame(&mut self) -> Vec<u8> {
        while self.server.receive_frame().unwrap() != Some(true) {}
        self.server.presented_frame().unwrap().pixels.clone()
    }

    fn send(&mut self, code: u16, pressed: bool) {
        let key = SurfaceInputKind::Key { code, pressed };
        let sent = self.server.dispatch_input(InputSecurityMode::Ordinary, key);
        assert!(sent.unwrap());
    }

    fn pointer_button(&mut self, button: u16, pressed: bool, x: u16, y: u16) {
        assert!(self
            .server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::PointerButton {
                    button,
                    pressed,
                    x,
                    y,
                },
            )
            .unwrap());
    }

    /// Presses a key and returns the picture it leads to.
    fn press(&mut self, code: u16) -> Vec<u8> {
        self.send(code, true);
        self.frame()
    }

    fn end(self) -> SessionEnd {
        self.app.recv_timeout(TIMEOUT).unwrap().unwrap()
    }
}

fn may_find_apps() -> CapabilityContext {
    CapabilityContext::from_visible_grants([CapabilityId::new("apps.discover").unwrap()])
}

fn app(id: &str, name: &str, order: u16, availability: AppAvailability) -> AppDescriptor {
    let app_id = AppId::from_identifier(id.as_bytes());
    AppDescriptor {
        app_id,
        localization_name_key: String::new(),
        localization_description_key: String::new(),
        manifest_name_fallback: Some(name.to_owned()),
        manifest_description_fallback: Some(name.to_owned()),
        icon: IconMetadata {
            asset_key: id.to_owned(),
            fallback_glyph: 'A',
            accent_rgb: [0; 3],
        },
        launcher_order: order,
        availability,
        launch_capability: None,
        preview_route: None,
        launch_action: TypedAction::LaunchApp { app_id },
    }
}

fn apps() -> RegistrySnapshot {
    let missing = AppAvailability::Unavailable {
        reason_key: "none".to_owned(),
    };
    RegistrySnapshot::new(vec![
        app("org.nagi.notes", "Notes", 1, AppAvailability::NagiRuntime),
        app("org.nagi.files", "Files", 2, AppAvailability::NagiRuntime),
        app("org.nagi.calendar", "Calendar", 3, missing),
    ])
    .unwrap()
}

fn launch(id: &str) -> SessionEnd {
    SessionEnd::Action(TypedAction::LaunchApp {
        app_id: AppId::from_identifier(id.as_bytes()),
    })
}

fn owner_app(id: &str, name: &str) -> OwnerApp {
    OwnerApp {
        id: id.to_owned(),
        name: name.to_owned(),
    }
}

fn picture_from_owner_listing(locale: Locale, result: HomeResult) -> Vec<u8> {
    let (home_owner, mut pidd_one) = UnixStream::pair().unwrap();
    let owner = std::thread::spawn(move || {
        let mut end = OwnerEnd::new();
        assert_eq!(end.receive(&mut pidd_one).unwrap(), HomeOperation::ListApps);
        end.reply(&mut pidd_one, &result).unwrap();
    });
    let mut desktop =
        Desktop::start_owner((640, 480), locale, home_owner, CapabilityContext::default());
    let picture = desktop.frame();
    let Desktop { server, app } = desktop;
    drop(server);
    assert_eq!(
        app.recv_timeout(TIMEOUT).unwrap().unwrap(),
        SessionEnd::SurfaceClosed
    );
    owner.join().unwrap();
    picture
}

/// T-3: the owner's unavailable answer and an installed empty list draw
/// different Home states.
#[test]
fn an_owner_listing_that_is_unavailable_is_not_an_empty_list() {
    for locale in [Locale::EnUs, Locale::JaJp] {
        let unavailable = picture_from_owner_listing(locale, HomeResult::AppsUnavailable);
        let empty = picture_from_owner_listing(locale, HomeResult::Apps { apps: Vec::new() });
        assert_ne!(unavailable, empty, "{}", locale.as_str());
    }
}

// The app launch fixtures answer resource searches with an empty result.
fn next_app_operation(end: &mut OwnerEnd, socket: &mut UnixStream) -> HomeOperation {
    loop {
        match end.receive(socket).unwrap() {
            HomeOperation::Search { .. } => end
                .reply(
                    socket,
                    &HomeResult::Found {
                        items: Vec::new(),
                        unavailable: Vec::new(),
                    },
                )
                .unwrap(),
            operation => return operation,
        }
    }
}

#[test]
fn a_resource_search_distinguishes_waiting_empty_and_unavailable() {
    const KEY_X: u16 = 45;

    let pictures = |disconnect: bool| {
        let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
        pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut desktop = start_owner(home_owner);
        let mut end = OwnerEnd::new();
        assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
        end.reply(
            &mut pid_one,
            &HomeResult::Apps {
                apps: vec![owner_app("org.nagi.files", "Files")],
            },
        )
        .unwrap();
        desktop.frame();
        desktop.press(TAB);
        let pending = desktop.press(KEY_X);
        assert_eq!(
            end.receive(&mut pid_one).unwrap(),
            HomeOperation::Search {
                text: "x".into(),
                targets: vec![SearchTarget::Files],
            }
        );
        if disconnect {
            drop(pid_one);
        } else {
            end.reply(
                &mut pid_one,
                &HomeResult::Found {
                    items: Vec::new(),
                    unavailable: Vec::new(),
                },
            )
            .unwrap();
        }
        let settled = desktop.frame();
        assert!(pending != settled, "settled search did not replace waiting");
        let Desktop { server, app } = desktop;
        drop(server);
        assert_eq!(
            app.recv_timeout(TIMEOUT).unwrap().unwrap(),
            SessionEnd::SurfaceClosed
        );
        settled
    };
    assert!(
        pictures(false) != pictures(true),
        "disconnection looks like zero results"
    );
}

#[test]
fn a_late_resource_answer_cannot_replace_the_current_query() {
    const KEY_X: u16 = 45;
    const KEY_Y: u16 = 21;

    let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
    pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut desktop = start_owner(home_owner);
    let mut end = OwnerEnd::new();
    assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
    end.reply(
        &mut pid_one,
        &HomeResult::Apps {
            apps: vec![owner_app("org.nagi.files", "Files")],
        },
    )
    .unwrap();
    desktop.frame();
    desktop.press(TAB);
    desktop.press(KEY_X);
    assert_eq!(
        end.receive(&mut pid_one).unwrap(),
        HomeOperation::Search {
            text: "x".into(),
            targets: vec![SearchTarget::Files],
        }
    );
    desktop.press(KEY_Y);
    let one_file = |object_id: &str, title: &str| HomeResult::Found {
        items: vec![FoundItem {
            object_id: object_id.into(),
            kind: FoundKind::File,
            title: title.into(),
            title_cut: false,
            location: String::new(),
            location_cut: false,
            modified_unix_seconds: None,
            app_id: SearchTarget::Files.owner_app_id().into(),
        }],
        unavailable: Vec::new(),
    };
    end.reply(&mut pid_one, &one_file("previous-object", "Previous file"))
        .unwrap();
    assert_eq!(
        end.receive(&mut pid_one)
            .expect("the previous answer must not cancel the current search"),
        HomeOperation::Search {
            text: "xy".into(),
            targets: vec![SearchTarget::Files],
        }
    );
    end.reply(&mut pid_one, &one_file("current-object", "Current file"))
        .unwrap();
    desktop.frame();
    desktop.press(DOWN);
    desktop.send(ENTER, true);
    assert_eq!(
        end.receive(&mut pid_one).unwrap(),
        HomeOperation::OpenSearchObject {
            target: SearchTarget::Files,
            object_id: "current-object".into(),
        }
    );
    end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap();
    assert_eq!(desktop.end(), SessionEnd::Opened);
}

#[test]
fn opening_a_listed_app_does_not_wait_for_the_resource_search_reply() {
    open_during_resource_search(false);
}

#[test]
fn opening_a_listed_app_does_not_wait_for_the_rest_of_a_resource_reply() {
    open_during_resource_search(true);
}

fn open_during_resource_search(fragmented: bool) {
    use std::io::Write;
    let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
    pid_one
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut desktop = start_owner(home_owner);
    let mut end = OwnerEnd::new();

    assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
    end.reply(
        &mut pid_one,
        &HomeResult::Apps {
            apps: vec![owner_app("org.nagi.files", "Files")],
        },
    )
    .unwrap();
    desktop.frame();
    desktop.press(TAB);
    desktop.press(FILES_INITIAL);
    desktop.send(FILES_INITIAL, false);
    assert!(matches!(
        end.receive(&mut pid_one).unwrap(),
        HomeOperation::Search { .. }
    ));

    let mut search_reply = Vec::new();
    if fragmented {
        end.reply(
            &mut search_reply,
            &HomeResult::Found {
                items: Vec::new(),
                unavailable: Vec::new(),
            },
        )
        .unwrap();
        // Deliver the header and part of the body. The final bytes will wait
        // until we've read the OpenApp request on the same socket.
        pid_one.write_all(&search_reply[..2]).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        pid_one.write_all(&search_reply[2..6]).unwrap();
        std::thread::sleep(Duration::from_millis(60));
    }
    desktop.press(DOWN);
    desktop.send(ENTER, true);
    let start = Instant::now();
    assert_eq!(
        end.receive(&mut pid_one).unwrap(),
        HomeOperation::OpenApp {
            id: "org.nagi.files".to_owned(),
        },
    );
    eprintln!(
        "Home sent OpenApp after {:.1} ms while search was unanswered",
        start.elapsed().as_secs_f64() * 1000.0
    );
    if fragmented {
        pid_one.write_all(&search_reply[6..]).unwrap();
    } else {
        end.supersede(&mut pid_one).unwrap();
    }
    end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap();
    assert_eq!(desktop.end(), SessionEnd::Opened);
}

#[test]
fn an_owner_listing_enables_searching_for_and_opening_its_apps() {
    let (home_owner, mut pidd_one) = UnixStream::pair().unwrap();
    let owner = std::thread::spawn(move || {
        let mut end = OwnerEnd::new();
        assert_eq!(end.receive(&mut pidd_one).unwrap(), HomeOperation::ListApps);
        end.reply(
            &mut pidd_one,
            &HomeResult::Apps {
                apps: vec![owner_app("org.nagi.files", "Files")],
            },
        )
        .unwrap();
        assert_eq!(
            next_app_operation(&mut end, &mut pidd_one),
            HomeOperation::OpenApp {
                id: "org.nagi.files".to_owned(),
            }
        );
        end.reply(&mut pidd_one, &HomeResult::OpenAccepted).unwrap();
    });
    let mut desktop = Desktop::start_owner(
        (640, 480),
        Locale::EnUs,
        home_owner,
        CapabilityContext::default(),
    );
    desktop.frame();
    desktop.press(TAB);
    for code in [33, 23, 38] {
        // f, i, l
        desktop.press(code);
        desktop.send(code, false);
    }
    desktop.press(DOWN);
    desktop.send(ENTER, true);
    assert_eq!(desktop.end(), SessionEnd::Opened);
    owner.join().unwrap();
}

#[test]
fn a_new_owner_surface_cannot_search_for_an_app_removed_between_launches() {
    for listed_files in [true, false] {
        let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
        pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut desktop = start_owner(home_owner);
        let mut owner = OwnerEnd::new();
        assert_eq!(
            owner.receive(&mut pid_one).unwrap(),
            HomeOperation::ListApps
        );
        let mut apps = vec![owner_app("org.nagi.notes", "Notes")];
        if listed_files {
            apps.push(owner_app("org.nagi.files", "Files"));
        }
        owner
            .reply(&mut pid_one, &HomeResult::Apps { apps })
            .unwrap();
        desktop.frame();
        let query = |desktop: &mut Desktop, keys: &[u16]| {
            desktop.press(TAB);
            desktop.send(TAB, false);
            for &code in keys {
                desktop.press(code);
                desktop.send(code, false);
            }
        };

        query(&mut desktop, &[FILES_INITIAL, 23, 38]); // fil
        let expected = if listed_files {
            "org.nagi.files"
        } else {
            // Neither navigation nor activation may send an OpenApp for Files.
            desktop.send(DOWN, true);
            desktop.send(DOWN, false);
            desktop.send(ENTER, true);
            desktop.send(ENTER, false);
            desktop.press(ESC);
            desktop.send(ESC, false);
            query(&mut desktop, &NOTES);
            "org.nagi.notes"
        };
        desktop.press(DOWN);
        desktop.send(ENTER, true);
        assert_eq!(
            next_app_operation(&mut owner, &mut pid_one),
            HomeOperation::OpenApp {
                id: expected.to_owned()
            }
        );
        owner
            .reply(&mut pid_one, &HomeResult::OpenAccepted)
            .unwrap();
        assert_eq!(desktop.end(), SessionEnd::Opened);
    }
}

#[test]
fn unavailable_owner_listing_does_not_enable_app_search() {
    let (home_owner, mut pidd_one) = UnixStream::pair().unwrap();
    let owner = std::thread::spawn(move || {
        let mut end = OwnerEnd::new();
        assert_eq!(end.receive(&mut pidd_one).unwrap(), HomeOperation::ListApps);
        end.reply(&mut pidd_one, &HomeResult::AppsUnavailable)
            .unwrap();
        assert!(
            end.receive(&mut pidd_one).is_err(),
            "search must not ask an unavailable owner for apps again"
        );
    });
    let mut desktop = Desktop::start_owner(
        (640, 480),
        Locale::EnUs,
        home_owner,
        CapabilityContext::default(),
    );
    desktop.frame();
    desktop.press(TAB);
    for code in [33, 23, 38] {
        desktop.press(code);
        desktop.send(code, false);
    }
    desktop.press(ESC);
    desktop.send(ESC, true);
    assert_eq!(desktop.end(), SessionEnd::Closed);
    owner.join().unwrap();
}

#[test]
fn known_owner_apps_use_home_catalog_names_in_both_languages() {
    for locale in [Locale::EnUs, Locale::JaJp] {
        let manifest_names = [
            owner_app("org.nagi.settings", "Nagi Settings"),
            owner_app("org.nagi.calendar", "Calendar"),
        ];
        let changed_names = [
            owner_app("org.nagi.settings", "Nupdated"),
            owner_app("org.nagi.calendar", "Changed"),
        ];
        assert_eq!(
            picture_from_owner_listing(
                locale,
                HomeResult::Apps {
                    apps: manifest_names.to_vec(),
                }
            ),
            picture_from_owner_listing(
                locale,
                HomeResult::Apps {
                    apps: changed_names.to_vec(),
                }
            ),
            "{}",
            locale.as_str()
        );
    }
}

#[test]
fn a_refused_open_keeps_home_open_and_an_accepted_open_ends_it() {
    let (home_owner, mut pidd_one) = UnixStream::pair().unwrap();
    let owner = std::thread::spawn(move || {
        let mut end = OwnerEnd::new();
        assert_eq!(end.receive(&mut pidd_one).unwrap(), HomeOperation::ListApps);
        end.reply(
            &mut pidd_one,
            &HomeResult::Apps {
                apps: vec![
                    owner_app("org.nagi.notes", "Notes"),
                    owner_app("org.nagi.files", "Files"),
                ],
            },
        )
        .unwrap();
        assert_eq!(
            end.receive(&mut pidd_one).unwrap(),
            HomeOperation::OpenApp {
                id: "org.nagi.notes".to_owned(),
            }
        );
        end.reply(&mut pidd_one, &HomeResult::OpenRefused).unwrap();
        assert_eq!(
            end.receive(&mut pidd_one).unwrap(),
            HomeOperation::OpenApp {
                id: "org.nagi.files".to_owned(),
            }
        );
        end.reply(&mut pidd_one, &HomeResult::OpenAccepted).unwrap();
    });
    let mut desktop = Desktop::start_owner(
        (640, 480),
        Locale::EnUs,
        home_owner,
        CapabilityContext::default(),
    );
    desktop.frame();
    let chosen = desktop.press(DOWN);
    let refused = desktop.press(ENTER);
    assert_ne!(chosen, refused);

    desktop.press(DOWN);
    desktop.send(ENTER, true);
    assert_eq!(desktop.end(), SessionEnd::Opened);
    owner.join().unwrap();
}

/// What an owner that breaks its promise to answer does with an open.
#[derive(Clone, Copy)]
enum Silence {
    Waits,
    Leaves,
}

/// Lists Notes and Files, reads one open and does not answer it. The thread
/// ends with whether Home sent anything else before it closed the channel.
fn owner_that_never_answers_an_open(
    silence: Silence,
) -> (UnixStream, Receiver<()>, std::thread::JoinHandle<bool>) {
    let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
    let (asked, was_asked) = channel();
    let owner = std::thread::spawn(move || {
        let mut end = OwnerEnd::new();
        assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
        let apps = vec![
            owner_app("org.nagi.notes", "Notes"),
            owner_app("org.nagi.files", "Files"),
        ];
        end.reply(&mut pid_one, &HomeResult::Apps { apps }).unwrap();
        let open = next_app_operation(&mut end, &mut pid_one);
        assert!(matches!(open, HomeOperation::OpenApp { .. }));
        asked.send(()).unwrap();
        match silence {
            Silence::Leaves => false,
            Silence::Waits => {
                pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
                std::io::Read::read(&mut pid_one, &mut [0]).unwrap() != 0
            }
        }
    });
    (home_owner, was_asked, owner)
}

fn start_owner(owner: UnixStream) -> Desktop {
    Desktop::start_owner(
        (640, 480),
        Locale::EnUs,
        owner,
        CapabilityContext::default(),
    )
}

#[cfg(target_os = "linux")]
fn home_product_command(surface: UnixStream, owner: UnixStream) -> std::process::Command {
    use std::os::fd::OwnedFd;
    use std::process::{Command, Stdio};

    // Assign the inherited streams in the child without changing parent descriptors.
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", r#"exec 3<&0 4<&1 0<&- 1>&-; exec "$@""#, "sh"])
        .arg(env!("CARGO_BIN_EXE_nagi-home-product"))
        .args(["--locale", "en-US"])
        .stdin(Stdio::from(OwnedFd::from(surface)))
        .stdout(Stdio::from(OwnedFd::from(owner)));
    command
}

struct TestChild(std::process::Child);

impl Drop for TestChild {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn test_child_releases_its_stream_when_an_assertion_panics() {
    use std::io::Read;
    use std::os::fd::OwnedFd;
    use std::process::{Command, Stdio};

    let (child_side, mut parent_side) = UnixStream::pair().unwrap();
    parent_side
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let mut child = Command::new("/bin/cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::from(OwnedFd::from(child_side)))
        .spawn()
        .unwrap();
    let keep_input_open = child.stdin.take().unwrap();
    let unwound = std::panic::catch_unwind(move || {
        let _child = TestChild(child);
        panic!("fixture assertion failed before waiting");
    });
    assert!(unwound.is_err());
    let eof = parent_side.read(&mut [0]);
    drop(keep_input_open);
    assert_eq!(eof.expect("child stream should close"), 0);
}

#[cfg(target_os = "linux")]
fn start_home_product(surface: UnixStream, owner: UnixStream) -> TestChild {
    TestChild(home_product_command(surface, owner).spawn().unwrap())
}

#[cfg(target_os = "linux")]
fn wait_for_home(mut child: TestChild) -> std::process::ExitStatus {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= deadline {
            panic!("Home did not exit");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn executable_negotiates_wheel_and_clicks_the_app_revealed_by_scrolling() {
    use nagi_desktop_surface_contract::POINTER_WHEEL_LAUNCH_ENV;

    let (surface, mut desktop) = surface_pair((320, 120));
    let (owner, mut pid_one) = UnixStream::pair().unwrap();
    pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
    let child = TestChild(
        home_product_command(surface, owner)
            .env(POINTER_WHEEL_LAUNCH_ENV, "1")
            .spawn()
            .unwrap(),
    );

    desktop.initialize().unwrap();
    desktop.focus(1).unwrap();
    let mut end = OwnerEnd::new();
    assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
    let apps: Vec<_> = (0..8)
        .map(|index| {
            owner_app(
                &format!("org.nagi.fixture{index}"),
                &format!("Fixture {index}"),
            )
        })
        .collect();
    let target = apps.last().unwrap().id.clone();
    end.reply(&mut pid_one, &HomeResult::Apps { apps }).unwrap();
    while desktop.receive_frame().unwrap() != Some(true) {}

    // The compact frame has room for only the first few apps. Scroll from
    // inside its first row by seven notches, without any key input.
    let wheel = SurfaceInputKind::PointerWheel {
        x: 12,
        y: 38,
        horizontal: 0,
        vertical: -7 * 120,
    };
    assert!(desktop
        .dispatch_input(InputSecurityMode::Ordinary, wheel)
        .unwrap());
    while desktop.receive_frame().unwrap() != Some(true) {}
    let pixels = &desktop.presented_frame().unwrap().pixels;
    let row = home_focus_row_top(pixels, 320);
    assert!(desktop
        .dispatch_input(
            InputSecurityMode::Ordinary,
            SurfaceInputKind::PointerButton {
                button: 1,
                pressed: true,
                x: 12,
                y: row + 2,
            },
        )
        .unwrap());
    assert_eq!(
        end.receive(&mut pid_one).unwrap(),
        HomeOperation::OpenApp { id: target }
    );
    end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap();
    while desktop.receive_frame().unwrap() != Some(true) {}
    assert!(wait_for_home(child).success());
}

#[cfg(target_os = "linux")]
#[test]
fn executable_without_wheel_opt_in_still_uses_primary_clicks() {
    use nagi_desktop_surface_contract::POINTER_WHEEL_LAUNCH_ENV;

    let (surface, mut desktop) = surface_pair((320, 200));
    let (owner, mut pid_one) = UnixStream::pair().unwrap();
    pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
    let child = TestChild(
        home_product_command(surface, owner)
            .env_remove(POINTER_WHEEL_LAUNCH_ENV)
            .spawn()
            .unwrap(),
    );

    desktop.initialize().unwrap();
    desktop.focus(1).unwrap();
    let mut end = OwnerEnd::new();
    assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
    let apps = vec![
        owner_app("org.nagi.notes", "Notes"),
        owner_app("org.nagi.files", "Files"),
    ];
    end.reply(&mut pid_one, &HomeResult::Apps { apps }).unwrap();
    while desktop.receive_frame().unwrap() != Some(true) {}

    let mut select_row = || {
        assert!(desktop
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: DOWN,
                    pressed: true
                },
            )
            .unwrap());
        while desktop.receive_frame().unwrap() != Some(true) {}
        home_focus_row_top(&desktop.presented_frame().unwrap().pixels, 320)
    };
    let notes = select_row();
    let files = select_row();
    let mode = InputSecurityMode::Ordinary;
    assert!(!desktop
        .dispatch_input(
            mode,
            SurfaceInputKind::PointerWheel {
                x: 12,
                y: notes + 2,
                horizontal: 0,
                vertical: -120,
            },
        )
        .unwrap());
    for (button, pressed, y) in [(2, true, notes), (1, false, notes), (1, true, files)] {
        assert!(desktop
            .dispatch_input(
                mode,
                SurfaceInputKind::PointerButton {
                    button,
                    pressed,
                    x: 12,
                    y: y + 2,
                }
            )
            .unwrap());
    }
    assert_eq!(
        end.receive(&mut pid_one).unwrap(),
        HomeOperation::OpenApp {
            id: "org.nagi.files".to_owned()
        }
    );
    end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap();
    while desktop.receive_frame().unwrap() != Some(true) {}
    assert!(wait_for_home(child).success());
}

/// U-7: the Linux executable counts the list wait from entry, even when the
/// Desktop connection is delayed. Both connections use synthetic peers.
#[cfg(target_os = "linux")]
#[test]
fn the_product_draws_the_unavailable_list_within_its_first_picture_budget() {
    use std::io::Read;

    let expected = picture_from_owner_listing(Locale::EnUs, HomeResult::AppsUnavailable);
    let (surface, mut desktop) = surface_pair((640, 480));
    let (owner, mut pid_one) = UnixStream::pair().unwrap();
    pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
    let started = Instant::now();
    let child = start_home_product(surface, owner);

    // Home starts the list request after the surface handshake. A new
    // two-second budget at that point would exceed the first-frame limit.
    std::thread::sleep(Duration::from_millis(1500));
    desktop.initialize().unwrap();
    desktop.focus(1).unwrap();
    let mut end = OwnerEnd::new();
    assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
    while desktop.receive_frame().unwrap() != Some(true) {}
    let drew_after = started.elapsed();
    assert!(desktop.presented_frame().unwrap().pixels == expected);
    assert!(
        drew_after < Duration::from_secs(3),
        "first picture arrived after {drew_after:?}"
    );
    assert_eq!(pid_one.read(&mut [0]).unwrap(), 0);

    drop(desktop);
    assert!(wait_for_home(child).success());
}

#[cfg(target_os = "linux")]
#[test]
fn the_product_draws_a_timely_listing_after_a_delayed_surface_connection() {
    let apps = vec![owner_app("org.nagi.notes", "Notes")];
    let expected =
        picture_from_owner_listing(Locale::EnUs, HomeResult::Apps { apps: apps.clone() });
    let (surface, mut desktop) = surface_pair((640, 480));
    let (owner, mut pid_one) = UnixStream::pair().unwrap();
    pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
    let child = start_home_product(surface, owner);

    // Complete the surface handshake late, with time left to answer the list.
    std::thread::sleep(Duration::from_millis(1200));
    desktop.initialize().unwrap();
    desktop.focus(1).unwrap();
    let mut end = OwnerEnd::new();
    assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
    end.reply(&mut pid_one, &HomeResult::Apps { apps }).unwrap();
    while desktop.receive_frame().unwrap() != Some(true) {}
    assert!(desktop.presented_frame().unwrap().pixels == expected);

    drop(desktop);
    assert!(wait_for_home(child).success());
}

/// U-9 also checks the exit status of the executable that PID 1 launches.
#[cfg(target_os = "linux")]
#[test]
fn the_product_exit_status_distinguishes_answered_and_unanswered_opens() {
    #[derive(Clone, Copy, Debug)]
    enum Open {
        None,
        AwaitingReply,
        DeadlineElapsed,
        Refused,
        Accepted,
    }

    for (open, exit_code) in [
        (Open::None, 0),
        (Open::AwaitingReply, 1),
        (Open::DeadlineElapsed, 1),
        (Open::Refused, 0),
        (Open::Accepted, 0),
    ] {
        let (surface, mut desktop) = surface_pair((640, 480));
        let (owner, mut pid_one) = UnixStream::pair().unwrap();
        pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
        let child = start_home_product(surface, owner);

        desktop.initialize().unwrap();
        desktop.focus(1).unwrap();
        let mut end = OwnerEnd::new();
        assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
        let id = "org.nagi.files";
        let apps = vec![owner_app(id, "Files")];
        end.reply(&mut pid_one, &HomeResult::Apps { apps }).unwrap();
        while desktop.receive_frame().unwrap() != Some(true) {}

        let press = |desktop: &mut SurfaceServer, code| {
            assert!(desktop
                .dispatch_input(
                    InputSecurityMode::Ordinary,
                    SurfaceInputKind::Key {
                        code,
                        pressed: true,
                    },
                )
                .unwrap());
        };
        if !matches!(open, Open::None) {
            press(&mut desktop, DOWN);
            while desktop.receive_frame().unwrap() != Some(true) {}
            let requested_at = Instant::now();
            press(&mut desktop, ENTER);
            assert_eq!(
                end.receive(&mut pid_one).unwrap(),
                HomeOperation::OpenApp { id: id.to_owned() }
            );
            match open {
                Open::DeadlineElapsed => {
                    while desktop.receive_frame().unwrap() != Some(true) {}
                    assert!(requested_at.elapsed() >= Duration::from_secs(3));
                }
                Open::Refused => {
                    end.reply(&mut pid_one, &HomeResult::OpenRefused).unwrap();
                    while desktop.receive_frame().unwrap() != Some(true) {}
                }
                Open::Accepted => end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap(),
                Open::AwaitingReply | Open::None => {}
            }
        }
        if !matches!(open, Open::Accepted) {
            press(&mut desktop, ESC);
        }

        assert_eq!(wait_for_home(child).code(), Some(exit_code), "{open:?}");
    }
}

/// The picture after PID 1 refuses to open the first app.
fn refused_picture() -> Vec<u8> {
    let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
    let owner = std::thread::spawn(move || {
        let mut end = OwnerEnd::new();
        end.receive(&mut pid_one).unwrap();
        let apps = vec![
            owner_app("org.nagi.notes", "Notes"),
            owner_app("org.nagi.files", "Files"),
        ];
        end.reply(&mut pid_one, &HomeResult::Apps { apps }).unwrap();
        end.receive(&mut pid_one).unwrap();
        end.reply(&mut pid_one, &HomeResult::OpenRefused).unwrap();
    });
    let mut desktop = start_owner(home_owner);
    desktop.frame();
    desktop.press(DOWN);
    let refused = desktop.press(ENTER);
    owner.join().unwrap();
    // Home read this answer, so closing it later is an ordinary end.
    desktop.send(ESC, true);
    assert_eq!(desktop.end(), SessionEnd::Closed);
    refused
}

/// U-7: PID 1 closes an app that drew nothing for 3 seconds. A slow surface
/// takes from the wait for the list instead of adding to it.
#[test]
fn a_list_that_never_comes_leaves_time_for_the_first_picture() {
    let unavailable = picture_from_owner_listing(Locale::EnUs, HomeResult::AppsUnavailable);
    let second = Duration::from_secs(1);
    // How long ago the process started, how long the surface takes, and when
    // Home gives up, all from now.
    let cases = [
        (Duration::ZERO, Duration::ZERO, 2 * second),
        (Duration::ZERO, second, 2 * second),
        (second, Duration::ZERO, second),
        // The time is up before Home can ask.
        (2 * second, Duration::ZERO, Duration::ZERO),
    ];
    std::thread::scope(|scope| {
        for (ago, connecting, gives_up) in cases {
            let unavailable = &unavailable;
            scope.spawn(move || {
                let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
                pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
                let now = Instant::now();
                let mut desktop = Desktop::start_owner_at(
                    (now - ago, connecting),
                    (640, 480),
                    Locale::EnUs,
                    home_owner,
                    CapabilityContext::default(),
                );
                let picture = desktop.frame();
                let took = now.elapsed();
                assert!(picture == *unavailable);
                assert!(took >= gives_up, "{took:?} is before {gives_up:?}");
                assert!(
                    took < gives_up + second,
                    "{took:?} is long after {gives_up:?}"
                );

                // Home closed the channel, so a late answer goes nowhere, and
                // the list cannot be asked for again.
                let mut asked = Vec::new();
                std::io::Read::read_to_end(&mut pid_one, &mut asked).unwrap();
                assert_eq!(asked.is_empty(), gives_up.is_zero());
                assert!(desktop.press(ENTER) == *unavailable);
                desktop.send(ESC, true);
                assert_eq!(desktop.end(), SessionEnd::Closed);
            });
        }
    });
}

#[test]
fn keys_pressed_before_the_first_picture_do_not_select_or_launch() {
    let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
    let mut desktop = start_owner(home_owner);
    desktop.send(107, true); // End would select Notes.
    desktop.send(ENTER, true);
    let mut end = OwnerEnd::new();
    assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
    let apps = vec![
        owner_app("org.nagi.files", "Files"),
        owner_app("org.nagi.notes", "Notes"),
    ];
    end.reply(&mut pid_one, &HomeResult::Apps { apps }).unwrap();
    desktop.frame();
    desktop.press(DOWN);
    desktop.send(ENTER, true);
    let id = "org.nagi.files".to_owned();
    assert_eq!(
        end.receive(&mut pid_one).unwrap(),
        HomeOperation::OpenApp { id }
    );
    end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap();
    assert_eq!(desktop.end(), SessionEnd::Opened);
}

#[test]
fn escape_closes_home_before_the_first_picture_arrives() {
    let (home_owner, _pid_one) = UnixStream::pair().unwrap();
    let mut desktop = Desktop::start_owner(
        (640, 480),
        Locale::EnUs,
        home_owner,
        CapabilityContext::default(),
    );
    desktop.send(ESC, true);
    let closing = Instant::now();
    assert_eq!(desktop.end(), SessionEnd::Closed);
    assert!(
        closing.elapsed() < Duration::from_secs(1),
        "Escape waited for the owner's list deadline"
    );
}

#[test]
fn a_surface_that_closes_before_the_list_comes_ends_home_at_once() {
    let (home_owner, _pid_one) = UnixStream::pair().unwrap();
    let Desktop { server, app } = start_owner(home_owner);
    drop(server);
    let end = app.recv_timeout(Duration::from_secs(1)).unwrap().unwrap();
    assert_eq!(end, SessionEnd::SurfaceClosed);
}

#[test]
fn a_refreshed_owner_list_accepts_a_click_on_the_newly_drawn_app() {
    let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
    pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut desktop = start_owner(home_owner);
    let mut end = OwnerEnd::new();
    assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
    end.reply(&mut pid_one, &HomeResult::AppsUnavailable)
        .unwrap();
    let failed = desktop.frame();
    // Home says that it is loading while the owner has not answered.
    let loading = desktop.press(ENTER);
    assert!(failed != loading);
    assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
    let apps = vec![owner_app("org.nagi.files", "Files")];
    end.reply(&mut pid_one, &HomeResult::Apps { apps: apps.clone() })
        .unwrap();
    let listed = desktop.frame();
    assert!(listed == picture_from_owner_listing(Locale::EnUs, HomeResult::Apps { apps }));

    let files = home_focus_row_top(&desktop.press(DOWN), 640);
    desktop.pointer_button(1, true, 12, files + 2);
    assert_eq!(
        end.receive(&mut pid_one).unwrap(),
        HomeOperation::OpenApp {
            id: "org.nagi.files".to_owned()
        }
    );
    end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap();
    desktop.frame();
    assert_eq!(desktop.end(), SessionEnd::Opened);
}

/// The text typed while the list was on its way is searched again in it.
#[test]
fn a_search_opened_before_the_list_comes_finds_its_apps() {
    open_search_result_after_list_refresh(false);
}

#[test]
fn a_search_result_from_the_late_owner_list_can_be_clicked() {
    open_search_result_after_list_refresh(true);
}

fn open_search_result_after_list_refresh(pointer: bool) {
    let apps = vec![owner_app("org.nagi.files", "Files")];
    let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
    pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut desktop = start_owner(home_owner);
    let mut end = OwnerEnd::new();
    end.receive(&mut pid_one).unwrap();
    end.reply(&mut pid_one, &HomeResult::AppsUnavailable)
        .unwrap();
    desktop.frame();
    desktop.press(ENTER);
    assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
    desktop.press(TAB);
    let nothing_found = desktop.press(FILES_INITIAL);
    end.reply(&mut pid_one, &HomeResult::Apps { apps }).unwrap();
    assert!(desktop.frame() != nothing_found);

    let selected = desktop.press(DOWN);
    if pointer {
        let row = search_focus_row_bottom(&selected, 640);
        desktop.pointer_button(1, true, 12, row - 2);
        desktop.frame();
    } else {
        desktop.send(ENTER, true);
    }
    let id = "org.nagi.files".to_owned();
    assert_eq!(
        next_app_operation(&mut end, &mut pid_one),
        HomeOperation::OpenApp { id }
    );
    end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap();
    assert_eq!(desktop.end(), SessionEnd::Opened);
}

/// U-9: the user closed Home, so PID 1 must not start the app even if it
/// accepted the open in the meantime.
#[test]
fn closing_home_before_the_open_is_answered_is_not_an_ordinary_end() {
    for by_user in [true, false] {
        let (home_owner, was_asked, owner) = owner_that_never_answers_an_open(Silence::Waits);
        let mut desktop = start_owner(home_owner);
        desktop.frame();
        desktop.press(DOWN);
        desktop.send(ENTER, true);
        was_asked.recv_timeout(TIMEOUT).unwrap();
        let closing = Instant::now();
        let end = if by_user {
            desktop.send(ESC, true);
            desktop.end()
        } else {
            let Desktop { server, app } = desktop;
            drop(server);
            app.recv_timeout(TIMEOUT).unwrap().unwrap()
        };
        assert_eq!(end, SessionEnd::OpenUnanswered);
        assert!(closing.elapsed() < Duration::from_secs(1));
        assert!(!owner.join().unwrap());
    }
}

/// U-9: after the limit Home says that the app was not opened and stays.
#[test]
fn an_open_that_is_never_answered_is_shown_as_not_opened() {
    let refused = refused_picture();
    for (silence, gives_up) in [
        (Silence::Waits, Duration::from_secs(3)),
        (Silence::Leaves, Duration::ZERO),
    ] {
        let (home_owner, was_asked, owner) = owner_that_never_answers_an_open(silence);
        let mut desktop = start_owner(home_owner);
        desktop.frame();
        let first = desktop.press(DOWN);
        let asked_at = Instant::now();
        desktop.send(ENTER, true);
        was_asked.recv_timeout(TIMEOUT).unwrap();
        if matches!(silence, Silence::Waits) {
            // Home still reacts, and does not ask for a second app.
            let second = desktop.press(DOWN);
            assert!(first != second);
            desktop.send(ENTER, true);
            assert!(desktop.press(UP) == first);
        }
        assert!(desktop.frame() == refused);
        let took = asked_at.elapsed();
        assert!(took >= gives_up, "{took:?} is before {gives_up:?}");
        assert!(took < gives_up + Duration::from_secs(1), "{took:?}");
        assert!(!owner.join().unwrap(), "Home asked for something else");

        // The channel is closed: another try fails at once, and Home still
        // must not end as if nothing was asked.
        assert!(desktop.press(ENTER) == refused);
        desktop.send(ESC, true);
        assert_eq!(desktop.end(), SessionEnd::OpenUnanswered);
    }
}

/// Fails until it is switched on.
struct Switched(Arc<AtomicBool>);

impl AppRegistry for Switched {
    fn list(&self) -> Result<Vec<AppDescriptor>, RegistryError> {
        if self.0.load(Ordering::SeqCst) {
            apps().list()
        } else {
            Err(RegistryError::BackendUnavailable)
        }
    }
}

#[test]
fn the_chosen_app_ends_the_session_with_its_typed_action() {
    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut desktop = Desktop::start((640, 480), locale, apps());
        let first = desktop.frame();
        assert_eq!(first.len(), 640 * 480 * 4);
        let notes = desktop.press(DOWN);
        let files = desktop.press(DOWN);
        assert!(first != notes && notes != files);
        desktop.send(ENTER, true);
        assert_eq!(desktop.end(), launch("org.nagi.files"));
    }
}

#[test]
fn an_app_that_cannot_start_shows_why_and_keeps_home_open() {
    let mut desktop = Desktop::start((640, 480), Locale::EnUs, apps());
    desktop.frame();
    desktop.press(DOWN);
    desktop.press(DOWN);
    let chosen = desktop.press(DOWN);
    let refused = desktop.press(ENTER);
    assert_ne!(chosen, refused);
    desktop.press(UP);
    desktop.send(ENTER, true);
    assert_eq!(desktop.end(), launch("org.nagi.files"));
}

#[test]
fn a_list_that_cannot_be_read_is_not_an_empty_list_and_can_be_read_again() {
    let empty = RegistrySnapshot::new(Vec::new()).unwrap();
    let mut nothing_installed = Desktop::start((640, 480), Locale::JaJp, empty);
    let mut unread = Desktop::start((640, 480), Locale::JaJp, NoAppList);
    assert_ne!(nothing_installed.frame(), unread.frame());

    let readable = Arc::new(AtomicBool::new(false));
    let mut desktop = Desktop::start((640, 480), Locale::JaJp, Switched(readable.clone()));
    let failed = desktop.frame();
    readable.store(true, Ordering::SeqCst);
    let listed = desktop.press(ENTER);
    assert_ne!(failed, listed);
    let mut other = Desktop::start((640, 480), Locale::JaJp, apps());
    assert_eq!(listed, other.frame());
}

#[test]
fn an_app_is_found_by_name_and_escape_goes_back_to_the_same_home() {
    let mut desktop = Desktop::start((640, 480), Locale::EnUs, apps());
    desktop.frame();
    let home = desktop.press(DOWN);
    let search = desktop.press(TAB);
    assert_ne!(home, search);
    assert_eq!(desktop.press(ESC), home);

    assert_eq!(desktop.press(TAB), search);
    for code in [33, 23, 38] {
        // f, i, l
        desktop.press(code);
        desktop.send(code, false);
    }
    desktop.press(DOWN);
    desktop.send(ENTER, true);
    assert_eq!(desktop.end(), launch("org.nagi.files"));
}

#[test]
fn search_without_the_right_to_list_apps_finds_none() {
    let mut desktop = Desktop::start_with(
        (640, 480),
        Locale::EnUs,
        apps(),
        CapabilityContext::default(),
    );
    desktop.frame();
    let empty_field = desktop.press(TAB);
    let refused = desktop.press(33);
    assert_ne!(empty_field, refused);
    // No row to move to and nothing to open, so only Escape does something.
    desktop.send(DOWN, true);
    desktop.send(ENTER, true);
    desktop.press(ESC);
    desktop.send(ESC, true);
    assert_eq!(desktop.end(), SessionEnd::Closed);
}

/// Types a word one key at a time and returns the picture with its first result
/// selected.
fn picture_after_typing(shift: bool) -> Vec<u8> {
    let mut desktop = Desktop::start((640, 480), Locale::EnUs, apps());
    desktop.frame();
    desktop.press(TAB);
    desktop.send(LEFT_SHIFT, shift);
    desktop.press(NOTES[0]);
    desktop.send(LEFT_SHIFT, false);
    for code in &NOTES[1..] {
        desktop.press(*code);
    }
    desktop.press(DOWN)
}

/// Input queued after the first picture still applies in order.
#[test]
fn keys_that_waited_for_a_later_frame_are_all_applied_in_order() {
    let mut desktop = Desktop::start((640, 480), Locale::EnUs, apps());
    desktop.frame();
    // Later frames are read after sending the whole batch.
    desktop.send(TAB, true);
    desktop.send(LEFT_SHIFT, true);
    desktop.send(NOTES[0], true);
    desktop.send(LEFT_SHIFT, false);
    for code in &NOTES[1..] {
        desktop.send(*code, true);
        desktop.send(*code, false);
    }
    desktop.send(DOWN, true);
    desktop.send(ENTER, true);
    let Desktop { mut server, app } = desktop;
    let reader = std::thread::spawn(move || {
        let mut pictures = Vec::new();
        while let Ok(Some(done)) = server.receive_frame() {
            if done {
                pictures.push(server.presented_frame().unwrap().pixels.clone());
            }
        }
        pictures
    });
    let end = app.recv_timeout(TIMEOUT).unwrap().unwrap();
    assert_eq!(end, launch("org.nagi.notes"));
    let pictures = reader.join().unwrap();
    // Search, the chosen row, and at least one picture for the text.
    assert!(pictures.len() >= 3);
    let typed_slowly = picture_after_typing(true);
    assert!(pictures.last() == Some(&typed_slowly));
    assert!(typed_slowly != picture_after_typing(false));
}

#[test]
fn a_surface_too_low_for_a_row_never_starts_the_unseen_app() {
    let mut desktop = Desktop::start((320, 12), Locale::EnUs, apps());
    desktop.frame();
    desktop.press(DOWN);
    desktop.send(ENTER, true);
    desktop.send(ESC, true);
    assert_eq!(desktop.end(), SessionEnd::Closed);
}

#[test]
fn pointer_round_trip_between_home_and_search_matches_the_keyboard() {
    let size = (320, 200);
    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut pointer = Desktop::start(size, locale, apps());
        let mut keyboard = Desktop::start(size, locale, apps());
        assert_eq!(pointer.frame(), keyboard.frame());
        let home = pointer.press(DOWN);
        assert_eq!(keyboard.press(DOWN), home);
        let border = nagi_ui::color(nagi_ui::ThemeMode::Light, nagi_ui::ColorRole::Border);
        let border = [border.red, border.green, border.blue, border.alpha];
        let footer_button_top = size.1 - 16;
        let footer_button_left = |image: &[u8]| {
            image
                .chunks_exact(usize::from(size.0) * 4)
                .nth(usize::from(footer_button_top))
                .unwrap()
                .chunks_exact(4)
                .position(|pixel| pixel == border)
                .expect("the footer button is drawn") as u16
        };
        let left = footer_button_left(&home);

        pointer.pointer_button(1, true, left - 1, footer_button_top);
        pointer.pointer_button(1, false, left, footer_button_top);
        pointer.pointer_button(2, true, left, footer_button_top);
        pointer.pointer_button(1, true, left, footer_button_top);
        let search = keyboard.press(TAB);
        assert_ne!(search, home);
        assert_eq!(pointer.frame(), search);

        let close_left = footer_button_left(&search);
        pointer.pointer_button(1, false, close_left, footer_button_top);
        pointer.pointer_button(1, true, close_left, footer_button_top);
        assert_eq!(pointer.frame(), home);
        assert_eq!(keyboard.press(ESC), home);
        keyboard.send(ESC, false);

        for mut desktop in [pointer, keyboard] {
            desktop.send(ESC, true);
            assert_eq!(desktop.end(), SessionEnd::Closed);
        }
    }
}

#[test]
fn a_surface_closed_by_the_desktop_ends_the_session() {
    let mut desktop = Desktop::start((320, 200), Locale::JaJp, apps());
    desktop.frame();
    let Desktop { server, app } = desktop;
    drop(server);
    assert_eq!(
        app.recv_timeout(TIMEOUT).unwrap().unwrap(),
        SessionEnd::SurfaceClosed
    );
}

fn home_focus_row_top(pixels: &[u8], width: usize) -> u16 {
    let focus = nagi_ui::color(nagi_ui::ThemeMode::Light, nagi_ui::ColorRole::Focus);
    let focus = [focus.red, focus.green, focus.blue, focus.alpha];
    pixels
        .chunks_exact(width * 4)
        .position(|row| row[8 * 4..9 * 4] == focus)
        .expect("selected app outline") as u16
}

fn search_focus_row_bottom(pixels: &[u8], width: usize) -> u16 {
    let focus = nagi_ui::color(nagi_ui::ThemeMode::Light, nagi_ui::ColorRole::Focus);
    let focus = [focus.red, focus.green, focus.blue, focus.alpha];
    let row = pixels
        .chunks_exact(width * 4)
        .rposition(|row| row[8 * 4..9 * 4] == focus)
        .expect("selected result outline") as u16;
    assert!(row > 40, "focus outline should be below the search field");
    row
}

#[test]
fn home_search_pointer_dispatches_the_clicked_resource_to_its_owner() {
    const KEY_X: u16 = 45;

    let entries = [
        (FoundKind::File, "shared-token", "Example file"),
        (FoundKind::Folder, "folder-token", "Example folder"),
        (FoundKind::Note, "shared-token", "Example note"),
    ];
    for (clicked, (kind, token, _)) in entries.iter().enumerate() {
        let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
        pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut desktop = start_owner(home_owner);
        let mut end = OwnerEnd::new();
        assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
        end.reply(
            &mut pid_one,
            &HomeResult::Apps {
                apps: vec![
                    owner_app("org.nagi.files", "Files"),
                    owner_app("org.nagi.notes", "Notes"),
                ],
            },
        )
        .unwrap();
        desktop.frame();
        desktop.press(TAB);
        desktop.press(KEY_X);
        assert_eq!(
            end.receive(&mut pid_one).unwrap(),
            HomeOperation::Search {
                text: "x".into(),
                targets: vec![SearchTarget::Files, SearchTarget::Notes],
            }
        );
        end.reply(
            &mut pid_one,
            &HomeResult::Found {
                items: entries
                    .iter()
                    .map(|&(kind, token, title)| FoundItem {
                        object_id: token.into(),
                        kind,
                        title: title.into(),
                        title_cut: false,
                        location: String::new(),
                        location_cut: false,
                        modified_unix_seconds: None,
                        app_id: kind.target().owner_app_id().into(),
                    })
                    .collect(),
                unavailable: Vec::new(),
            },
        )
        .unwrap();
        desktop.frame();
        let rows = entries.map(|_| {
            let pixels = desktop.press(DOWN);
            desktop.send(DOWN, false);
            search_focus_row_bottom(&pixels, 640) - 2
        });
        assert!(rows[0] < rows[1] && rows[1] < rows[2]);
        if clicked == 2 {
            desktop.press(UP);
        }

        desktop.pointer_button(1, true, 12, rows[clicked]);
        desktop.frame();
        assert_eq!(
            end.receive(&mut pid_one).unwrap(),
            HomeOperation::OpenSearchObject {
                target: kind.target(),
                object_id: (*token).into(),
            }
        );
        assert_eq!(
            end.returned_resource_selection(),
            Some((kind.target(), *token))
        );
        end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap();
        assert_eq!(desktop.end(), SessionEnd::Opened);
    }
}

#[test]
fn home_primary_press_opens_the_drawn_app_by_identity() {
    let mut desktop = Desktop::start((320, 200), Locale::EnUs, apps());
    desktop.frame();
    let notes = home_focus_row_top(&desktop.press(DOWN), 320);
    let files = home_focus_row_top(&desktop.press(DOWN), 320);
    for (button, pressed, x, y) in [
        (2, true, 12, notes + 2),
        (1, false, 12, notes + 2),
        (1, true, 0, notes + 2),
        (1, true, 12, files + 2),
    ] {
        desktop.pointer_button(button, pressed, x, y);
    }
    assert_eq!(desktop.end(), launch("org.nagi.files"));
}

#[test]
fn home_primary_press_keeps_one_owner_request_in_flight() {
    let (home_owner, was_asked, owner) = owner_that_never_answers_an_open(Silence::Waits);
    let mut desktop = start_owner(home_owner);
    desktop.frame();
    let notes = home_focus_row_top(&desktop.press(DOWN), 640);
    let files = home_focus_row_top(&desktop.press(DOWN), 640);

    desktop.pointer_button(1, true, 12, notes + 2);
    was_asked.recv_timeout(TIMEOUT).unwrap();
    desktop.frame();
    desktop.pointer_button(1, false, 12, notes + 2);
    desktop.pointer_button(1, true, 12, files + 2);
    desktop.frame();
    desktop.send(ESC, true);

    assert_eq!(desktop.end(), SessionEnd::OpenUnanswered);
    assert!(!owner.join().unwrap(), "a second click reached the owner");
}

#[test]
fn home_primary_press_on_an_unavailable_app_matches_keyboard_refusal() {
    let mut pointer = Desktop::start((320, 200), Locale::EnUs, apps());
    let mut keyboard = Desktop::start((320, 200), Locale::EnUs, apps());
    pointer.frame();
    keyboard.frame();
    for _ in 0..2 {
        pointer.press(DOWN);
        keyboard.press(DOWN);
    }
    let chosen = pointer.press(DOWN);
    assert_eq!(keyboard.press(DOWN), chosen);

    let calendar = home_focus_row_top(&chosen, 320);
    pointer.pointer_button(1, true, 12, calendar + 2);
    let refused = pointer.frame();
    assert_ne!(refused, chosen);
    assert_eq!(refused, keyboard.press(ENTER));

    let files = home_focus_row_top(&pointer.press(UP), 320);
    pointer.pointer_button(1, true, 12, files + 2);
    assert_eq!(pointer.end(), launch("org.nagi.files"));
    keyboard.send(ESC, true);
    assert_eq!(keyboard.end(), SessionEnd::Closed);
}

#[test]
fn home_does_not_open_an_app_from_a_secure_pointer_press() {
    let mut desktop = Desktop::start((320, 200), Locale::EnUs, apps());
    desktop.frame();
    let notes = home_focus_row_top(&desktop.press(DOWN), 320);
    assert!(!desktop
        .server
        .dispatch_input(
            InputSecurityMode::Secure,
            SurfaceInputKind::PointerButton {
                button: 1,
                pressed: true,
                x: 12,
                y: notes + 2,
            },
        )
        .unwrap());
    let files = home_focus_row_top(&desktop.press(DOWN), 320);
    desktop.pointer_button(1, true, 12, files + 2);
    assert_eq!(desktop.end(), launch("org.nagi.files"));
}

#[test]
fn home_ignores_clicks_while_unfocused_and_accepts_a_new_click_on_return() {
    let mut desktop = Desktop::start((320, 200), Locale::EnUs, apps());
    desktop.frame();
    let notes = home_focus_row_top(&desktop.press(DOWN), 320);
    desktop.server.blur(2).unwrap();
    assert!(!desktop
        .server
        .dispatch_input(
            InputSecurityMode::Ordinary,
            SurfaceInputKind::PointerButton {
                button: 1,
                pressed: true,
                x: 12,
                y: notes + 2,
            },
        )
        .unwrap());

    desktop.server.focus(3).unwrap();
    let files = home_focus_row_top(&desktop.press(DOWN), 320);
    desktop.pointer_button(1, true, 12, files + 2);
    assert_eq!(desktop.end(), launch("org.nagi.files"));
}

#[test]
fn search_primary_press_opens_the_drawn_result() {
    let mut desktop = Desktop::start((320, 200), Locale::EnUs, apps());
    desktop.frame();
    desktop.press(TAB);
    for code in [33, 23, 38] {
        // f, i, l
        desktop.press(code);
        desktop.send(code, false);
    }
    let selected = desktop.press(DOWN);
    let focus = nagi_ui::color(nagi_ui::ThemeMode::Light, nagi_ui::ColorRole::Focus);
    let focus = [focus.red, focus.green, focus.blue, focus.alpha];
    let row_bottom = search_focus_row_bottom(&selected, 320);
    // Editing the query drops selection. Restoring it draws the same result,
    // so the press must select the result before the existing open action runs.
    desktop.press(BACKSPACE);
    desktop.send(BACKSPACE, false);
    let unselected = desktop.press(38);
    let outline = (usize::from(row_bottom) * 320 + 8) * 4;
    assert_ne!(unselected[outline..outline + 4], focus);
    desktop.pointer_button(1, true, 12, row_bottom - 2);
    assert_eq!(desktop.end(), launch("org.nagi.files"));
}

#[test]
fn a_click_from_the_previous_search_draw_cannot_open_an_app_after_the_query_is_cleared() {
    let mut desktop = Desktop::start((320, 200), Locale::EnUs, apps());
    desktop.frame();
    desktop.press(TAB);
    desktop.press(FILES_INITIAL);
    desktop.send(FILES_INITIAL, false);
    let selected = desktop.press(DOWN);
    let former_row = search_focus_row_bottom(&selected, 320);

    desktop.send(BACKSPACE, true);
    desktop.pointer_button(1, true, 12, former_row - 2);
    desktop.send(BACKSPACE, false);
    let cleared = desktop.frame();
    assert_ne!(cleared, selected);

    desktop.press(NOTES[0]);
    desktop.send(NOTES[0], false);
    let selected = desktop.press(DOWN);
    let notes = search_focus_row_bottom(&selected, 320);
    desktop.pointer_button(1, true, 12, notes - 2);
    assert_eq!(desktop.end(), launch("org.nagi.notes"));
}

#[test]
fn desktop_close_during_a_search_pointer_open_keeps_the_result_unanswered() {
    let (home_owner, was_asked, owner) = owner_that_never_answers_an_open(Silence::Waits);
    let mut desktop = start_owner(home_owner);
    desktop.frame();
    desktop.press(TAB);
    desktop.press(FILES_INITIAL);
    desktop.send(FILES_INITIAL, false);
    let selected = desktop.press(DOWN);
    let row = search_focus_row_bottom(&selected, 640);
    desktop.pointer_button(1, true, 12, row - 2);
    was_asked.recv_timeout(TIMEOUT).unwrap();
    desktop.frame();

    let Desktop { server, app } = desktop;
    drop(server);
    let closing = Instant::now();
    assert_eq!(
        app.recv_timeout(TIMEOUT).unwrap().unwrap(),
        SessionEnd::OpenUnanswered
    );
    assert!(closing.elapsed() < Duration::from_secs(1));
    assert!(
        !owner.join().unwrap(),
        "surface closure must not send another open"
    );
}

#[test]
fn search_pointer_refusal_returns_to_home_and_opens_only_the_next_clicked_app() {
    assert_pointer_open_after_search_refusal(false);
}

#[test]
fn search_pointer_refusal_allows_a_fresh_click_on_the_same_app_from_home() {
    assert_pointer_open_after_search_refusal(true);
}

fn assert_pointer_open_after_search_refusal(retry_same_app: bool) {
    let expected_refusal = refused_picture();
    let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
    pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
    let owner = std::thread::spawn(move || {
        let mut end = OwnerEnd::new();
        assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
        let apps = vec![
            owner_app("org.nagi.notes", "Notes"),
            owner_app("org.nagi.files", "Files"),
        ];
        end.reply(&mut pid_one, &HomeResult::Apps { apps }).unwrap();
        let next_app = if retry_same_app {
            "org.nagi.notes"
        } else {
            "org.nagi.files"
        };
        for (id, result) in [
            ("org.nagi.notes", HomeResult::OpenRefused),
            (next_app, HomeResult::OpenAccepted),
        ] {
            assert_eq!(
                next_app_operation(&mut end, &mut pid_one),
                HomeOperation::OpenApp { id: id.to_owned() }
            );
            end.reply(&mut pid_one, &result).unwrap();
        }
    });

    fn click_result(desktop: &mut Desktop, query: &[u16]) {
        desktop.press(TAB);
        for &code in query {
            desktop.press(code);
            desktop.send(code, false);
        }
        let selected = desktop.press(DOWN);
        let row_bottom = search_focus_row_bottom(&selected, 640);
        desktop.pointer_button(1, true, 12, row_bottom - 2);
    }

    let mut desktop = start_owner(home_owner);
    desktop.frame();
    click_result(&mut desktop, &NOTES);
    let first_picture = desktop.frame();
    let refused = if first_picture == expected_refusal {
        first_picture
    } else {
        desktop.frame()
    };
    assert!(
        refused == expected_refusal,
        "expected the Home refusal view"
    );

    let chosen = if retry_same_app {
        refused
    } else {
        desktop.press(DOWN)
    };
    let row = home_focus_row_top(&chosen, 640);
    desktop.pointer_button(1, false, 12, row + 2);
    desktop.pointer_button(1, true, 12, row + 2);
    desktop.frame();
    assert_eq!(desktop.end(), SessionEnd::Opened);
    owner.join().unwrap();
}

#[test]
fn search_ignores_secondary_release_and_border_clicks_before_an_intended_open() {
    let mut desktop = Desktop::start((320, 200), Locale::EnUs, apps());
    desktop.frame();
    desktop.press(TAB);
    desktop.press(FILES_INITIAL);
    desktop.send(FILES_INITIAL, false);
    let selected = desktop.press(DOWN);
    let files = search_focus_row_bottom(&selected, 320);
    for (button, pressed, x) in [(2, true, 12), (1, false, 12), (1, true, 0)] {
        desktop.pointer_button(button, pressed, x, files - 2);
    }

    desktop.press(BACKSPACE);
    desktop.send(BACKSPACE, false);
    desktop.press(NOTES[0]);
    desktop.send(NOTES[0], false);
    let selected = desktop.press(DOWN);
    let notes = search_focus_row_bottom(&selected, 320);
    desktop.pointer_button(1, true, 12, notes - 2);
    assert_eq!(desktop.end(), launch("org.nagi.notes"));
}

#[test]
fn search_pointer_keeps_one_owner_request_in_flight_until_the_surface_closes() {
    let (home_owner, was_asked, owner) = owner_that_never_answers_an_open(Silence::Waits);
    let mut desktop = start_owner(home_owner);
    desktop.frame();
    desktop.press(TAB);
    desktop.press(FILES_INITIAL);
    desktop.send(FILES_INITIAL, false);
    let selected = desktop.press(DOWN);
    let files = search_focus_row_bottom(&selected, 640);

    desktop.pointer_button(1, true, 12, files - 2);
    was_asked.recv_timeout(TIMEOUT).unwrap();
    desktop.frame();
    desktop.pointer_button(1, false, 12, files - 2);
    desktop.pointer_button(1, true, 12, files - 2);
    desktop.frame();

    let Desktop { server, app } = desktop;
    drop(server);
    assert_eq!(
        app.recv_timeout(TIMEOUT).unwrap().unwrap(),
        SessionEnd::OpenUnanswered
    );
    assert!(
        !owner.join().unwrap(),
        "a repeat Search click reached the owner"
    );
}

#[test]
fn late_home_owner_listing_populates_only_the_current_search_query() {
    let (home_owner, mut pid_one) = UnixStream::pair().unwrap();
    pid_one.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut desktop = start_owner(home_owner);
    let mut end = OwnerEnd::new();
    assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
    end.reply(&mut pid_one, &HomeResult::AppsUnavailable)
        .unwrap();
    desktop.frame();

    desktop.press(ENTER);
    assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
    desktop.press(TAB);
    desktop.press(FILES_INITIAL);
    desktop.send(FILES_INITIAL, false);
    desktop.press(BACKSPACE);
    desktop.send(BACKSPACE, false);
    let pending_notes = desktop.press(NOTES[0]);
    desktop.send(NOTES[0], false);

    end.reply(
        &mut pid_one,
        &HomeResult::Apps {
            apps: vec![
                owner_app("org.nagi.files", "Files"),
                owner_app("org.nagi.notes", "Notes"),
            ],
        },
    )
    .unwrap();
    let notes = desktop.frame();
    assert!(
        notes != pending_notes,
        "the delayed listing did not populate Search"
    );
    let selected = desktop.press(DOWN);
    desktop.pointer_button(1, true, 12, search_focus_row_bottom(&selected, 640) - 2);
    desktop.frame();
    assert_eq!(
        next_app_operation(&mut end, &mut pid_one),
        HomeOperation::OpenApp {
            id: "org.nagi.notes".to_owned()
        }
    );
    end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap();
    assert_eq!(desktop.end(), SessionEnd::Opened);
}

#[test]
fn search_pointer_opens_the_clicked_match_instead_of_the_keyboard_selection() {
    let matching_apps = || {
        RegistrySnapshot::new(vec![
            app("org.nagi.first", "Finder", 1, AppAvailability::NagiRuntime),
            app("org.nagi.second", "Folder", 2, AppAvailability::NagiRuntime),
        ])
        .unwrap()
    };
    let open_search = |desktop: &mut Desktop| {
        desktop.frame();
        desktop.press(TAB);
        desktop.press(FILES_INITIAL);
        desktop.send(FILES_INITIAL, false);
        desktop.press(DOWN)
    };
    let mut keyboard = Desktop::start((320, 200), Locale::EnUs, matching_apps());
    let mut pointer = Desktop::start((320, 200), Locale::EnUs, matching_apps());
    let first = open_search(&mut pointer);
    assert_eq!(first, open_search(&mut keyboard));
    keyboard.send(ENTER, true);
    let expected = keyboard.end();
    assert!(
        expected == launch("org.nagi.first") || expected == launch("org.nagi.second"),
        "the keyboard did not open one of the two matching apps"
    );

    let second = pointer.press(DOWN);
    let clicked = search_focus_row_bottom(&first, 320);
    assert_ne!(clicked, search_focus_row_bottom(&second, 320));
    pointer.pointer_button(1, true, 12, clicked - 2);
    assert_eq!(pointer.end(), expected);
}

#[test]
fn unavailable_search_pointer_result_matches_keyboard_and_allows_a_new_query() {
    let mut pointer = Desktop::start((320, 200), Locale::EnUs, apps());
    let mut keyboard = Desktop::start((320, 200), Locale::EnUs, apps());
    let select_calendar = |desktop: &mut Desktop| {
        desktop.frame();
        desktop.press(TAB);
        desktop.press(46); // c
        desktop.send(46, false);
        desktop.press(DOWN)
    };
    let selected = select_calendar(&mut pointer);
    assert_eq!(selected, select_calendar(&mut keyboard));
    let calendar = search_focus_row_bottom(&selected, 320);
    pointer.pointer_button(1, true, 12, calendar - 2);
    let refused = pointer.frame();
    assert_ne!(refused, selected);
    assert_eq!(refused, keyboard.press(ENTER));

    keyboard.press(ESC);
    keyboard.send(ESC, false);
    keyboard.send(ESC, true);
    assert_eq!(keyboard.end(), SessionEnd::Closed);
    pointer.press(BACKSPACE);
    pointer.send(BACKSPACE, false);
    pointer.press(FILES_INITIAL);
    pointer.send(FILES_INITIAL, false);
    let selected = pointer.press(DOWN);
    pointer.pointer_button(1, true, 12, search_focus_row_bottom(&selected, 320) - 2);
    assert_eq!(pointer.end(), launch("org.nagi.files"));
}

#[test]
fn leaving_search_restores_home_and_clicks_the_intended_home_row() {
    let mut desktop = Desktop::start((320, 200), Locale::JaJp, apps());
    desktop.frame();
    let notes = home_focus_row_top(&desktop.press(DOWN), 320);
    let files = desktop.press(DOWN);
    assert_ne!(notes, home_focus_row_top(&files, 320));

    desktop.press(TAB);
    desktop.press(FILES_INITIAL);
    desktop.send(FILES_INITIAL, false);
    let search = desktop.press(DOWN);
    assert_ne!(search, files);
    let restored = desktop.press(ESC);
    assert_eq!(restored, files);
    desktop.pointer_button(1, true, 12, notes + 2);
    assert_eq!(desktop.end(), launch("org.nagi.notes"));
}
