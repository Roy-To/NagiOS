use super::*;
use smithay::{backend::renderer::utils::with_renderer_surface_state, utils::Transform};

// Only this test needs wl_surface.damage_buffer, introduced in version 4.
struct BindV4;

impl Dispatch<wl_registry::WlRegistry, BindV4> for App {
    fn event(
        app: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &BindV4,
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            if interface == "wl_compositor" {
                assert!(version >= 4);
                app.compositor = Some(registry.bind(name, 4, q, ()));
            }
        }
    }
}

#[test]
fn a_quarter_turn_transforms_surface_damage_but_keeps_buffer_coordinates() {
    let mut session = connect();
    let _registry = session
        .connection
        .display()
        .get_registry(&session.queue.handle(), BindV4);
    session.exchange();
    let window = session.open();
    assert_eq!(window.surface.version(), 4);
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&window.target, owner.clone(), 2, 2).unwrap();
    let hook = register_wl_surface_commit_hook::<Host, _>(&window.target, owner, |result| {
        assert_eq!(result.unwrap(), SurfaceCommitOutcome::Imported);
    })
    .unwrap();

    window
        .surface
        .set_buffer_transform(wl_output::Transform::_90);
    let first = session.map_pixels(
        &window,
        (2, 2),
        [0xffff0000, 0xff00ff00, 0xff0000ff, 0xffffffff],
    );
    let second = session.map_pixels(
        &window,
        (2, 2),
        [0xffff0000, 0xff000000, 0xff000000, 0xffffffff],
    );
    assert_eq!(
        std::mem::take(&mut session.app.windows[window.index].releases),
        [first.id()]
    );
    let previous =
        with_renderer_surface_state(&window.target, |state| state.current_commit()).unwrap();

    // Only green and blue changed. Surface (0, 0) maps to buffer (1, 0).
    // The second request is already in buffer coordinates at (0, 1).
    window.surface.attach(Some(&first), 0, 0);
    window.surface.damage(0, 0, 1, 1);
    window.surface.damage_buffer(0, 1, 1, 1);
    window.surface.commit();
    session.exchange();
    with_renderer_surface_state(&window.target, |state| {
        assert_eq!(state.buffer_transform(), Transform::_90);
        let damage = state.damage_since(Some(previous));
        let covered = |x, y| damage.iter().any(|rect| rect.contains((x, y)));
        assert!(covered(1, 0) && covered(0, 1));
        assert!(!covered(0, 0) && !covered(1, 1));
    })
    .unwrap();

    {
        let slot = slot.lock().unwrap();
        let front = slot.front_buffer().unwrap();
        assert_eq!(front.frame_id, 3);
        // The import preserves the original RGBA row order.
        assert_eq!(
            &*front.pixels,
            &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255]
        );
        assert_eq!(slot.back_buffer().unwrap().frame_id, 2);
    }
    assert_eq!(
        std::mem::take(&mut session.app.windows[window.index].releases),
        [second.id()]
    );
    second.destroy();
    remove_post_commit_hook(&window.target, hook);
    session.destroy(window, first);
}
