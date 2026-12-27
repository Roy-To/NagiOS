#![cfg(unix)]

use nagi_calendar_core::store::EventStore;
use nagi_calendar_core::{
    model::{CalendarId, EventDraft, EventId, EventRevision, Interval, Schedule},
    time::Instant,
    Error,
};
use nagi_calendar_product::product::{
    C1SessionBoundCalendarProvider, CalendarProductRuntime, SessionBoundCalendarStore,
    UnavailableProductCalendarStore,
};
use std::{
    os::unix::net::UnixStream,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

struct GateProbe {
    calls: Arc<AtomicUsize>,
    store: UnavailableProductCalendarStore,
    live: bool,
}

impl C1SessionBoundCalendarProvider for GateProbe {
    type Store = UnavailableProductCalendarStore;

    fn with_live_session_effect<R>(
        &mut self,
        effect: impl FnOnce(&mut Self::Store) -> R,
    ) -> Result<R, nagi_calendar_product::product::C1SessionUnavailable> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.live {
            Ok(effect(&mut self.store))
        } else {
            Err(nagi_calendar_product::product::C1SessionUnavailable)
        }
    }
}

fn draft() -> EventDraft {
    EventDraft::new(
        CalendarId::new("cal_1").unwrap(),
        "Calendar product",
        Schedule::Instant(Interval::new(Instant(10), Instant(20)).unwrap()),
    )
}

#[test]
fn every_product_call_enters_the_c1_session_effect() {
    let calls = Arc::new(AtomicUsize::new(0));
    let provider = GateProbe {
        calls: Arc::clone(&calls),
        store: UnavailableProductCalendarStore,
        live: true,
    };
    let mut store = SessionBoundCalendarStore::new(provider);
    let calendar = CalendarId::new("cal_1").unwrap();
    let id = EventId::new("event_1").unwrap();
    let revision = EventRevision::new(1).unwrap();

    assert_eq!(store.create(draft()), Err(Error::ProductStoreUnavailable));
    assert_eq!(store.get(&id), Err(Error::ProductStoreUnavailable));
    assert_eq!(
        store.list(&calendar, 10),
        Err(Error::ProductStoreUnavailable)
    );
    assert_eq!(
        store.search(&calendar, "product", 10),
        Err(Error::ProductStoreUnavailable)
    );
    assert_eq!(
        store.update(&id, revision, draft()),
        Err(Error::ProductStoreUnavailable)
    );
    assert_eq!(
        store.delete(&id, revision),
        Err(Error::ProductStoreUnavailable)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 6);
}

#[test]
fn expired_c1_session_rejects_the_effect_before_store_access() {
    let calls = Arc::new(AtomicUsize::new(0));
    let provider = GateProbe {
        calls: Arc::clone(&calls),
        store: UnavailableProductCalendarStore,
        live: false,
    };
    let mut store = SessionBoundCalendarStore::new(provider);

    assert_eq!(store.create(draft()), Err(Error::ProductStoreUnavailable));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn unavailable_product_store_fails_closed_before_any_calendar_state_is_claimed() {
    let mut store = UnavailableProductCalendarStore;
    let calendar = CalendarId::new("cal_1").unwrap();
    let id = EventId::new("event_1").unwrap();
    let revision = EventRevision::new(1).unwrap();

    assert_eq!(store.create(draft()), Err(Error::ProductStoreUnavailable));
    assert_eq!(store.get(&id), Err(Error::ProductStoreUnavailable));
    assert_eq!(
        store.list(&calendar, 10),
        Err(Error::ProductStoreUnavailable)
    );
    assert_eq!(
        store.search(&calendar, "product", 10),
        Err(Error::ProductStoreUnavailable)
    );
    assert_eq!(
        store.update(&id, revision, draft()),
        Err(Error::ProductStoreUnavailable)
    );
    assert_eq!(
        store.delete(&id, revision),
        Err(Error::ProductStoreUnavailable)
    );
}

#[test]
fn inherited_surface_shows_unavailable_storage_and_accepts_its_close_button() {
    use nagi_desktop_surface_contract::{
        InputSecurityMode, SurfaceClientConfig, SurfaceInputKind, SurfaceOwnerBinding,
        SurfaceServer,
    };
    use nagi_localization::Locale;
    use std::io::{ErrorKind, Read};
    use std::time::Duration;

    let (app_stream, desktop_stream) = UnixStream::pair().unwrap();
    app_stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut close_observer = desktop_stream.try_clone().unwrap();
    close_observer
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let ready = nagi_desktop_surface_contract::SurfaceReady {
        surface_id: 19,
        surface_generation: 7,
        max_width: 800,
        max_height: 600,
    };
    let owner = SurfaceOwnerBinding::new("calendar-session", 31, 4, 19, 7).unwrap();
    let config = SurfaceClientConfig {
        app_id: nagi_calendar_core::AppId::from_identifier(b"org.nagi.calendar"),
        desktop_id: nagi_calendar_core::AppId::from_identifier(b"org.nagi.desktop"),
        correlation_id: ready.correlation_id(),
    };
    let mut server = SurfaceServer::new(desktop_stream, owner, config, ready).unwrap();
    server.initialize().unwrap();
    server.focus(1).unwrap();

    let mut runtime = CalendarProductRuntime::from_inherited_stream(app_stream).unwrap();
    assert_eq!(runtime.surface_ready(), ready);
    assert!(!runtime.has_c1_provider());

    let server_worker = std::thread::spawn(move || {
        let mut server = server;
        while server.receive_frame().unwrap() != Some(true) {}
        let frame = server.presented_frame().unwrap().clone();
        let mut send_pointer = |button, pressed, x, y| {
            assert!(server
                .dispatch_input(
                    InputSecurityMode::Ordinary,
                    SurfaceInputKind::PointerButton {
                        button,
                        pressed,
                        x,
                        y
                    },
                )
                .unwrap());
        };
        let mut buffer = [0];
        for (button, pressed, x, y) in [
            (2, true, 240, 185),
            (1, false, 240, 185),
            (1, true, 12, 185),
        ] {
            send_pointer(button, pressed, x, y);
            let observed = close_observer.read(&mut buffer);
            assert!(
                matches!(observed, Err(ref error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)),
                "invalid pointer input changed the channel state: {observed:?}"
            );
        }
        send_pointer(1, true, 240, 185);
        close_observer
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        assert_eq!(close_observer.read(&mut buffer).unwrap(), 0);
        frame
    });
    assert_eq!(runtime.present_unavailable_screen(Locale::JaJp).unwrap(), 1);
    runtime.wait_until_closed().unwrap();
    let frame = server_worker.join().unwrap();
    let border = nagi_ui::color(nagi_ui::ThemeMode::Light, nagi_ui::ColorRole::Border);
    let border_offset = (182 * 320 + 236) * 4;
    assert_eq!(
        &frame.pixels[border_offset..border_offset + 4],
        &[border.red, border.green, border.blue, border.alpha]
    );
    assert_eq!((frame.width, frame.height), (320, 200));
    assert_eq!(frame.pixels.len(), 320 * 200 * 4);
}
