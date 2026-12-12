//! A single synthetic client, with no display socket or physical devices.
#[path = "host_session/clipboard.rs"]
mod clipboard;

use nagi_desktop_surface_contract::SurfaceOwnerBinding;
use nagi_v02_wayland_surface_buffer_prototype::{
    attach_to_wl_surface, register_wl_surface_commit_hook, SurfaceBufferError, SurfaceCommitOutcome,
};
use smithay::{
    backend::input::KeyState,
    backend::renderer::utils::on_commit_buffer_handler,
    delegate_compositor, delegate_output, delegate_seat, delegate_shm, delegate_xdg_shell,
    input::{
        keyboard::{FilterResult, KeyboardHandle, Keycode, XkbConfig},
        pointer::{MotionEvent, PointerHandle},
        Seat, SeatHandler, SeatState,
    },
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::wayland_server::{
        backend::ClientData,
        protocol::{wl_seat, wl_surface::WlSurface},
        Client, Display, DisplayHandle, Resource,
    },
    utils::Serial,
    wayland::{
        buffer::BufferHandler,
        compositor::{CompositorClientState, CompositorHandler, CompositorState},
        output::OutputHandler,
        selection::data_device::{set_data_device_focus, DataDeviceState},
        shell::xdg::{
            Configure, PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler,
            XdgShellState,
        },
    },
    wayland::{
        compositor::remove_post_commit_hook,
        shm::{ShmHandler, ShmState},
    },
};
use std::{io::Write, os::fd::AsFd, os::unix::net::UnixStream, sync::mpsc, sync::Arc};
use wayland_client::{
    backend::ObjectId,
    delegate_noop,
    protocol::{
        wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry,
        wl_seat as client_seat, wl_shm, wl_shm_pool, wl_surface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

#[derive(Default)]
struct Peer(CompositorClientState);
impl ClientData for Peer {}

struct Host {
    display: DisplayHandle,
    data_device: DataDeviceState,
    shm: ShmState,
    seats: SeatState<Self>,
    compositor: CompositorState,
    shell: XdgShellState,
    ack: Option<(WlSurface, Serial)>,
    destroyed: Option<WlSurface>,
}

impl Host {
    fn window(&self, surface: &WlSurface) -> &ToplevelSurface {
        self.shell
            .toplevel_surfaces()
            .iter()
            .find(|window| window.wl_surface() == surface)
            .unwrap()
    }
}

impl ShmHandler for Host {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}
delegate_shm!(Host);
impl BufferHandler for Host {
    fn buffer_destroyed(
        &mut self,
        _: &smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
    ) {
    }
}
impl CompositorHandler for Host {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<Peer>().unwrap().0
    }
    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        let window = self.window(surface);
        if !window.is_initial_configure_sent() {
            window.with_pending_state(|state| state.size = Some((2, 2).into()));
            window.send_configure();
        }
    }
}
impl XdgShellHandler for Host {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.shell
    }
    fn new_toplevel(&mut self, _: ToplevelSurface) {}
    fn ack_configure(&mut self, surface: WlSurface, config: Configure) {
        let Configure::Toplevel(config) = config else {
            panic!("expected a toplevel configure")
        };
        assert!(self.ack.replace((surface, config.serial)).is_none());
    }
    fn toplevel_destroyed(&mut self, window: ToplevelSurface) {
        assert!(self
            .destroyed
            .replace(window.wl_surface().clone())
            .is_none());
    }
    fn new_popup(&mut self, _: PopupSurface, _: PositionerState) {
        unreachable!()
    }
    fn grab(&mut self, _: PopupSurface, _: wl_seat::WlSeat, _: Serial) {
        unreachable!()
    }
    fn reposition_request(&mut self, _: PopupSurface, _: PositionerState, _: u32) {
        unreachable!()
    }
}
impl SeatHandler for Host {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;
    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seats
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        set_data_device_focus(&self.display, seat, focused.and_then(Resource::client));
    }
}
impl OutputHandler for Host {}
delegate_output!(Host);
delegate_seat!(Host);
delegate_compositor!(Host);
delegate_xdg_shell!(Host);

