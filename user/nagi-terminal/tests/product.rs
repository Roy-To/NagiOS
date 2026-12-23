#![cfg(all(unix, feature = "linux-product-entry"))]

use nagi_desktop_surface_contract::{
    InputSecurityMode, SurfaceClientConfig, SurfaceInputEvent, SurfaceInputKind,
    SurfaceOwnerBinding, SurfaceReady, SurfaceServer, DESKTOP_SURFACE_APP_ID,
};
use nagi_localization::Locale;
use nagi_sdk::AppId;
use nagi_terminal::app::{InputEvent, RunEnd};
use nagi_terminal::product::{exit_code, run_surface, InputTranslator, APP_IDENTIFIER};
use std::os::unix::net::UnixStream;

const ENTER: u16 = 28;
/// e, x, i, t
const EXIT: [u16; 4] = [18, 45, 23, 20];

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
        for pressed in [true, false] {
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
fn exit_codes_follow_how_the_loop_ended() {
    assert_eq!(exit_code(RunEnd::Exited { code: 0 }), 0);
    assert_eq!(exit_code(RunEnd::Exited { code: 3 }), 3);
    assert_eq!(exit_code(RunEnd::InputClosed), 0);
    assert_eq!(exit_code(RunEnd::InputFailed), 1);
    assert_eq!(exit_code(RunEnd::FrameFailed), 1);
}
