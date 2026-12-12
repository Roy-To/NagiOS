//! Synthetic redraw timing for committed wl_surface.frame requests.
use super::{connect, App, Window};
use smithay::wayland::compositor::{with_states, SurfaceAttributes};
use std::sync::mpsc;
use wayland_client::{
    backend::ObjectId, protocol::wl_callback, Connection, Dispatch, Proxy, QueueHandle,
};

type Completion = (ObjectId, u32);

impl Dispatch<wl_callback::WlCallback, mpsc::Sender<Completion>> for App {
    fn event(
        _: &mut Self,
        callback: &wl_callback::WlCallback,
        event: wl_callback::Event,
        tx: &mpsc::Sender<Completion>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { callback_data } = event {
            tx.send((callback.id(), callback_data)).unwrap();
        }
    }
}

// The fixture has no physical display. Drive a single surface's redraw
// explicitly, leaving any requests awaiting the next commit untouched.
fn redraw(window: &Window, time_ms: u32) {
    with_states(&window.target, |states| {
        let mut attributes = states.cached_state.get::<SurfaceAttributes>();
        for callback in attributes.current().frame_callbacks.drain(..) {
            callback.done(time_ms);
        }
    });
}

#[test]
fn frame_callbacks_wait_for_commit_and_fire_once_in_order_per_surface() {
    let mut session = connect();
    let first = session.open();
    let a = session.map(&first);
    let second = session.open();
    let b = session.map(&second);
    let q = session.queue.handle();
    let (tx, rx) = mpsc::channel::<Completion>();

    let early = first.surface.frame(&q, tx.clone());
    session.exchange();
    redraw(&first, 10);
    session.exchange();
    assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));

    first.surface.commit();
    let later = first.surface.frame(&q, tx.clone());
    first.surface.commit();
    let other = second.surface.frame(&q, tx);
    second.surface.commit();
    session.exchange();
    assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));

    redraw(&first, 20);
    session.exchange();
    assert_eq!(
        rx.try_iter().collect::<Vec<_>>(),
        [(early.id(), 20), (later.id(), 20)]
    );
    assert!(!early.is_alive() && !later.is_alive());
    assert!(other.is_alive());

    redraw(&first, 30);
    redraw(&second, 40);
    session.exchange();
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), [(other.id(), 40)]);
    assert!(!other.is_alive());
    assert!(session.app.windows[first.index].releases.is_empty());
    assert!(session.app.windows[second.index].releases.is_empty());
    session.destroy(first, a);
    session.destroy(second, b);
}
