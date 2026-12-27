//! Exercise SHM imports through the Wayland commit hook.
use super::{
    attach_to_wl_surface, connect, register_wl_surface_commit_hook, remove_post_commit_hook, Host,
    SurfaceBufferError, SurfaceCommitOutcome, SurfaceOwnerBinding,
};
use std::sync::mpsc;
use wayland_client::Proxy;

#[test]
fn oversized_shm_import_preserves_both_frames_and_allows_recovery() {
    let mut session = connect();
    let window = session.open();
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&window.target, owner.clone(), 2, 2).unwrap();
    let (tx, rx) = mpsc::channel();
    let hook = register_wl_surface_commit_hook::<Host, _>(&window.target, owner, move |outcome| {
        tx.send(outcome).unwrap();
    })
    .unwrap();

    let first = session.map(&window);
    let second = session.map_pixels(&window, (2, 2), [0xff123456; 4]);
    assert_eq!(
        rx.try_iter().collect::<Vec<_>>(),
        [Ok(SurfaceCommitOutcome::Imported); 2]
    );
    let (front, back) = {
        let slot = slot.lock().unwrap();
        (
            slot.front_buffer().unwrap().clone(),
            slot.back_buffer().unwrap().clone(),
        )
    };
    assert_eq!((front.frame_id, back.frame_id), (2, 1));

    // The SHM layout is valid, but the slot only admits frames up to 2x2.
    let oversized = session.map_size(&window, (3, 2));
    assert_eq!(
        rx.try_recv().unwrap(),
        Err(SurfaceBufferError::InvalidDimensions)
    );
    {
        let slot = slot.lock().unwrap();
        assert_eq!(slot.front_buffer(), Some(&front));
        assert_eq!(slot.back_buffer(), Some(&back));
    }

    let recovered = session.map_pixels(&window, (2, 2), [0xffabcdef; 4]);
    assert_eq!(rx.try_recv().unwrap(), Ok(SurfaceCommitOutcome::Imported));
    {
        let slot = slot.lock().unwrap();
        let frame = slot.front_buffer().unwrap();
        assert_eq!(frame.frame_id, 3);
        assert_eq!(&*frame.pixels, &[0xab, 0xcd, 0xef, 255].repeat(4));
        assert_eq!(slot.back_buffer(), Some(&front));
    }

    // Smithay still owns the Wayland buffers, including the rejected import.
    let releases = &mut session.app.windows[window.index].releases;
    assert_eq!(*releases, [first.id(), second.id(), oversized.id()]);
    releases.clear();
    first.destroy();
    second.destroy();
    oversized.destroy();
    remove_post_commit_hook(&window.target, hook);
    session.destroy(window, recovered);
}