#[derive(Default)]
struct WindowEvents {
    pending_size: Option<(i32, i32)>,
    acked: Option<(Serial, (i32, i32))>,
    closed: bool,
    releases: Vec<ObjectId>,
}

#[derive(Debug, PartialEq)]
enum KeyboardEvent {
    Enter(u32, wl_surface::WlSurface, Vec<u8>),
    Leave(u32, wl_surface::WlSurface),
    Key(u32, u32, wl_keyboard::KeyState),
}

#[derive(Default)]
struct App {
    clipboard: clipboard::Clipboard,
    keyboard_events: Vec<KeyboardEvent>,
    shm: Option<wl_shm::WlShm>,
    compositor: Option<wl_compositor::WlCompositor>,
    shell: Option<xdg_wm_base::XdgWmBase>,
    windows: Vec<WindowEvents>,
    output_events: Vec<(ObjectId, wl_output::Event)>,
    keyboard_focus: Option<wl_surface::WlSurface>,
    pointer_focus: Option<wl_surface::WlSurface>,
    motion: Option<(f64, f64)>,
}
impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        app: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
            ..
        } = event
        {
            match interface.as_str() {
                "wl_output" if version >= 2 => {
                    let _: wl_output::WlOutput = registry.bind(name, 2, q, ());
                }
                "wl_shm" => app.shm = Some(registry.bind(name, 1, q, ())),
                "wl_seat" => {
                    app.clipboard.seat = Some(registry.bind(name, 5, q, ()));
                }
                "wl_data_device_manager" if version >= 2 => {
                    app.clipboard.manager = Some(registry.bind(name, 2, q, ()));
                }
                "wl_compositor" => app.compositor = Some(registry.bind(name, 1, q, ())),
                "xdg_wm_base" => app.shell = Some(registry.bind(name, 1, q, ())),
                _ => {}
            }
        }
    }
}
delegate_noop!(App: ignore wl_compositor::WlCompositor);
delegate_noop!(App: ignore wl_surface::WlSurface);
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        shell: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, usize> for App {
    fn event(
        app: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        &index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            let events = &mut app.windows[index];
            let size = events.pending_size.take().expect("missing toplevel size");
            surface.ack_configure(serial);
            assert!(events.acked.replace((serial.into(), size)).is_none());
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, usize> for App {
    fn event(
        app: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        &index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                assert!(app.windows[index]
                    .pending_size
                    .replace((width, height))
                    .is_none());
            }
            xdg_toplevel::Event::Close => {
                assert!(!app.windows[index].closed);
                app.windows[index].closed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for App {
    fn event(
        app: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(
            event,
            wl_output::Event::Scale { .. } | wl_output::Event::Done
        ) {
            app.output_events.push((output.id(), event));
        }
    }
}
impl Dispatch<client_seat::WlSeat, ()> for App {
    fn event(
        _: &mut Self,
        seat: &client_seat::WlSeat,
        event: client_seat::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let client_seat::Event::Capabilities { capabilities } = event {
            let caps = capabilities.into_result().unwrap();
            assert!(
                caps.contains(client_seat::Capability::Keyboard | client_seat::Capability::Pointer)
            );
            seat.get_keyboard(q, ());
            seat.get_pointer(q, ());
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter {
                serial,
                surface,
                keys,
            } => {
                app.keyboard_events
                    .push(KeyboardEvent::Enter(serial, surface.clone(), keys));
                assert!(app.keyboard_focus.replace(surface).is_none());
            }
            wl_keyboard::Event::Leave { serial, surface } => {
                assert_eq!(app.keyboard_focus.take().as_ref(), Some(&surface));
                app.keyboard_events
                    .push(KeyboardEvent::Leave(serial, surface));
            }
            wl_keyboard::Event::Key {
                serial, key, state, ..
            } => {
                assert!(app.keyboard_focus.is_some());
                app.keyboard_events.push(KeyboardEvent::Key(
                    serial,
                    key,
                    state.into_result().unwrap(),
                ));
            }
            _ => {}
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { surface, .. } => {
                assert!(app.pointer_focus.replace(surface).is_none());
            }
            wl_pointer::Event::Leave { surface, .. } => {
                assert_eq!(app.pointer_focus.take(), Some(surface));
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                assert!(app.pointer_focus.is_some());
                app.motion = Some((surface_x, surface_y));
            }
            _ => {}
        }
    }
}

delegate_noop!(App: ignore wl_shm::WlShm);
delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
impl Dispatch<wl_buffer::WlBuffer, usize> for App {
    fn event(
        app: &mut Self,
        buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        &index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            app.windows[index].releases.push(buffer.id());
        }
    }
}

struct Window {
    index: usize,
    initial_serial: Serial,
    surface: wl_surface::WlSurface,
    role: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    target: WlSurface,
}

struct Session {
    host: Host,
    app: App,
    display: Display<Host>,
    connection: Connection,
    queue: EventQueue<App>,
    seat: Seat<Host>,
    keyboard: KeyboardHandle<Host>,
    pointer: PointerHandle<Host>,
}

fn connect() -> Session {
    let (server, client) = UnixStream::pair().unwrap();
    let display = Display::<Host>::new().unwrap();
    let mut dh = display.handle();
    let mut host = Host {
        display: dh.clone(),
        data_device: DataDeviceState::new::<Host>(&dh),
        shm: ShmState::new::<Host>(&dh, []),
        seats: SeatState::new(),
        compositor: CompositorState::new::<Host>(&dh),
        shell: XdgShellState::new::<Host>(&dh),
        ack: None,
        destroyed: None,
    };
    let mut seat = host.seats.new_wl_seat(&dh, "synthetic");
    let keyboard = seat
        .add_keyboard(
            XkbConfig {
                layout: "us",
                ..Default::default()
            },
            200,
            25,
        )
        .unwrap();
    let pointer = seat.add_pointer();
    let _peer = dh.insert_client(server, Arc::new(Peer::default())).unwrap();
    let connection = Connection::from_socket(client).unwrap();
    let queue = connection.new_event_queue::<App>();
    let _registry = connection.display().get_registry(&queue.handle(), ());
    let mut session = Session {
        host,
        app: App::default(),
        display,
        connection,
        queue,
        seat,
        keyboard,
        pointer,
    };
    session.exchange();
    session
}

impl Session {
    fn exchange(&mut self) {
        self.connection.flush().unwrap();
        self.display.dispatch_clients(&mut self.host).unwrap();
        self.display.flush_clients().unwrap();
        if let Some(read) = self.queue.prepare_read() {
            match read.read() {
                Err(wayland_client::backend::WaylandError::Io(e))
                    if e.kind() == std::io::ErrorKind::WouldBlock => {}
                result => {
                    result.unwrap();
                }
            }
        }
        self.queue.dispatch_pending(&mut self.app).unwrap();
    }

    fn open(&mut self) -> Window {
        let q = self.queue.handle();
        // Keep a fresh event slot even when Wayland recycles an object ID.
        let index = self.app.windows.len();
        self.app.windows.push(WindowEvents::default());
        let surface = self.app.compositor.as_ref().unwrap().create_surface(&q, ());
        let role = self
            .app
            .shell
            .as_ref()
            .unwrap()
            .get_xdg_surface(&surface, &q, index);
        let toplevel = role.get_toplevel(&q, index);
        surface.commit();
        self.exchange();
        let (serial, size) = self.app.windows[index].acked.take().unwrap();
        assert_eq!(size, (2, 2));
        assert!(self.host.ack.is_none());
        self.exchange();
        let (target, ack) = self.host.ack.take().unwrap();
        assert_eq!(ack, serial);
        // Compare the two ends of a live object on this one connection.
        assert_eq!(target.id().protocol_id(), surface.id().protocol_id());
        assert!(!self.app.windows[index].closed);
        Window {
            index,
            initial_serial: serial,
            surface,
            role,
            toplevel,
            target,
        }
    }

    fn map(&mut self, window: &Window) -> wl_buffer::WlBuffer {
        self.map_size(window, (2, 2))
    }

    fn map_size(&mut self, window: &Window, size: (i32, i32)) -> wl_buffer::WlBuffer {
        self.map_pixels(
            window,
            size,
            [0xff112233, 0xff445566, 0xff778899, 0xffaabbcc],
        )
    }

    fn map_pixels(
        &mut self,
        window: &Window,
        (width, height): (i32, i32),
        pixels: [u32; 4],
    ) -> wl_buffer::WlBuffer {
        let q = self.queue.handle();
        let surface = &window.surface;
        let mut file = tempfile::tempfile().unwrap();
        for pixel in pixels.into_iter().cycle().take((width * height) as usize) {
            file.write_all(&pixel.to_ne_bytes()).unwrap();
        }
        let pool =
            self.app
                .shm
                .as_ref()
                .unwrap()
                .create_pool(file.as_fd(), width * height * 4, &q, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            width * 4,
            wl_shm::Format::Argb8888,
            &q,
            window.index,
        );
        pool.destroy();
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, width, height);
        surface.commit();
        self.exchange();
        buffer
    }

    fn key(&mut self, key: u32, state: KeyState, serial: u32) {
        // Smithay takes XKB codes and sends evdev codes over wl_keyboard.
        self.keyboard.input(
            &mut self.host,
            Keycode::new(key + 8),
            state,
            serial.into(),
            serial,
            |_, _, _| FilterResult::<()>::Forward,
        );
    }

    fn set_keyboard_focus(&mut self, window: Option<&Window>, serial: u32) {
        self.keyboard.set_focus(
            &mut self.host,
            window.map(|w| w.target.clone()),
            serial.into(),
        );
        // Smithay 0.7 skips SeatHandler::focus_changed on the last leave.
        // Reset the recipient so refocusing the same client sends a new offer.
        if !self.keyboard.is_focused() {
            set_data_device_focus(&self.host.display, &self.seat, None);
        }
    }

    fn focus(&mut self, window: Option<&Window>, serial: u32) {
        self.set_keyboard_focus(window, serial);
        let location = if window.is_some() {
            (0.5, 0.5)
        } else {
            (3., 3.)
        };
        self.pointer.motion(
            &mut self.host,
            window.map(|w| (w.target.clone(), (0., 0.).into())),
            &MotionEvent {
                location: location.into(),
                serial: (serial + 1).into(),
                time: serial + 1,
            },
        );
        self.pointer.frame(&mut self.host);
        self.exchange();
        self.assert_focus(window);
    }

    fn assert_focus(&self, window: Option<&Window>) {
        let surface = window.map(|w| &w.surface);
        assert_eq!(self.app.keyboard_focus.as_ref(), surface);
        assert_eq!(self.app.pointer_focus.as_ref(), surface);
    }

    fn close_and_detach(&mut self, window: &Window) {
        assert!(self.app.windows[window.index].releases.is_empty());
        assert!(!self.app.windows[window.index].closed);
        self.host.window(&window.target).send_close();
        self.exchange();
        assert!(self.app.windows[window.index].closed);
        window.surface.attach(None, 0, 0);
        window.surface.commit();
        self.exchange();
        assert_eq!(self.app.windows[window.index].releases.len(), 1);
    }

    fn destroy(&mut self, window: Window, buffer: wl_buffer::WlBuffer) {
        let index = window.index;
        window.toplevel.destroy();
        window.role.destroy();
        window.surface.destroy();
        self.exchange();
        assert_eq!(self.host.destroyed.take(), Some(window.target));
        // Keep the client buffer alive until release, including direct destruction
        // without a NULL attachment. A prior detach must not release it twice.
        assert_eq!(self.app.windows[index].releases, [buffer.id()]);
        buffer.destroy();
        self.exchange();
    }

    fn publish_output(&mut self, name: &str, factor: i32) -> (Output, ObjectId) {
        let output = Output::new(
            name.into(),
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
        output.create_global::<Host>(&self.display.handle());
        self.exchange(); // Discover the global and queue the v2 bind.
        (output, self.expect_scale(factor))
    }

    fn expect_scale(&mut self, expected: i32) -> ObjectId {
        self.exchange();
        let events = std::mem::take(&mut self.app.output_events);
        match events.as_slice() {
            [(id, wl_output::Event::Scale { factor }), (done_id, wl_output::Event::Done)] => {
                assert_eq!(*factor, expected);
                assert_eq!(id, done_id);
                id.clone()
            }
            _ => panic!("expected scale {expected} followed by done, got {events:?}"),
        }
    }
}

#[test]
fn output_reports_initial_and_changed_scale_before_done() {
    let mut session = connect();
    let (output, id) = session.publish_output("synthetic-1", 1);
    for factor in [2, 1] {
        output.change_current_state(None, None, Some(Scale::Integer(factor)), None);
        assert_eq!(session.expect_scale(factor), id);
    }
}

#[test]
fn output_scale_changes_are_scoped_to_the_updated_output() {
    let mut session = connect();
    let (first, first_id) = session.publish_output("synthetic-1", 1);
    let (second, second_id) = session.publish_output("synthetic-2", 2);
    assert_ne!(first_id, second_id);

    // Check the entire event batch so a broadcast to both outputs also fails.
    first.change_current_state(None, None, Some(Scale::Integer(2)), None);
    assert_eq!(session.expect_scale(2), first_id);
    second.change_current_state(None, None, Some(Scale::Integer(1)), None);
    assert_eq!(session.expect_scale(1), second_id);
}

#[test]
fn host_window_lifecycle() {
    let mut session = connect();
    let window = session.open();
    let target = &window.target;
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(target, owner.clone(), 2, 2).unwrap();
    let (tx, rx) = mpsc::channel();
    let hook = register_wl_surface_commit_hook::<Host, _>(target, owner, move |result| {
        tx.send(result).unwrap()
    })
    .unwrap();
    let buffer = session.map(&window);
    assert_eq!(
        rx.try_recv().unwrap().unwrap(),
        SurfaceCommitOutcome::Imported
    );
    {
        let slot = slot.lock().unwrap();
        let frame = slot.front_buffer().unwrap();
        assert_eq!((frame.width, frame.height, frame.frame_id), (2, 2, 1));
        assert_eq!(
            &*frame.pixels,
            &[
                0x11, 0x22, 0x33, 255, 0x44, 0x55, 0x66, 255, 0x77, 0x88, 0x99, 255, 0xaa, 0xbb,
                0xcc, 255
            ]
        );
    }
    session.set_keyboard_focus(Some(&window), 1);
    session.key(30, KeyState::Pressed, 2);
    session.key(30, KeyState::Released, 3);
    for (serial, x) in [(4u32, 0.5), (5, 1.5)] {
        session.pointer.motion(
            &mut session.host,
            Some((target.clone(), (0., 0.).into())),
            &MotionEvent {
                location: (x, 0.5).into(),
                serial: serial.into(),
                time: serial,
            },
        );
        session.pointer.frame(&mut session.host);
    }
    session.exchange();
    session.assert_focus(Some(&window));
    assert_eq!(
        session.app.keyboard_events,
        [
            KeyboardEvent::Enter(1, window.surface.clone(), vec![]),
            KeyboardEvent::Key(2, 30, wl_keyboard::KeyState::Pressed),
            KeyboardEvent::Key(3, 30, wl_keyboard::KeyState::Released)
        ]
    );
    assert_eq!(session.app.motion, Some((1.5, 0.5)));
    session.focus(None, 6);
    session.close_and_detach(&window);
    assert_eq!(
        rx.try_recv().unwrap().unwrap(),
        SurfaceCommitOutcome::Detached
    );
    assert!(slot.lock().unwrap().front_buffer().is_none());
    remove_post_commit_hook(target, hook);
    slot.lock().unwrap().revoke().unwrap();
    session.destroy(window, buffer);
    assert!(session.host.shell.toplevel_surfaces().is_empty());
}

#[test]
fn one_import_per_commit_until_the_hook_is_removed() {
    let mut session = connect();
    let window = session.open();
    let target = &window.target;
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(target, owner.clone(), 2, 2).unwrap();
    let register = || register_wl_surface_commit_hook::<Host, _>(target, owner.clone(), |_| {});
    let hook = register().unwrap();
    let first = session.map(&window);
    let original = slot.lock().unwrap().front_buffer().unwrap().clone();
    assert_eq!(original.frame_id, 1);

    let duplicate = register();
    let second = session.map_pixels(&window, (2, 2), [0xff123456; 4]);
    {
        let slot = slot.lock().unwrap();
        let frame = slot.front_buffer().unwrap();
        assert_eq!(frame.frame_id, 2);
        assert_eq!(&*frame.pixels, &[0x12, 0x34, 0x56, 255].repeat(4));
        assert_eq!(slot.back_buffer(), Some(&original));
    }
    assert!(matches!(
        duplicate,
        Err(SurfaceBufferError::CommitHookAlreadyRegistered)
    ));
    assert_eq!(
        std::mem::take(&mut session.app.windows[window.index].releases),
        [first.id()]
    );
    first.destroy();
    remove_post_commit_hook(target, hook);

    let replacement = register().unwrap();
    session.close_and_detach(&window);
    assert!(slot.lock().unwrap().front_buffer().is_none());
    remove_post_commit_hook(target, replacement);
    session.destroy(window, second);
}

#[test]
fn mapped_window_acknowledges_resize_before_committing_the_new_size() {
    let mut session = connect();
    let window = session.open();
    let mut buffer = session.map(&window);
    let mut previous = (2, 2);
    let mut last_serial = window.initial_serial;
    for size in [(3, 2), (2, 2)] {
        let toplevel = session.host.window(&window.target).clone();
        assert_eq!(toplevel.current_state().size, Some(previous.into()));
        toplevel.with_pending_state(|state| state.size = Some(size.into()));
        let serial = toplevel.send_configure();
        assert_ne!(serial, last_serial);
        session.exchange();
        let events = &mut session.app.windows[window.index];
        assert_eq!(events.acked.take(), Some((serial, size)));
        assert!(events.releases.is_empty());
        assert!(session.host.ack.is_none());
        session.exchange();
        assert_eq!(
            session.host.ack.take(),
            Some((window.target.clone(), serial))
        );
        assert_eq!(toplevel.current_state().size, Some(previous.into()));

        let next = session.map_size(&window, size);
        assert_eq!(toplevel.current_state().size, Some(size.into()));
        // Consume this release before checking the next replacement or detach.
        assert_eq!(
            std::mem::take(&mut session.app.windows[window.index].releases),
            [buffer.id()]
        );
        buffer.destroy();
        buffer = next;
        previous = size;
        last_serial = serial;
    }
    session.close_and_detach(&window);
    session.destroy(window, buffer);
}

#[test]
fn two_windows_switch_focus_and_close_independently() {
    let mut session = connect();
    let first = session.open();
    let first_buffer = session.map(&first);
    let second = session.open();
    let second_buffer = session.map(&second);
    assert_eq!(session.host.shell.toplevel_surfaces().len(), 2);

    session.focus(Some(&first), 1);
    session.focus(Some(&second), 3);
    session.close_and_detach(&first);
    session.destroy(first, first_buffer);
    assert_eq!(session.host.shell.toplevel_surfaces().len(), 1);
    assert!(!session.app.windows[second.index].closed);
    assert!(session.app.windows[second.index].releases.is_empty());
    session.assert_focus(Some(&second));

    session.focus(None, 5);
    session.close_and_detach(&second);
    session.destroy(second, second_buffer);
    assert!(session.host.shell.toplevel_surfaces().is_empty());
}

#[test]
fn keyboard_focus_moves_without_moving_the_pointer() {
    use KeyboardEvent::{Enter, Leave};

    let mut session = connect();
    let first = session.open();
    let a = session.map(&first);
    let second = session.open();
    let b = session.map(&second);
    session.focus(Some(&first), 1);

    // A repeated focus request must not send another leave/enter pair.
    for (serial, next) in [
        (3u32, Some(&second)),
        (4, Some(&second)),
        (5, Some(&first)),
        (6, None),
    ] {
        session.set_keyboard_focus(next, serial);
        session.exchange();
        assert_eq!(
            session.app.keyboard_focus.as_ref(),
            next.map(|w| &w.surface)
        );
        assert_eq!(session.app.pointer_focus.as_ref(), Some(&first.surface));
    }
    assert_eq!(
        session.app.keyboard_events,
        [
            Enter(1, first.surface.clone(), vec![]),
            Leave(3, first.surface.clone()),
            Enter(3, second.surface.clone(), vec![]),
            Leave(5, second.surface.clone()),
            Enter(5, first.surface.clone(), vec![]),
            Leave(6, first.surface.clone()),
        ]
    );
    session.focus(None, 7);
    session.close_and_detach(&first);
    session.destroy(first, a);
    session.close_and_detach(&second);
    session.destroy(second, b);
}

#[test]
fn keyboard_focus_transfers_held_keys_on_enter_without_replaying_the_press() {
    use KeyboardEvent::{Enter, Key, Leave};

    let mut session = connect();
    let first = session.open();
    let a = session.map(&first);
    let second = session.open();
    let b = session.map(&second);

    session.focus(Some(&first), 1);
    session.key(30, KeyState::Pressed, 3);
    session.focus(Some(&second), 4);
    session.key(30, KeyState::Released, 6);
    session.focus(Some(&first), 7);
    session.focus(None, 9);
    // No surface should receive keys after the last leave.
    session.key(30, KeyState::Pressed, 11);
    session.key(30, KeyState::Released, 12);
    session.exchange();

    // Key events have no surface argument. Their position relative to
    // leave/enter determines which surface receives each transition.
    assert_eq!(
        session.app.keyboard_events,
        [
            Enter(1, first.surface.clone(), vec![]),
            Key(3, 30, wl_keyboard::KeyState::Pressed),
            Leave(4, first.surface.clone()),
            Enter(4, second.surface.clone(), 30u32.to_ne_bytes().to_vec()),
            Key(6, 30, wl_keyboard::KeyState::Released),
            Leave(7, second.surface.clone()),
            Enter(7, first.surface.clone(), vec![]),
            Leave(9, first.surface.clone()),
        ]
    );
    session.destroy(first, a);
    session.destroy(second, b);
}

#[test]
fn destroying_surface_releases_only_the_current_buffer_after_replacement() {
    let mut session = connect();
    let window = session.open();
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&window.target, owner.clone(), 2, 2).unwrap();
    let hook =
        register_wl_surface_commit_hook::<Host, _>(&window.target, owner.clone(), |result| {
            assert_eq!(result.unwrap(), SurfaceCommitOutcome::Imported);
        })
        .unwrap();

    // Keep both client objects alive so a duplicate release remains observable.
    let old = session.map(&window);
    assert!(session.app.windows[window.index].releases.is_empty());
    let current = session.map_pixels(&window, (2, 2), [0xff123456; 4]);
    assert_eq!(session.app.windows[window.index].releases, [old.id()]);
    let snapshots = {
        let slot = slot.lock().unwrap();
        [
            Arc::downgrade(&slot.front_buffer().unwrap().pixels),
            Arc::downgrade(&slot.back_buffer().unwrap().pixels),
        ]
    };

    // Neither revocation nor retiring the xdg role destroys the wl_surface.
    remove_post_commit_hook(&window.target, hook);
    slot.lock().unwrap().revoke().unwrap();
    window.toplevel.destroy();
    window.role.destroy();
    session.exchange();
    assert_eq!(session.host.destroyed.take().as_ref(), Some(&window.target));
    assert!(window.target.is_alive());
    assert_eq!(session.app.windows[window.index].releases, [old.id()]);

    window.surface.destroy(); // No NULL attach or intervening commit.
    session.exchange();
    assert!(!window.target.is_alive());
    assert_eq!(
        session.app.windows[window.index].releases,
        [old.id(), current.id()]
    );

    // The copied frames have a separate lifetime from the Wayland buffers.
    assert!(snapshots.iter().all(|pixels| pixels.upgrade().is_some()));
    slot.lock().unwrap().confirm_exact_reap(&owner).unwrap();
    assert!(snapshots.iter().all(|pixels| pixels.upgrade().is_none()));
    old.destroy();
    current.destroy();
    session.exchange();
}

#[test]
fn same_client_reopens_after_destroying_its_last_window() {
    let mut session = connect();
    for (serial, detach) in [(1, true), (5, true), (9, false)] {
        let window = session.open();
        let buffer = session.map(&window);
        assert_eq!(session.host.shell.toplevel_surfaces().len(), 1);
        session.assert_focus(None);
        session.focus(Some(&window), serial);
        session.focus(None, serial + 2);
        if detach {
            session.close_and_detach(&window);
        } else {
            assert!(session.app.windows[window.index].releases.is_empty());
        }
        session.destroy(window, buffer);
        assert!(session.host.shell.toplevel_surfaces().is_empty());
        session.assert_focus(None);
    }
}
