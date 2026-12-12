//! Buffer assignments become visible at wl_surface.commit.
use super::{
    attach_to_wl_surface, connect, register_wl_surface_commit_hook, remove_post_commit_hook, Host,
    SurfaceCommitOutcome, SurfaceOwnerBinding,
};
use std::sync::mpsc;
use wayland_client::Proxy;

#[test]
fn a_superseded_pending_attachment_is_neither_imported_nor_released() {
    let mut session = connect();
    let window = session.open();
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&window.target, owner.clone(), 2, 2).unwrap();
    let (tx, rx) = mpsc::channel();
    let hook = register_wl_surface_commit_hook::<Host, _>(&window.target, owner, move |result| {
        tx.send(result.unwrap()).unwrap();
    })
    .unwrap();

    let first = session.map(&window);
    assert_eq!(rx.try_recv().unwrap(), SurfaceCommitOutcome::Imported);
    let original = slot.lock().unwrap().front_buffer().unwrap().clone();

    // Deliver the attach to Smithay while the previous frame is still current.
    let pending = session.attach_pixels(&window, (2, 2), [0xff112211; 4]);
    session.exchange();
    assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
    assert!(session.app.windows[window.index].releases.is_empty());
    assert_eq!(slot.lock().unwrap().front_buffer(), Some(&original));

    let current = session.map_pixels(&window, (2, 2), [0xff123456; 4]);
    assert_eq!(
        rx.try_iter().collect::<Vec<_>>(),
        [SurfaceCommitOutcome::Imported]
    );
    {
        let slot = slot.lock().unwrap();
        let frame = slot.front_buffer().unwrap();
        assert_eq!(frame.frame_id, 2);
        assert_eq!(&*frame.pixels, &[0x12, 0x34, 0x56, 255].repeat(4));
        assert_eq!(slot.back_buffer(), Some(&original));
    }
    let releases = &mut session.app.windows[window.index].releases;
    assert_eq!(*releases, [first.id()]);
    releases.clear();
    first.destroy();
    remove_post_commit_hook(&window.target, hook);

    // Keep the unused buffer alive through the final release check.
    session.destroy(window, current);
    pending.destroy();
    session.exchange();
}
