//! Observe output names and releases on a v4 binding alongside the fixture's v2 binding.
use super::{connect, App, Host, Mode, Output, PhysicalProperties, Scale, Session, Subpixel};
use smithay::reexports::wayland_server::Resource;
use std::sync::mpsc;
use wayland_client::{
    protocol::{wl_output, wl_output::WlOutput, wl_registry, wl_registry::WlRegistry},
    Connection, Dispatch, Proxy, QueueHandle,
};

#[derive(Debug, PartialEq)]
enum Notice {
    Bound(u32, WlOutput),
    Name(WlOutput, String),
    Scale(WlOutput, i32),
    Done(WlOutput),
    Removed(u32),
}

impl Dispatch<WlRegistry, mpsc::Sender<Notice>> for App {
    fn event(
        _: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        tx: &mpsc::Sender<Notice>,
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == "wl_output" => {
                assert!(version >= 4);
                let output = registry.bind(name, 4, q, tx.clone());
                tx.send(Notice::Bound(name, output)).unwrap();
            }
            wl_registry::Event::GlobalRemove { name } => tx.send(Notice::Removed(name)).unwrap(),
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, mpsc::Sender<Notice>> for App {
    fn event(
        _: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        tx: &mpsc::Sender<Notice>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let notice = match event {
            wl_output::Event::Name { name } => Notice::Name(output.clone(), name),
            wl_output::Event::Scale { factor } => Notice::Scale(output.clone(), factor),
            wl_output::Event::Done => Notice::Done(output.clone()),
            _ => return,
        };
        tx.send(notice).unwrap();
    }
}

#[test]
fn reconnecting_a_named_output_replaces_the_binding_and_scale() {
    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let client = window.target.client().unwrap();
    let v4_count = |output: &Output| {
        output
            .client_outputs(&client)
            .filter(|o| o.version() == 4)
            .count()
    };
    let (tx, rx) = mpsc::channel::<Notice>();
    let _registry = session
        .connection
        .display()
        .get_registry(&session.queue.handle(), tx);
    let plug = |session: &mut Session, factor| {
        let output = Output::new(
            "external".into(),
            PhysicalProperties {
                size: (480, 270).into(),
                subpixel: Subpixel::Unknown,
                make: "synthetic".into(),
                model: "host".into(),
            },
        );
        let mode = Mode {
            size: (1920, 1080).into(),
            refresh: 60_000,
        };
        output.change_current_state(Some(mode), None, Some(Scale::Integer(factor)), None);
        output.set_preferred(mode);
        let global = output.create_global::<Host>(&session.display.handle());
        session.exchange();
        let Notice::Bound(name, binding) = rx.try_recv().unwrap() else {
            panic!("expected a new output global");
        };
        session.exchange();
        assert_eq!(v4_count(&output), 1);
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [
                Notice::Name(binding.clone(), "external".into()),
                Notice::Scale(binding.clone(), factor),
                Notice::Done(binding.clone()),
            ]
        );
        (output, global, name, binding)
    };

    let (original, global, name, old) = plug(&mut session, 1);
    let display = session.display.handle();
    display.disable_global::<Host>(global.clone());
    session.exchange();
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Notice::Removed(name)]);
    // Removing the advertisement leaves the bound resource alive until release.
    assert!(old.is_alive());
    assert_eq!(v4_count(&original), 1);
    let old_id = old.id();
    old.release();
    session.exchange();
    assert!(!old.is_alive());
    assert_eq!(v4_count(&original), 0);
    display.remove_global::<Host>(global);

    let (replacement, _, _, new) = plug(&mut session, 2);
    assert_ne!(old_id, new.id());
    assert!(new.is_alive());
    new.release();
    session.exchange();
    assert_eq!(v4_count(&replacement), 0);
    assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
    assert!(session.app.windows[window.index].releases.is_empty());
    session.destroy(window, buffer);
}
