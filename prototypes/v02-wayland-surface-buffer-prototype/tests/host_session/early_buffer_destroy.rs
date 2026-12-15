use super::*;
use smithay::backend::renderer::utils::with_renderer_surface_state;

#[test]
fn destroying_a_mapped_buffer_keeps_its_snapshot_until_it_leaves_both_slots() {
    let mut session = connect();
    let window = session.open();
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&window.target, owner.clone(), 2, 2).unwrap();
    let hook = register_wl_surface_commit_hook::<Host, _>(&window.target, owner, |result| {
        assert_eq!(result.unwrap(), SurfaceCommitOutcome::Imported);
    })
    .unwrap();

    // Observe the renderer without retaining a Buffer that would delay release.
    let mapped = || {
        with_renderer_surface_state(&window.target, |state| {
            assert_eq!(state.surface_size(), Some((2, 2).into()));
            let buffer = state.buffer().unwrap();
            (buffer.id().protocol_id(), buffer.is_alive())
        })
        .unwrap()
    };
    let first = session.map(&window);
    let id = first.id().protocol_id();
    assert_eq!(mapped(), (id, true));
    let original = Arc::downgrade(&slot.lock().unwrap().front_buffer().unwrap().pixels);
    assert!(session.app.windows[window.index].releases.is_empty());

    // Destroy only the protocol object. Never modify or reuse its SHM storage.
    first.destroy();
    session.exchange();
    assert_eq!(mapped(), (id, false));
    {
        let slot = slot.lock().unwrap();
        let front = slot.front_buffer().unwrap();
        assert_eq!(front.frame_id, 1);
        assert!(Arc::ptr_eq(&front.pixels, &original.upgrade().unwrap()));
    }

    let second = session.map_pixels(&window, (2, 2), [0xff123456; 4]);
    assert_eq!(mapped(), (second.id().protocol_id(), true));
    assert!(session.app.windows[window.index].releases.is_empty());
    {
        let slot = slot.lock().unwrap();
        let back = slot.back_buffer().unwrap();
        assert_eq!(back.frame_id, 1);
        assert!(Arc::ptr_eq(&back.pixels, &original.upgrade().unwrap()));
        let front = slot.front_buffer().unwrap();
        assert_eq!(front.frame_id, 2);
        assert_eq!(&*front.pixels, &[0x12, 0x34, 0x56, 255].repeat(4));
    }

    let third = session.map(&window);
    assert!(original.upgrade().is_none());
    assert_eq!(
        std::mem::take(&mut session.app.windows[window.index].releases),
        [second.id()]
    );
    second.destroy();
    remove_post_commit_hook(&window.target, hook);
    session.destroy(window, third);
}
