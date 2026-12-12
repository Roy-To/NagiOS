//! A single synthetic client, with no display socket or physical devices.
use smithay::{
    backend::input::KeyState,
    backend::renderer::utils::on_commit_buffer_handler,
    delegate_compositor, delegate_seat, delegate_xdg_shell,
    input::{
        keyboard::{FilterResult, Keycode, XkbConfig},
        pointer::MotionEvent,
        SeatHandler, SeatState,
    },
    reexports::wayland_server::{
        backend::ClientData,
        protocol::{wl_seat, wl_surface::WlSurface},
        Client, Display,
    },
    utils::Serial,
    wayland::{
        buffer::BufferHandler,
        compositor::{CompositorClientState, CompositorHandler, CompositorState},
        shell::xdg::{
            Configure, PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler,
            XdgShellState,
        },
    },
};
use std::{os::unix::net::UnixStream, sync::Arc};
use wayland_client::{
    delegate_noop,
    protocol::{
        wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat as client_seat, wl_surface,
    },
    Connection, Dispatch, QueueHandle,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

#[derive(Default)]
struct Peer(CompositorClientState);
impl ClientData for Peer {}

struct Host {
    seats: SeatState<Self>,
    compositor: CompositorState,
    shell: XdgShellState,
    window: Option<ToplevelSurface>,
    configured: bool,
}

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
        let window = self.window.as_ref().unwrap();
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
    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        assert!(self.window.replace(surface).is_none());
    }
    fn ack_configure(&mut self, surface: WlSurface, config: Configure) {
        assert_eq!(self.window.as_ref().unwrap().wl_surface(), &surface);
        assert!(matches!(config, Configure::Toplevel(_)));
        self.configured = true;
    }
    fn toplevel_destroyed(&mut self, window: ToplevelSurface) {
        assert_eq!(
            self.window.take().unwrap().wl_surface(),
            window.wl_surface()
        );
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
}
delegate_seat!(Host);
delegate_compositor!(Host);
delegate_xdg_shell!(Host);
#[derive(Default)]
struct App {
    compositor: Option<wl_compositor::WlCompositor>,
    shell: Option<xdg_wm_base::XdgWmBase>,
    size: Option<(i32, i32)>,
    acked: bool,
    closed: bool,
    keyboard_focus: Option<wl_surface::WlSurface>,
    pointer_focus: Option<wl_surface::WlSurface>,
    keys: Vec<(u32, wl_keyboard::KeyState)>,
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
            name, interface, ..
        } = event
        {
            match interface.as_str() {
                "wl_seat" => {
                    let _: client_seat::WlSeat = registry.bind(name, 5, q, ());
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
impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        app: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            assert_eq!(app.size, Some((2, 2)));
            surface.ack_configure(serial);
            app.acked = true;
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        app: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                app.size = Some((width, height))
            }
            xdg_toplevel::Event::Close => app.closed = true,
            _ => {}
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
            wl_keyboard::Event::Enter { surface, .. } => app.keyboard_focus = Some(surface),
            wl_keyboard::Event::Leave { .. } => app.keyboard_focus = None,
            wl_keyboard::Event::Key { key, state, .. } => {
                assert!(app.keyboard_focus.is_some());
                app.keys.push((key, state.into_result().unwrap()));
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
            wl_pointer::Event::Enter { surface, .. } => app.pointer_focus = Some(surface),
            wl_pointer::Event::Leave { .. } => app.pointer_focus = None,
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

#[test]
fn host_window_lifecycle() {
    let (server, client) = UnixStream::pair().unwrap();
    let mut display = Display::<Host>::new().unwrap();
    let mut dh = display.handle();
    let mut host = Host {
        seats: SeatState::new(),
        compositor: CompositorState::new::<Host>(&dh),
        shell: XdgShellState::new::<Host>(&dh),
        window: None,
        configured: false,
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
    let mut queue = connection.new_event_queue::<App>();
    let q = queue.handle();
    let mut app = App::default();
    let mut exchange = |host: &mut Host, app: &mut App| {
        connection.flush().unwrap();
        display.dispatch_clients(host).unwrap();
        display.flush_clients().unwrap();
        if let Some(read) = queue.prepare_read() {
            match read.read() {
                Err(wayland_client::backend::WaylandError::Io(e))
                    if e.kind() == std::io::ErrorKind::WouldBlock => {}
                result => {
                    result.unwrap();
                }
            }
        }
        queue.dispatch_pending(app).unwrap();
    };
    let _registry = connection.display().get_registry(&q, ());
    exchange(&mut host, &mut app);
    let surface = app.compositor.as_ref().unwrap().create_surface(&q, ());
    let role = app
        .shell
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &q, ());
    let window = role.get_toplevel(&q, ());
    surface.commit();
    exchange(&mut host, &mut app);
    assert!(app.acked && !host.configured);
    exchange(&mut host, &mut app);
    assert!(host.configured && !app.closed);
    let target = host.window.as_ref().unwrap().wl_surface().clone();
    keyboard.set_focus(&mut host, Some(target.clone()), 1.into());
    // Smithay takes XKB codes and sends evdev codes over wl_keyboard.
    for (serial, state) in [(2u32, KeyState::Pressed), (3, KeyState::Released)] {
        keyboard.input(
            &mut host,
            Keycode::new(30 + 8),
            state,
            serial.into(),
            serial,
            |_, _, _| FilterResult::<()>::Forward,
        );
    }
    for (serial, x) in [(4u32, 0.5), (5, 1.5)] {
        pointer.motion(
            &mut host,
            Some((target.clone(), (0., 0.).into())),
            &MotionEvent {
                location: (x, 0.5).into(),
                serial: serial.into(),
                time: serial,
            },
        );
        pointer.frame(&mut host);
    }
    exchange(&mut host, &mut app);
    assert_eq!(app.keyboard_focus.as_ref(), Some(&surface));
    assert_eq!(
        app.keys,
        [
            (30, wl_keyboard::KeyState::Pressed),
            (30, wl_keyboard::KeyState::Released)
        ]
    );
    assert_eq!(app.pointer_focus.as_ref(), Some(&surface));
    assert_eq!(app.motion, Some((1.5, 0.5)));
    keyboard.set_focus(&mut host, None, 6.into());
    pointer.motion(
        &mut host,
        None,
        &MotionEvent {
            location: (3., 3.).into(),
            serial: 7.into(),
            time: 7,
        },
    );
    pointer.frame(&mut host);
    exchange(&mut host, &mut app);
    assert!(app.keyboard_focus.is_none() && app.pointer_focus.is_none());
    host.window.as_ref().unwrap().send_close();
    exchange(&mut host, &mut app);
    assert!(app.closed);
    window.destroy();
    role.destroy();
    surface.destroy();
    exchange(&mut host, &mut app);
    assert!(host.window.is_none());
}
