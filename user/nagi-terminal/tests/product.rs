#![cfg(all(unix, feature = "linux-product-entry"))]

use nagi_desktop_surface_contract::{
    InputSecurityMode, SurfaceClientConfig, SurfaceInputEvent, SurfaceInputKind,
    SurfaceOwnerBinding, SurfaceReady, SurfaceServer, DESKTOP_SURFACE_APP_ID,
};
use nagi_localization::Locale;
use nagi_sdk::AppId;
use nagi_terminal::app::{InputEvent, RunEnd};
use nagi_terminal::product::{
    exit_code, open_workspace, run_surface, run_surface_with_workspace, start_terminal,
    InputTranslator, WorkspaceUnavailable, APP_IDENTIFIER, WORKSPACE_ROOT,
};
use nagi_terminal::scrollback::LineKind;
use nagi_terminal::Outcome;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

const ENTER: u16 = 28;
/// e, x, i, t
const EXIT: [u16; 4] = [18, 45, 23, 20];
/// t, o, u, c, h, space, a
const TOUCH_A: [u16; 7] = [20, 24, 22, 46, 35, 57, 30];

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let base =
            std::env::temp_dir().join(format!("nagi-terminal-product-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        Self(base)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The places where the storage area cannot be opened, with the reason.
fn unusable_areas(temp: &TempRoot) -> Vec<(PathBuf, WorkspaceUnavailable)> {
    let file = temp.path("file");
    std::fs::write(&file, b"x").unwrap();
    let folder = temp.path("folder");
    std::fs::create_dir(&folder).unwrap();
    let link = temp.path("link");
    std::os::unix::fs::symlink(&folder, &link).unwrap();
    vec![
        (temp.path("missing"), WorkspaceUnavailable::Missing),
        (file, WorkspaceUnavailable::NotADirectory),
        (link, WorkspaceUnavailable::Link),
    ]
}

fn event(focus_generation: u64, kind: SurfaceInputKind) -> SurfaceInputEvent {
    SurfaceInputEvent {
        surface_id: 1,
        surface_generation: 1,
        focus_generation,
        sequence: 1,
        kind,
    }
}

fn key(code: u16) -> SurfaceInputKind {
    SurfaceInputKind::Key {
        code,
        pressed: true,
    }
}

#[test]
fn input_translation_reports_returned_focus_before_the_key() {
    let mut input = InputTranslator::new();
    let a = InputEvent::Key {
        code: 30,
        pressed: true,
    };
    assert_eq!(input.translate(&event(1, key(30))), [a]);
    assert_eq!(input.translate(&event(1, key(30))), [a]);
    assert_eq!(
        input.translate(&event(2, key(30))),
        [InputEvent::FocusReturned, a],
        "a new focus generation means focus left and came back"
    );
    assert_eq!(
        input.translate(&event(2, SurfaceInputKind::PointerMotion { x: 1, y: 2 })),
        [InputEvent::Pointer]
    );
    assert_eq!(
        input.translate(&event(
            2,
            SurfaceInputKind::PointerButton {
                button: 1,
                pressed: true,
                x: 1,
                y: 2,
            }
        )),
        [InputEvent::Pointer]
    );
}

#[test]
fn product_draws_on_the_assigned_surface_and_ends_on_exit() {
    let (app_stream, desktop_stream) = UnixStream::pair().unwrap();
    let ready = SurfaceReady {
        surface_id: 5,
        surface_generation: 2,
        max_width: 640,
        max_height: 480,
    };
    let owner = SurfaceOwnerBinding::new("terminal-test-session", 40, 3, 5, 2).unwrap();
    let config = SurfaceClientConfig {
        app_id: AppId::from_identifier(APP_IDENTIFIER),
        desktop_id: DESKTOP_SURFACE_APP_ID,
        correlation_id: ready.correlation_id(),
    };
    let mut server = SurfaceServer::new(desktop_stream, owner, config, ready).unwrap();
    server.initialize().unwrap();
    server.focus(1).unwrap();

    let app = std::thread::spawn(move || run_surface(app_stream, Locale::EnUs));

    let next_frame = |server: &mut SurfaceServer| {
        while server.receive_frame().unwrap() != Some(true) {}
        server.presented_frame().unwrap().clone()
    };
    let first = next_frame(&mut server);
    assert_eq!((first.width, first.height), (640, 480));
    assert_eq!(first.pixels.len(), 640 * 480 * 4);
    for code in EXIT.into_iter().chain([ENTER]) {
        // Enter ends Terminal, so its release could meet a closed stream;
        // send only the press for it.
        let presses: &[bool] = if code == ENTER {
            &[true]
        } else {
            &[true, false]
        };
        for &pressed in presses {
            assert!(server
                .dispatch_input(
                    InputSecurityMode::Ordinary,
                    SurfaceInputKind::Key { code, pressed },
                )
                .unwrap());
        }
        if code != ENTER {
            let frame = next_frame(&mut server);
            assert_eq!((frame.width, frame.height), (640, 480));
        }
    }
    let end = app.join().unwrap().unwrap();
    assert_eq!(end, RunEnd::Exited { code: 0 });
}

#[test]
fn product_stays_live_and_draws_inside_a_small_assigned_surface() {
    let temp = TempRoot::new();
    let area = temp.path("area");
    std::fs::create_dir(&area).unwrap();
    for (width, height, has_glyph_row) in [(1, 1, false), (1, 200, false), (32, 20, true)] {
        let (app_stream, desktop_stream) = UnixStream::pair().unwrap();
        desktop_stream
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let ready = SurfaceReady {
            surface_id: 8,
            surface_generation: 1,
            max_width: width,
            max_height: height,
        };
        let owner = SurfaceOwnerBinding::new("terminal-small-surface", 43, 3, 8, 1).unwrap();
        let config = SurfaceClientConfig {
            app_id: AppId::from_identifier(APP_IDENTIFIER),
            desktop_id: DESKTOP_SURFACE_APP_ID,
            correlation_id: ready.correlation_id(),
        };
        let mut server = SurfaceServer::new(desktop_stream, owner, config, ready).unwrap();
        server.initialize().unwrap();
        server.focus(1).unwrap();
        let root = area.clone();
        let app =
            std::thread::spawn(move || run_surface_with_workspace(app_stream, Locale::EnUs, &root));

        let check_frame = |server: &mut SurfaceServer| {
            loop {
                match server.receive_frame().unwrap() {
                    Some(true) => break,
                    Some(false) => {}
                    None => panic!("Terminal closed before drawing at {width}×{height}"),
                }
            }
            let frame = server.presented_frame().unwrap();
            assert_eq!((frame.width, frame.height), (width, height));
            let contains_ink = frame
                .pixels
                .chunks_exact(4)
                .any(|pixel| pixel == nagi_terminal::screen::FOREGROUND);
            assert_eq!(contains_ink, has_glyph_row);
        };

        check_frame(&mut server);
        assert!(server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: EXIT[0],
                    pressed: true
                },
            )
            .unwrap());
        check_frame(&mut server);
        drop(server);
        assert_eq!(app.join().unwrap().unwrap(), RunEnd::InputClosed);
    }
}

