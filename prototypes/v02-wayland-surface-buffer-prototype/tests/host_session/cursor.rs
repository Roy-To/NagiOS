//! A cursor has a surface and a buffer but no xdg_toplevel.
use super::{connect, App, CursorImageStatus};
use smithay::{
    input::pointer::CursorImageSurfaceData,
    reexports::wayland_server::Resource,
    wayland::{
        compositor::{get_role, with_states},
        seat::CURSOR_IMAGE_ROLE,
    },
};
use std::sync::mpsc;
use wayland_client::{protocol::wl_pointer, Connection, Dispatch, Proxy, QueueHandle};

impl Dispatch<wl_pointer::WlPointer, mpsc::Sender<u32>> for App {
    fn event(
        _: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        tx: &mpsc::Sender<u32>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Enter { serial, .. } = event {
            tx.send(serial).unwrap();
        }
    }
}

#[test]
fn cursor_surface_commits_and_releases_its_buffer_without_a_toplevel() {
    let mut session = connect();
    let window = session.open();
    // Reuse a released 2x2 buffer for the cursor. Keep both client objects
    // alive so that a release of the window's current buffer is observable.
    let image = session.map(&window);
    let current = session.map_pixels(&window, (2, 2), [0xff112233; 4]);
    assert_eq!(
        std::mem::take(&mut session.app.windows[window.index].releases),
        [image.id()]
    );

    let q = session.queue.handle();
    let (tx, rx) = mpsc::channel::<u32>();
    let pointer = session
        .app
        .clipboard
        .seat
        .as_ref()
        .unwrap()
        .get_pointer(&q, tx);
    let cursor = session
        .app
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&q, ());
    session.exchange();
    session.focus(Some(&window), 1);
    let serial = rx.try_recv().unwrap();
    pointer.set_cursor(serial, Some(&cursor), 1, 0);
    cursor.attach(Some(&image), 0, 0);
    cursor.damage(0, 0, 2, 2);
    cursor.commit();
    session.exchange();

    let Some(CursorImageStatus::Surface(target)) = session.host.cursor.take() else {
        panic!("expected a cursor surface");
    };
    assert_eq!(target.id().protocol_id(), cursor.id().protocol_id());
    assert_eq!(get_role(&target), Some(CURSOR_IMAGE_ROLE));
    with_states(&target, |states| {
        let cursor = states.data_map.get::<CursorImageSurfaceData>().unwrap();
        assert_eq!(cursor.lock().unwrap().hotspot, (1, 0).into());
    });
    assert!(session.app.windows[window.index].releases.is_empty());

    pointer.set_cursor(serial, None, 0, 0);
    session.exchange();
    assert_eq!(session.host.cursor.take(), Some(CursorImageStatus::Hidden));
    cursor.destroy();
    session.exchange();
    assert!(!target.is_alive());
    assert_eq!(
        std::mem::take(&mut session.app.windows[window.index].releases),
        [image.id()]
    );
    assert_eq!(session.host.shell.toplevel_surfaces().len(), 1);
    session.assert_focus(Some(&window));
    image.destroy();
    pointer.release();
    session.focus(None, 3);
    session.destroy(window, current);
}
