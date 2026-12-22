use super::*;

#[test]
fn unmapping_clears_both_frames_and_remapping_requires_a_fresh_configure() {
    use SurfaceCommitOutcome::{Detached, Imported, Unchanged};

    let mut session = connect();
    let window = session.open();
    let index = window.index;
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&window.target, owner.clone(), 2, 2).unwrap();
    let (tx, rx) = mpsc::channel();
    let hook = register_wl_surface_commit_hook::<Host, _>(&window.target, owner, move |result| {
        tx.send(result).unwrap()
    })
    .unwrap();
    let outcome = || rx.try_recv().unwrap().unwrap();

    let first = session.map(&window);
    assert_eq!(outcome(), Imported);
    let second = session.map(&window);
    assert_eq!(outcome(), Imported);
    {
        let slot = slot.lock().unwrap();
        assert_eq!(slot.front_buffer().unwrap().frame_id, 2);
        assert_eq!(slot.back_buffer().unwrap().frame_id, 1);
    }
    assert_eq!(session.app.windows[index].releases, [first.id()]);

    // The client hides the window without a close request or role destruction.
    window.surface.attach(None, 0, 0);
    window.surface.commit();
    session.exchange();
    assert_eq!(outcome(), Detached);
    {
        let slot = slot.lock().unwrap();
        assert!(slot.front_buffer().is_none());
        assert!(slot.back_buffer().is_none());
    }
    let events = &mut session.app.windows[index];
    assert_eq!(events.close_requests, 0);
    assert!(events.acked.is_none());
    assert_eq!(
        std::mem::take(&mut events.releases),
        [first.id(), second.id()]
    );
    first.destroy();
    second.destroy();

    // xdg-shell requires a new bufferless commit before mapping the same role.
    window.surface.commit();
    session.exchange();
    assert_eq!(outcome(), Unchanged);
    assert_eq!(session.app.windows[index].close_requests, 0);
    let (serial, size) = session.app.windows[index].acked.take().unwrap();
    assert_ne!(serial, window.initial_serial);
    assert_eq!(size, (2, 2));
    assert!(session.host.ack.is_none());
    session.exchange();
    assert_eq!(
        session.host.ack.take(),
        Some((window.target.clone(), serial))
    );
    assert_eq!(session.app.windows[index].close_requests, 0);

    let next = session.map_pixels(&window, (2, 2), [0xff123456; 4]);
    assert_eq!(session.app.windows[index].close_requests, 0);
    assert_eq!(outcome(), Imported);
    {
        let slot = slot.lock().unwrap();
        let front = slot.front_buffer().unwrap();
        assert_eq!(front.frame_id, 3);
        assert_eq!(&*front.pixels, &[0x12, 0x34, 0x56, 255].repeat(4));
        assert!(slot.back_buffer().is_none());
    }
    assert!(session.app.windows[index].releases.is_empty());
    remove_post_commit_hook(&window.target, hook);
    session.destroy(window, next);
    assert_eq!(session.app.windows[index].close_requests, 0);
}

#[test]
fn remapping_preserves_a_received_close_request() {
    use SurfaceCommitOutcome::{Detached, Imported, Unchanged};

    let mut session = connect();
    let window = session.open();
    let index = window.index;
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let _slot = attach_to_wl_surface(&window.target, owner.clone(), 2, 2).unwrap();
    let (tx, rx) = mpsc::channel();
    let hook = register_wl_surface_commit_hook::<Host, _>(&window.target, owner, move |result| {
        tx.send(result).unwrap();
    })
    .unwrap();
    let outcome = || rx.try_recv().unwrap().unwrap();

    let buffer = session.map(&window);
    assert_eq!(outcome(), Imported);
    session.host.window(&window.target).send_close();
    session.exchange();
    assert_eq!(session.app.windows[index].close_requests, 1);

    session.detach_after_close(&window, 1);
    assert_eq!(outcome(), Detached);
    assert_eq!(
        std::mem::take(&mut session.app.windows[index].releases),
        [buffer.id()]
    );
    buffer.destroy();

    window.surface.commit();
    session.exchange();
    assert_eq!(outcome(), Unchanged);
    assert_eq!(session.app.windows[index].close_requests, 1);
    let (serial, size) = session.app.windows[index].acked.take().unwrap();
    assert_ne!(serial, window.initial_serial);
    assert_eq!(size, (2, 2));
    session.exchange();
    assert_eq!(
        session.host.ack.take(),
        Some((window.target.clone(), serial))
    );
    assert_eq!(session.app.windows[index].close_requests, 1);

    let remapped = session.map(&window);
    assert_eq!(outcome(), Imported);
    assert_eq!(session.app.windows[index].close_requests, 1);
    let repainted = session.map_pixels(&window, (2, 2), [0xff123456; 4]);
    assert_eq!(outcome(), Imported);
    assert_eq!(session.app.windows[index].close_requests, 1);
    assert_eq!(
        std::mem::take(&mut session.app.windows[index].releases),
        [remapped.id()]
    );
    remapped.destroy();

    remove_post_commit_hook(&window.target, hook);
    session.destroy(window, repainted);
    assert_eq!(session.app.windows[index].close_requests, 1);
}
