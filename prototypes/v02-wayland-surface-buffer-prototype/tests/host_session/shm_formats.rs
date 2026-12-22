use super::*;
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::reexports::wayland_server::protocol::wl_shm::Format as ServerFormat;
use wl_shm::Format;

// Record the formats on a fresh binding after extending the server's list.
impl Dispatch<wl_registry::WlRegistry, mpsc::Sender<Format>> for App {
    fn event(
        app: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        tx: &mpsc::Sender<Format>,
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            if interface == "wl_shm" {
                app.shm = Some(registry.bind(name, 1, q, tx.clone()));
            }
        }
    }
}

impl Dispatch<wl_shm::WlShm, mpsc::Sender<Format>> for App {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        event: wl_shm::Event,
        tx: &mpsc::Sender<Format>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_shm::Event::Format { format } = event {
            tx.send(format.into_result().unwrap()).unwrap();
        }
    }
}

#[test]
fn an_advertised_abgr_buffer_is_not_imported_as_argb() {
    let mut session = connect();
    session.exchange();
    session.host.shm.update_formats([ServerFormat::Abgr8888]);
    let (tx, formats) = mpsc::channel::<Format>();
    let _registry = session
        .connection
        .display()
        .get_registry(&session.queue.handle(), tx);
    session.exchange();
    let window = session.open();
    let advertised = formats.try_iter().collect::<Vec<_>>();
    for format in [Format::Abgr8888, Format::Argb8888, Format::Xrgb8888] {
        assert!(advertised.contains(&format));
    }

    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&window.target, owner.clone(), 2, 2).unwrap();
    let (tx, rx) = mpsc::channel();
    let hook = register_wl_surface_commit_hook::<Host, _>(&window.target, owner, move |result| {
        tx.send(result).unwrap();
    })
    .unwrap();

    // Identical storage and stride, with distinct red and blue components.
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&0xff123456u32.to_ne_bytes().repeat(4))
        .unwrap();
    let q = session.queue.handle();
    let pool = session
        .app
        .shm
        .as_ref()
        .unwrap()
        .create_pool(file.as_fd(), 16, &q, ());
    let [abgr, argb] = [Format::Abgr8888, Format::Argb8888]
        .map(|format| pool.create_buffer(0, 2, 2, 8, format, &q, window.index));
    pool.destroy();
    let commit = |session: &mut Session, buffer: &wl_buffer::WlBuffer| {
        window.surface.attach(Some(buffer), 0, 0);
        window.surface.damage(0, 0, 2, 2);
        window.surface.commit();
        session.exchange();
        rx.try_recv().unwrap()
    };

    assert_eq!(
        commit(&mut session, &abgr),
        Err(SurfaceBufferError::UnsupportedShmFormat)
    );
    with_renderer_surface_state(&window.target, |state| {
        let current = state.buffer().unwrap();
        assert!(current.is_alive());
        assert_eq!(current.id().protocol_id(), abgr.id().protocol_id());
    })
    .unwrap();
    assert!(session.app.windows[window.index].releases.is_empty());
    {
        let slot = slot.lock().unwrap();
        assert!(slot.front_buffer().is_none() && slot.back_buffer().is_none());
    }

    assert_eq!(
        commit(&mut session, &argb),
        Ok(SurfaceCommitOutcome::Imported)
    );
    {
        let slot = slot.lock().unwrap();
        let front = slot.front_buffer().unwrap();
        assert_eq!(front.frame_id, 1);
        assert_eq!(&*front.pixels, &[0x12, 0x34, 0x56, 255].repeat(4));
        assert!(slot.back_buffer().is_none());
    }
    assert_eq!(
        std::mem::take(&mut session.app.windows[window.index].releases),
        [abgr.id()]
    );
    abgr.destroy();
    remove_post_commit_hook(&window.target, hook);
    session.destroy(window, argb);
}
