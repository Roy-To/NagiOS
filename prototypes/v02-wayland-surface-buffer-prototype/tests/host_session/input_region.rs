use super::*;
use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    utils::{Logical, Point, Rectangle},
    wayland::compositor::{with_states, SurfaceAttributes},
};
use wayland_client::protocol::wl_region;

delegate_noop!(App: ignore wl_region::WlRegion);

// The two synthetic windows share an origin and have no subsurfaces.
fn accepts_input(window: &Window, point: Point<i32, Logical>) -> bool {
    let size = with_renderer_surface_state(&window.target, |state| state.surface_size()).flatten();
    if !size.is_some_and(|size| Rectangle::from_size(size).contains(point)) {
        return false;
    }
    with_states(&window.target, |states| {
        states
            .cached_state
            .get::<SurfaceAttributes>()
            .current()
            .input_region
            .as_ref()
            .is_none_or(|region| region.contains(point))
    })
}

#[test]
fn pointer_passes_through_a_hole_only_after_the_input_region_is_committed() {
    let mut session = connect();
    let back = session.open();
    let a = session.map(&back);
    let front = session.open();
    let b = session.map(&front);
    session.focus(Some(&front), 1);

    let aim = |session: &mut Session, serial: u32, x, expected: Option<&Window>| {
        let point = Point::from((x, 0));
        let hit = [&front, &back]
            .into_iter()
            .find(|window| accepts_input(window, point));
        session.pointer.motion(
            &mut session.host,
            hit.map(|window| (window.target.clone(), (0., 0.).into())),
            &MotionEvent {
                location: point.to_f64(),
                serial: serial.into(),
                time: serial,
            },
        );
        session.pointer.frame(&mut session.host);
        session.exchange();
        assert_eq!(
            session.app.pointer_focus.as_ref(),
            expected.map(|window| &window.surface)
        );
        assert_eq!(session.app.keyboard_focus.as_ref(), Some(&front.surface));
    };

    let region = session
        .app
        .compositor
        .as_ref()
        .unwrap()
        .create_region(&session.queue.handle(), ());
    region.add(0, 0, 3, 2);
    region.subtract(1, 0, 1, 2);
    front.surface.set_input_region(Some(&region));
    // set_input_region takes a copy. Refilling the hole cannot change it.
    region.add(1, 0, 1, 2);
    region.destroy();
    session.exchange();
    aim(&mut session, 3, 1, Some(&front));
    front.surface.commit();
    session.exchange();
    aim(&mut session, 4, 1, Some(&back));
    aim(&mut session, 5, 0, Some(&front));
    aim(&mut session, 6, 2, None); // Region extends beyond both buffers.

    front.surface.set_input_region(None);
    session.exchange();
    aim(&mut session, 7, 1, Some(&back));
    front.surface.commit();
    session.exchange();
    aim(&mut session, 8, 1, Some(&front));
    assert!(session
        .app
        .windows
        .iter()
        .all(|events| events.releases.is_empty()));

    session.focus(None, 9);
    session.destroy(front, b);
    session.destroy(back, a);
}
