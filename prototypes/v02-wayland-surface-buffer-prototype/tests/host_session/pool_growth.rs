//! Two windows sharing a resizable wl_shm_pool.
use super::{
    attach_to_wl_surface, connect, register_wl_surface_commit_hook, remove_post_commit_hook, Host,
    Session, SurfaceCommitOutcome, SurfaceOwnerBinding, Window,
};
use std::{os::fd::AsFd, os::unix::fs::FileExt};
use wayland_client::{
    protocol::{wl_buffer::WlBuffer, wl_shm::Format},
    Proxy,
};

fn commit(session: &mut Session, window: &Window, buffer: &WlBuffer) {
    window.surface.attach(Some(buffer), 0, 0);
    window.surface.damage(0, 0, 2, 2);
    window.surface.commit();
    session.exchange();
}

#[test]
fn growing_a_live_shm_pool_preserves_buffers_created_before_the_resize() {
    const FRAME_BYTES: i32 = 2 * 2 * 4;
    const TAIL: i32 = 64 * 1024;

    let mut session = connect();
    let first = session.open();
    let second = session.open();
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&second.target, owner.clone(), 2, 2).unwrap();
    let hook = register_wl_surface_commit_hook::<Host, _>(&second.target, owner, |result| {
        assert_eq!(result.unwrap(), SurfaceCommitOutcome::Imported);
    })
    .unwrap();

    let file = tempfile::tempfile().unwrap();
    let write_frame = |offset: i32, pixel: u32| {
        file.write_all_at(&pixel.to_ne_bytes().repeat(4), offset as u64)
            .unwrap();
    };
    write_frame(0, 0xff112233);
    let q = session.queue.handle();
    let pool = session
        .app
        .shm
        .as_ref()
        .unwrap()
        .create_pool(file.as_fd(), FRAME_BYTES, &q, ());
    let buffer = |offset, window: &Window| {
        pool.create_buffer(offset, 2, 2, 8, Format::Argb8888, &q, window.index)
    };
    let active = buffer(0, &first);
    let spare = buffer(0, &second);
    commit(&mut session, &first, &active);

    // Extend the backing file before asking Smithay to remap the pool. The
    // new pixels lie beyond the page holding the original two buffers.
    write_frame(TAIL, 0xff445566);
    pool.resize(TAIL + FRAME_BYTES);
    let tail = buffer(TAIL, &second);
    pool.destroy();
    commit(&mut session, &second, &tail);
    assert!(session.app.windows[first.index].releases.is_empty());
    assert!(session.app.windows[second.index].releases.is_empty());
    let original = slot.lock().unwrap().front_buffer().unwrap().clone();
    assert_eq!(original.frame_id, 1);
    assert_eq!(&*original.pixels, &[0x44, 0x55, 0x66, 255].repeat(4));

    // Only the first window uses offset zero so far. Wait for its release
    // before rewriting the region shared with the pre-resize spare.
    session.destroy(first, active);
    assert!(session.app.windows[second.index].releases.is_empty());
    write_frame(0, 0xff778899);
    commit(&mut session, &second, &spare);
    {
        let slot = slot.lock().unwrap();
        let front = slot.front_buffer().unwrap();
        assert_eq!(front.frame_id, 2);
        assert_eq!(&*front.pixels, &[0x77, 0x88, 0x99, 255].repeat(4));
        assert_eq!(slot.back_buffer(), Some(&original));
    }
    assert_eq!(
        std::mem::take(&mut session.app.windows[second.index].releases),
        [tail.id()]
    );
    tail.destroy();
    remove_post_commit_hook(&second.target, hook);
    session.destroy(second, spare);
}
