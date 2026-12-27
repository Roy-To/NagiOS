use super::*;
use smithay::{backend::renderer::utils::with_renderer_surface_state, utils::Rectangle};
use wayland_client::protocol::wl_region;

struct RegionQueue;
delegate_noop!(RegionQueue: wl_region::WlRegion);

#[test]
fn switching_between_argb_and_xrgb_recomputes_opaque_coverage() {
    let mut session = connect();
    let window = session.open();
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&window.target, owner.clone(), 2, 2).unwrap();
    let hook = register_wl_surface_commit_hook::<Host, _>(&window.target, owner, |result| {
        assert_eq!(result.unwrap(), SurfaceCommitOutcome::Imported);
    })
    .unwrap();

    // The bytes never change. Only the buffer format tells us whether the
    // high byte in the right column represents alpha or unused padding.
    let words = [0xff112233u32, 0x40112233, 0xff112233, 0x40112233];
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(words.map(u32::to_ne_bytes).as_flattened())
        .unwrap();
    let q = session.queue.handle();
    let pool = session
        .app
        .shm
        .as_ref()
        .unwrap()
        .create_pool(file.as_fd(), 16, &q, ());
    let [argb, xrgb, reset] = [
        wl_shm::Format::Argb8888,
        wl_shm::Format::Xrgb8888,
        wl_shm::Format::Argb8888,
    ]
    .map(|format| pool.create_buffer(0, 2, 2, 8, format, &q, window.index));
    pool.destroy();

    let regions = session.connection.new_event_queue::<RegionQueue>();
    let region = session
        .app
        .compositor
        .as_ref()
        .unwrap()
        .create_region(&regions.handle(), ());
    region.add(0, 0, 2, 2);
    region.subtract(1, 0, 1, 2);
    window.surface.set_opaque_region(Some(&region));
    region.destroy();

    let check = |session: &mut Session, buffer: &wl_buffer::WlBuffer, width: Option<i32>, alpha| {
        window.surface.attach(Some(buffer), 0, 0);
        window.surface.damage(0, 0, 2, 2);
        window.surface.commit();
        session.exchange();
        with_renderer_surface_state(&window.target, |state| {
            let expected = width.map(|w| [Rectangle::from_size((w, 2).into())]);
            assert_eq!(
                state.opaque_regions(),
                expected.as_ref().map(|r| r.as_slice())
            );
        })
        .unwrap();
        let slot = slot.lock().unwrap();
        let pixels = &slot.front_buffer().unwrap().pixels;
        assert_eq!(
            [pixels[3], pixels[7], pixels[11], pixels[15]],
            [255, alpha, 255, alpha]
        );
    };
    let releases =
        |session: &mut Session| std::mem::take(&mut session.app.windows[window.index].releases);

    check(&mut session, &argb, Some(1), 0x40);
    assert!(releases(&mut session).is_empty());
    check(&mut session, &xrgb, Some(2), 255);
    assert_eq!(releases(&mut session), [argb.id()]);
    check(&mut session, &argb, Some(1), 0x40);
    assert_eq!(releases(&mut session), [xrgb.id()]);
    xrgb.destroy();

    // With no hint the renderer cannot assume any ARGB pixels are opaque.
    window.surface.set_opaque_region(None);
    check(&mut session, &reset, None, 0x40);
    assert_eq!(releases(&mut session), [argb.id()]);
    argb.destroy();
    remove_post_commit_hook(&window.target, hook);
    session.destroy(window, reset);
}
