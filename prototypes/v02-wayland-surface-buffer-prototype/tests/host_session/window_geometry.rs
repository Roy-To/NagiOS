use super::*;
use smithay::{
    utils::Rectangle,
    wayland::{compositor::with_states, shell::xdg::SurfaceCachedState},
};

#[test]
fn committing_window_geometry_and_size_limits_keeps_the_full_shm_snapshot() {
    let mut session = connect();
    let window = session.open();
    let current = || {
        with_states(&window.target, |states| {
            let state = *states.cached_state.get::<SurfaceCachedState>().current();
            (state.geometry, state.min_size, state.max_size)
        })
    };
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&window.target, owner.clone(), 5, 4).unwrap();
    let (tx, rx) = mpsc::channel();
    let hook = register_wl_surface_commit_hook::<Host, _>(&window.target, owner, move |result| {
        tx.send(result.unwrap()).unwrap();
    })
    .unwrap();

    // A 2x2 window is surrounded by client-drawn shadows in a 5x4 buffer.
    window.role.set_window_geometry(2, 1, 2, 2);
    window.toplevel.set_min_size(1, 2);
    window.toplevel.set_max_size(4, 3);
    session.exchange();
    let unconstrained = (0, 0).into();
    assert_eq!(current(), (None, unconstrained, unconstrained));

    let buffer = session.map_size(&window, (5, 4));
    assert_eq!(rx.try_recv().unwrap(), SurfaceCommitOutcome::Imported);
    let geometry = Some(Rectangle::new((2, 1).into(), (2, 2).into()));
    let constrained = (geometry, (1, 2).into(), (4, 3).into());
    assert_eq!(current(), constrained);
    let snapshot = slot.lock().unwrap().front_buffer().unwrap().clone();
    assert_eq!((snapshot.width, snapshot.height), (5, 4));
    let expected_pixels = [
        0x11u8, 0x22, 0x33, 0xff, 0x44, 0x55, 0x66, 0xff, 0x77, 0x88, 0x99, 0xff, 0xaa, 0xbb, 0xcc,
        0xff,
    ]
    .repeat(5);
    assert_eq!(snapshot.pixels.as_ref(), expected_pixels.as_slice());

    // Reset both limits without resending geometry or attaching another buffer.
    window.toplevel.set_min_size(0, 0);
    window.toplevel.set_max_size(0, 0);
    session.exchange();
    assert_eq!(current(), constrained);
    window.surface.commit();
    session.exchange();
    assert_eq!(rx.try_recv().unwrap(), SurfaceCommitOutcome::Unchanged);
    assert_eq!(current(), (geometry, unconstrained, unconstrained));
    assert_eq!(slot.lock().unwrap().front_buffer(), Some(&snapshot));
    assert!(session.app.windows[window.index].releases.is_empty());

    remove_post_commit_hook(&window.target, hook);
    session.destroy(window, buffer);
}