#[test]
fn product_stops_with_code_zero_when_the_desktop_closes_the_surface() {
    let (app_stream, desktop_stream) = UnixStream::pair().unwrap();
    let ready = SurfaceReady {
        surface_id: 6,
        surface_generation: 1,
        max_width: 320,
        max_height: 200,
    };
    let owner = SurfaceOwnerBinding::new("terminal-test-session", 41, 3, 6, 1).unwrap();
    let config = SurfaceClientConfig {
        app_id: AppId::from_identifier(APP_IDENTIFIER),
        desktop_id: DESKTOP_SURFACE_APP_ID,
        correlation_id: ready.correlation_id(),
    };
    let mut server = SurfaceServer::new(desktop_stream, owner, config, ready).unwrap();
    server.initialize().unwrap();
    let app = std::thread::spawn(move || run_surface(app_stream, Locale::JaJp));
    while server.receive_frame().unwrap() != Some(true) {}
    drop(server);
    let end = app.join().unwrap().unwrap();
    assert_eq!(end, RunEnd::InputClosed);
    assert_eq!(exit_code(end), 0);
}

#[test]
fn the_product_workspace_is_the_area_pid1_mounts_at_data() {
    assert_eq!(WORKSPACE_ROOT, "/data");
}

#[test]
fn open_workspace_names_why_the_area_cannot_be_used() {
    let temp = TempRoot::new();
    for (path, reason) in unusable_areas(&temp) {
        assert_eq!(open_workspace(&path).err(), Some(reason), "{path:?}");
    }
    let area = temp.path("area");
    std::fs::create_dir(&area).unwrap();
    assert!(open_workspace(&area).is_ok());

    // A folder that cannot be read. Skipped where permissions do not apply
    // to the test user (for example when the tests run as root).
    use std::os::unix::fs::PermissionsExt;
    let locked = temp.path("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_dir(&locked).is_err() {
        assert_eq!(
            open_workspace(&locked).err(),
            Some(WorkspaceUnavailable::Unreadable)
        );
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn without_the_area_terminal_shows_why_and_refuses_workspace_commands() {
    let temp = TempRoot::new();
    for (path, reason) in unusable_areas(&temp) {
        for locale in [Locale::EnUs, Locale::JaJp] {
            let mut terminal = start_terminal(locale, &path);
            let first = terminal.scrollback().lines().next().unwrap().clone();
            assert_eq!(first.kind, LineKind::Error);
            assert_eq!(
                first.text,
                nagi_terminal::messages::text(locale, reason.message_key())
            );
            for line in ["ls", "pwd", "touch a", "mkdir b"] {
                assert_eq!(terminal.submit(line), Some(Outcome::Failed), "{line}");
            }
            assert_eq!(terminal.submit("echo ok"), Some(Outcome::Succeeded));
            let host = temp.0.to_string_lossy().into_owned();
            assert!(terminal
                .scrollback()
                .lines()
                .all(|line| !line.text.contains(&host) && !line.text.contains("/data")));
        }
        assert!(!path.join("a").exists() && !path.join("b").exists());
    }
}

#[test]
fn with_the_area_workspace_commands_act_inside_it() {
    let temp = TempRoot::new();
    let area = temp.path("area");
    std::fs::create_dir(&area).unwrap();
    let mut terminal = start_terminal(Locale::EnUs, &area);
    assert!(terminal.scrollback().lines().next().is_none());
    assert_eq!(terminal.submit("mkdir notes"), Some(Outcome::Succeeded));
    assert_eq!(
        terminal.submit("touch notes/a.txt"),
        Some(Outcome::Succeeded)
    );
    assert_eq!(terminal.submit("ls notes"), Some(Outcome::Succeeded));
    assert_eq!(terminal.submit("pwd"), Some(Outcome::Succeeded));
    assert!(area.join("notes/a.txt").is_file());
    let shown: Vec<String> = terminal
        .scrollback()
        .lines()
        .map(|line| line.text.clone())
        .collect();
    assert!(shown.iter().any(|line| line.contains("a.txt")));
    assert!(shown.iter().any(|line| line == "/"));
    let host = temp.0.to_string_lossy().into_owned();
    assert!(shown.iter().all(|line| !line.contains(&host)));
}

#[test]
fn product_entry_writes_typed_files_into_the_area() {
    assert_product_entry_writes_typed_file(false);
}

#[test]
fn product_entry_releases_a_lost_shift_before_typing_after_focus_returns() {
    assert_product_entry_writes_typed_file(true);
}

fn assert_product_entry_writes_typed_file(returned_focus: bool) {
    let temp = TempRoot::new();
    let area = temp.path("area");
    std::fs::create_dir(&area).unwrap();
    let (app_stream, desktop_stream) = UnixStream::pair().unwrap();
    desktop_stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let ready = SurfaceReady {
        surface_id: 7,
        surface_generation: 1,
        max_width: 320,
        max_height: 200,
    };
    let owner = SurfaceOwnerBinding::new("terminal-test-session", 42, 3, 7, 1).unwrap();
    let config = SurfaceClientConfig {
        app_id: AppId::from_identifier(APP_IDENTIFIER),
        desktop_id: DESKTOP_SURFACE_APP_ID,
        correlation_id: ready.correlation_id(),
    };
    let mut server = SurfaceServer::new(desktop_stream, owner, config, ready).unwrap();
    server.initialize().unwrap();
    server.focus(1).unwrap();
    let root = area.clone();
    let app =
        std::thread::spawn(move || run_surface_with_workspace(app_stream, Locale::EnUs, &root));
    while server.receive_frame().unwrap() != Some(true) {}
    if returned_focus {
        const LEFT_SHIFT: u16 = 42;
        assert!(server
            .dispatch_input(InputSecurityMode::Ordinary, key(LEFT_SHIFT))
            .unwrap());
        server.blur(2).unwrap();
        assert!(!server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: LEFT_SHIFT,
                    pressed: false,
                },
            )
            .unwrap());
        server.focus(3).unwrap();
        assert!(server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::PointerMotion { x: 12, y: 14 },
            )
            .unwrap());
    }
    let typed: Vec<u16> = TOUCH_A
        .into_iter()
        .chain([ENTER])
        .chain(EXIT)
        .chain([ENTER])
        .collect();
    for (n, &code) in typed.iter().enumerate() {
        // The last Enter ends Terminal, so its release could meet a closed
        // stream; send only the press for it.
        let presses: &[bool] = if n + 1 < typed.len() {
            &[true, false]
        } else {
            &[true]
        };
        for &pressed in presses {
            assert!(server
                .dispatch_input(
                    InputSecurityMode::Ordinary,
                    SurfaceInputKind::Key { code, pressed },
                )
                .unwrap());
        }
        // Every key but the last Enter, which ends Terminal, draws a frame.
        if n + 1 < typed.len() {
            while server.receive_frame().unwrap() != Some(true) {}
        }
        if n == TOUCH_A.len() {
            assert!(
                area.join("a").is_file(),
                "the lowercase command did not run"
            );
        }
    }
    let end = app.join().unwrap().unwrap();
    assert_eq!(end, RunEnd::Exited { code: 0 });
    assert_eq!(area.read_dir().unwrap().count(), 1);
}

#[test]
fn exit_codes_follow_how_the_loop_ended() {
    assert_eq!(exit_code(RunEnd::Exited { code: 0 }), 0);
    assert_eq!(exit_code(RunEnd::Exited { code: 3 }), 3);
    assert_eq!(exit_code(RunEnd::InputClosed), 0);
    assert_eq!(exit_code(RunEnd::InputFailed), 1);
    assert_eq!(exit_code(RunEnd::FrameFailed), 1);
}
