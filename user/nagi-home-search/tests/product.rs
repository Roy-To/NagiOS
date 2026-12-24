//! The product session against the real Desktop side of the surface contract.
#![cfg(all(unix, feature = "linux-product-entry"))]

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;

use nagi_desktop_surface_contract::{
    InputSecurityMode, SurfaceClientConfig, SurfaceClientError, SurfaceInputKind,
    SurfaceOwnerBinding, SurfaceReady, SurfaceServer, DESKTOP_SURFACE_APP_ID,
};
use nagi_home_owner_channel::{HomeApp as OwnerApp, HomeOperation, HomeResult, OwnerEnd};
use nagi_home_search::product::{
    run_owner_surface, run_surface, NoAppList, SessionEnd, APP_IDENTIFIER,
};
use nagi_home_search::registry::{AppAvailability, AppDescriptor, IconMetadata, RegistrySnapshot};
use nagi_home_search::{
    AppRegistry, CapabilityContext, CapabilityId, Locale, RegistryError, TypedAction,
};
use nagi_model::AppId;

const ESC: u16 = 1;
const TAB: u16 = 15;
const ENTER: u16 = 28;
const LEFT_SHIFT: u16 = 42;
const UP: u16 = 103;
const DOWN: u16 = 108;
/// n, o, t, e, s
const NOTES: [u16; 5] = [49, 24, 20, 18, 31];

/// A picture or an end that does not come fails the test instead of hanging it.
const TIMEOUT: Duration = Duration::from_secs(10);

type End = Result<SessionEnd, SurfaceClientError>;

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
        let mut server = SurfaceServer::new(desktop_stream, owner, config, ready).unwrap();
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
        let mut server = SurfaceServer::new(desktop_stream, owner, config, ready).unwrap();
        server.initialize().unwrap();
        server.focus(1).unwrap();
        let (ended, app) = channel();
        std::thread::spawn(move || {
            let _ = ended.send(run_owner_surface(
                app_stream,
                owner_stream,
                locale,
                capabilities,
            ));
        });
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

/// The Desktop queues keys while Home draws. All of them count, in order.
#[test]
fn keys_that_waited_for_a_frame_are_all_applied_in_order() {
    let mut desktop = Desktop::start((640, 480), Locale::EnUs, apps());
    // Frames are read later, so sending never waits for one.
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
    // One picture each for Home, Search and the chosen row, and at least one
    // for the text.
    assert!(pictures.len() >= 4);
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
