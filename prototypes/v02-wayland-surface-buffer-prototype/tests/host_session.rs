//! A single synthetic client, with no display socket or physical devices.
#[path = "host_session/captured_keys.rs"]
mod captured_keys;
#[path = "host_session/clipboard.rs"]
mod clipboard;
#[path = "host_session/shm.rs"]
mod shm;

#[path = "host_session/frame.rs"]
mod frame;

use nagi_desktop_surface_contract::SurfaceOwnerBinding;
use nagi_v02_wayland_surface_buffer_prototype::{
    attach_to_wl_surface, register_wl_surface_commit_hook, SurfaceBufferError, SurfaceCommitOutcome,
};
use smithay::input::pointer::CursorImageStatus;
use smithay::{
    backend::input::{ButtonState, KeyState},
    backend::renderer::utils::on_commit_buffer_handler,
    delegate_compositor, delegate_output, delegate_seat, delegate_shm, delegate_xdg_shell,
    input::{
        keyboard::{FilterResult, KeyboardHandle, Keycode, SerializedMods, XkbConfig},
        pointer::{ButtonEvent, MotionEvent, PointerHandle},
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
            Configure, PopupSurface, PositionerState, ShellClient, ToplevelSurface,
            XdgShellHandler, XdgShellState,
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
#[path = "host_session/resize_in_flight.rs"]
mod resize_in_flight;

#[path = "host_session/pending.rs"]
mod pending;

#[derive(Default)]
struct Peer(CompositorClientState);
impl ClientData for Peer {}
#[path = "host_session/keyboard_resync.rs"]
mod keyboard_resync;

#[path = "host_session/window_geometry.rs"]
mod window_geometry;

struct Host {
    display: DisplayHandle,
    data_device: DataDeviceState,
    abandoned_selection_writes: usize,
    cursor: Option<CursorImageStatus>,
    shm: ShmState,
    seats: SeatState<Self>,
    compositor: CompositorState,
    shell: XdgShellState,
    // The common single-window exchange only needs the last ACK. Keep
    // preceding ACKs from the same dispatch when other windows respond too.
    earlier_acks: Vec<(WlSurface, Serial)>,
    ack: Option<(WlSurface, Serial)>,
    pong: Option<ShellClient>,
    destroyed: Option<WlSurface>,
    earlier_destroyed: Vec<WlSurface>,
}

#[path = "host_session/rotated_damage.rs"]
mod rotated_damage;

impl Host {
    fn take_acks(&mut self) -> Vec<(WlSurface, Serial)> {
        let mut acks = std::mem::take(&mut self.earlier_acks);
        acks.extend(self.ack.take());
        acks
    }

    fn window(&self, surface: &WlSurface) -> &ToplevelSurface {
        self.find_window(surface).expect("expected a toplevel")
    }

    fn find_window(&self, surface: &WlSurface) -> Option<&ToplevelSurface> {
        self.shell
            .toplevel_surfaces()
            .iter()
            .find(|window| window.wl_surface() == surface)
    }

    fn take_destroyed(&mut self) -> Vec<WlSurface> {
        let mut retired = std::mem::take(&mut self.earlier_destroyed);
        retired.extend(self.destroyed.take());
        retired
    }
}

#[path = "host_session/pool_growth.rs"]
mod pool_growth;

impl ShmHandler for Host {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}
delegate_shm!(Host);

#[path = "host_session/early_buffer_destroy.rs"]
mod early_buffer_destroy;

impl BufferHandler for Host {
    fn buffer_destroyed(
        &mut self,
        _: &smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
    ) {
    }
}

#[path = "host_session/remap.rs"]
mod remap;

impl CompositorHandler for Host {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<Peer>().unwrap().0
    }
    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        // All surfaces need buffer handling, but only toplevels receive
        // the initial window configure.
        let Some(window) = self.find_window(surface) else {
            return;
        };
        if !window.is_initial_configure_sent() {
            window.with_pending_state(|state| state.size = Some((2, 2).into()));
            window.send_configure();
        }
    }
}

#[path = "host_session/cursor.rs"]
mod cursor;

impl XdgShellHandler for Host {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.shell
    }
    fn client_pong(&mut self, client: ShellClient) {
        assert!(self.pong.replace(client).is_none());
    }
    fn new_toplevel(&mut self, _: ToplevelSurface) {}
    fn ack_configure(&mut self, surface: WlSurface, config: Configure) {
        let Configure::Toplevel(config) = config else {
            panic!("expected a toplevel configure")
        };
        assert!(
            self.earlier_acks
                .iter()
                .chain(&self.ack)
                .all(|(target, _)| target != &surface),
            "duplicate ACK for one surface in the same dispatch"
        );
        if let Some(previous) = self.ack.replace((surface, config.serial)) {
            self.earlier_acks.push(previous);
        }
    }
    fn toplevel_destroyed(&mut self, window: ToplevelSurface) {
        // Both explicit requests and a disconnect may retire multiple windows
        // in one dispatch. The usual single destroy needs no allocation.
        if let Some(previous) = self.destroyed.replace(window.wl_surface().clone()) {
            self.earlier_destroyed.push(previous);
        }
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

#[test]
fn two_windows_acknowledge_resizes_together_and_commit_independently() {
    let mut session = connect();
    let first = session.open();
    let a = session.map(&first);
    let second = session.open();
    let b = session.map(&second);
    let left = session.host.window(&first.target).clone();
    let right = session.host.window(&second.target).clone();
    let left_size = (3, 2);
    let right_size = (2, 4);
    left.with_pending_state(|state| state.size = Some(left_size.into()));
    let left_serial = left.send_configure();
    right.with_pending_state(|state| state.size = Some(right_size.into()));
    let right_serial = right.send_configure();
    session.exchange();
    assert!(session.host.ack.is_none());
    assert_eq!(
        session.app.windows[first.index].acked.take(),
        Some((left_serial, left_size))
    );
    assert_eq!(
        session.app.windows[second.index].acked.take(),
        Some((right_serial, right_size))
    );

    session.exchange();
    // Different windows may return their ACKs in either order.
    let acks = session.host.take_acks();
    assert_eq!(acks.len(), 2);
    assert!(acks.contains(&(first.target.clone(), left_serial)));
    assert!(acks.contains(&(second.target.clone(), right_serial)));
    assert_eq!(left.current_state().size, Some((2, 2).into()));
    assert_eq!(right.current_state().size, Some((2, 2).into()));
    assert!(session.app.windows[first.index].releases.is_empty());
    assert!(session.app.windows[second.index].releases.is_empty());

    // Commit the second resize first. The first window must keep its old size and buffer.
    let next_b = session.map_size(&second, right_size);
    assert_eq!(session.app.windows[second.index].releases, [b.id()]);
    assert_eq!(right.current_state().size, Some(right_size.into()));
    assert_eq!(left.current_state().size, Some((2, 2).into()));
    assert!(session.app.windows[first.index].releases.is_empty());
    let next_a = session.map_size(&first, left_size);
    assert_eq!(left.current_state().size, Some(left_size.into()));
    assert_eq!(right.current_state().size, Some(right_size.into()));
    for (window, old) in [(&first, a), (&second, b)] {
        assert_eq!(
            std::mem::take(&mut session.app.windows[window.index].releases),
            [old.id()]
        );
        old.destroy();
    }
    session.destroy(first, next_a);
    session.destroy(second, next_b);
}

impl SeatHandler for Host {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;
    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seats
    }

    fn cursor_image(&mut self, _: &Seat<Self>, image: CursorImageStatus) {
        self.cursor = Some(image);
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        set_data_device_focus(&self.display, seat, focused.and_then(Resource::client));
    }
}

#[test]
fn one_dispatch_can_destroy_two_windows_and_keep_the_third_usable() {
    let mut session = connect();
    let first = session.open();
    let a = session.map(&first);
    let second = session.open();
    let b = session.map(&second);
    let survivor = session.open();
    let c = session.map(&survivor);
    session.focus(Some(&survivor), 1);

    // Queue both teardowns before the server processes either request.
    for window in [&second, &first] {
        window.toplevel.destroy();
        window.role.destroy();
        window.surface.destroy();
    }
    session.exchange();
    assert_eq!(
        session.host.take_destroyed(),
        [second.target.clone(), first.target.clone()]
    );
    assert_eq!(session.host.shell.toplevel_surfaces().len(), 1);
    assert!(!first.target.is_alive() && !second.target.is_alive());
    assert!(session.app.windows[survivor.index].releases.is_empty());
    session.assert_focus(Some(&survivor));

    session.focus(None, 3);
    session.destroy(survivor, c);
    assert_eq!(session.app.windows[first.index].releases, [a.id()]);
    assert_eq!(session.app.windows[second.index].releases, [b.id()]);
    a.destroy();
    b.destroy();
    session.exchange();
    assert!(session.host.shell.toplevel_surfaces().is_empty());
}

#[test]
fn disconnect_destroys_all_mapped_toplevels_without_client_requests() {
    use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;

    let mut session = connect();
    let first = session.open();
    let a = session.map(&first);
    let second = session.open();
    let b = session.map(&second);
    let client = first.target.client().unwrap();
    let buffers = [a, b].map(|buffer| {
        client
            .object_from_protocol_id::<WlBuffer>(&session.host.display, buffer.id().protocol_id())
            .unwrap()
    });
    assert!(buffers.iter().all(Resource::is_alive));
    assert_eq!(session.host.shell.toplevel_surfaces().len(), 2);
    assert!(first.target.is_alive() && second.target.is_alive());

    // Close the private client socket without sending any destroy requests.
    // Only dispatch the server now, as no client remains to read events.
    drop((session.connection, session.queue, session.app));
    session.display.dispatch_clients(&mut session.host).unwrap();
    assert!(session.host.shell.toplevel_surfaces().is_empty());
    assert!(!first.target.is_alive() && !second.target.is_alive());
    assert!(buffers.iter().all(|buffer| !buffer.is_alive()));
    let retired = session.host.take_destroyed();
    assert_eq!(retired.len(), 2);
    assert!(retired.contains(&first.target));
    assert!(retired.contains(&second.target));
    session.display.dispatch_clients(&mut session.host).unwrap();
    assert!(session.host.take_destroyed().is_empty());
}

impl OutputHandler for Host {}
delegate_output!(Host);
delegate_seat!(Host);
delegate_compositor!(Host);
delegate_xdg_shell!(Host);
#[path = "host_session/deferred_close.rs"]
mod deferred_close;

#[derive(Debug, PartialEq)]
enum PointerEvent {
    Enter(u32, wl_surface::WlSurface, f64, f64),
    Leave(u32, wl_surface::WlSurface),
    Motion(f64, f64),
    Button(u32, u32, wl_pointer::ButtonState),
    Frame,
}

#[derive(Default)]
struct WindowEvents {
    pending_size: Option<(i32, i32)>,
    acked: Option<(Serial, (i32, i32))>,
    // Received xdg_toplevel.close events. The surface may still be mapped.
    close_requests: usize,
    releases: Vec<ObjectId>,
}

#[path = "host_session/opaque_region.rs"]
mod opaque_region;

#[derive(Debug, PartialEq)]
enum KeyboardEvent {
    Enter(u32, wl_surface::WlSurface, Vec<u8>),
    Leave(u32, wl_surface::WlSurface),
    Key(u32, u32, wl_keyboard::KeyState),
}

struct PendingConfigure {
    surface: xdg_surface::XdgSurface,
    serial: u32,
    size: (i32, i32),
}

#[derive(Default)]
struct App {
    pointer_events: Vec<PointerEvent>,
    clipboard: clipboard::Clipboard,
    keyboard_events: Vec<KeyboardEvent>,
    shm: Option<wl_shm::WlShm>,
    pending_configures: std::collections::HashMap<usize, PendingConfigure>,
    compositor: Option<wl_compositor::WlCompositor>,
    shell: Option<xdg_wm_base::XdgWmBase>,
    keyboard_device: Option<wl_keyboard::WlKeyboard>,
    pointer_device: Option<wl_pointer::WlPointer>,
    windows: Vec<WindowEvents>,
    output_events: Vec<(ObjectId, wl_output::Event)>,
    keyboard_focus: Option<wl_surface::WlSurface>,
    modifiers: Vec<(u32, wl_surface::WlSurface, SerializedMods)>,
    pointer_focus: Option<wl_surface::WlSurface>,
    pointer_focus_changes: usize,
    pointer_buttons: Vec<(u32, u32, wl_pointer::ButtonState)>,
    motion: Option<(f64, f64)>,
    outputs: Vec<wl_output::WlOutput>,
    surface_outputs: Vec<SurfaceOutput>,
}

#[path = "host_session/focus_teardown.rs"]
mod focus_teardown;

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
                    app.outputs.push(registry.bind(name, 2, q, ()));
                }
                "wl_shm" => app.shm = Some(registry.bind(name, 1, q, ())),
                "wl_seat" => {
                    app.clipboard.seat = Some(registry.bind(name, 5, q, ()));
                }
                "wl_data_device_manager" if version >= 2 => {
                    app.clipboard.manager = Some(registry.bind(name, 2, q, ()));
                }
                "wl_compositor" => {
                    app.compositor = Some(registry.bind(name, version.min(3), q, ()))
                }
                "xdg_wm_base" => app.shell = Some(registry.bind(name, 1, q, ())),
                _ => {}
            }
        }
    }
}

#[path = "host_session/pointer_scroll.rs"]
mod pointer_scroll;

delegate_noop!(App: ignore wl_compositor::WlCompositor);

#[derive(Debug, PartialEq)]
enum SurfaceOutput {
    Enter(wl_surface::WlSurface, wl_output::WlOutput),
    Leave(wl_surface::WlSurface, wl_output::WlOutput),
}

impl Dispatch<wl_surface::WlSurface, ()> for App {
    fn event(
        app: &mut Self,
        surface: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        app.surface_outputs.push(match event {
            wl_surface::Event::Enter { output } => SurfaceOutput::Enter(surface.clone(), output),
            wl_surface::Event::Leave { output } => SurfaceOutput::Leave(surface.clone(), output),
            _ => return,
        });
    }
}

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

#[test]
fn xdg_ping_requires_the_matching_pong_before_another_ping() {
    use smithay::wayland::shell::PingError;

    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let client = session.host.window(&window.target).client();

    let mut previous = None;
    for serial in [41_u32, 42] {
        client.send_ping(serial.into()).unwrap();
        if let Some(stale) = previous {
            // Replay the first reply before the client sees the second ping.
            session.app.shell.as_ref().unwrap().pong(stale);
        }
        session.exchange();
        // Dispatch queued the real pong on the client, but it has not been
        // flushed to the server yet. A stale reply must not clear the ping.
        assert!(session.host.pong.is_none());
        assert!(matches!(
            client.send_ping(43.into()),
            Err(PingError::PingAlreadyPending(pending)) if pending == serial.into()
        ));

        session.exchange();
        assert_eq!(session.host.pong.take().as_ref(), Some(&client));
        previous = Some(serial);
    }
    session.destroy(window, buffer);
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
            // A later configure for this window supersedes the earlier one
            // in the same dispatch. Keep its serial and size together.
            app.pending_configures.insert(
                index,
                PendingConfigure {
                    surface: surface.clone(),
                    serial,
                    size,
                },
            );
        }
    }
}

#[test]
fn resize_burst_acknowledges_only_the_last_configure_before_commit() {
    use smithay::wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData};

    let mut session = connect();
    let window = session.open();
    let first = session.map(&window);
    let toplevel = session.host.window(&window.target).clone();
    let pending = || {
        with_states(&window.target, |states| {
            let data = states.data_map.get::<XdgToplevelSurfaceData>().unwrap();
            data.lock()
                .unwrap()
                .pending_configures()
                .iter()
                .map(|config| config.serial)
                .collect::<Vec<_>>()
        })
    };

    // Queue two different sizes before the client dispatches either event.
    let last_size = (4, 3);
    let serials = [(3, 2), last_size].map(|size| {
        toplevel.with_pending_state(|state| state.size = Some(size.into()));
        toplevel.send_configure()
    });
    session.exchange();
    assert_eq!(pending(), serials);
    assert!(session.host.ack.is_none());
    assert_eq!(
        session.app.windows[window.index].acked.take(),
        Some((serials[1], last_size))
    );

    session.exchange();
    assert_eq!(
        session.host.ack.take(),
        Some((window.target.clone(), serials[1]))
    );
    assert!(pending().is_empty());
    assert_eq!(toplevel.current_state().size, Some((2, 2).into()));
    assert!(session.app.windows[window.index].releases.is_empty());

    let latest = session.map_size(&window, last_size);
    assert_eq!(toplevel.current_state().size, Some(last_size.into()));
    assert_eq!(
        std::mem::take(&mut session.app.windows[window.index].releases),
        [first.id()]
    );
    first.destroy();
    session.destroy(window, latest);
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
                // A second request while the first is pending is harmless.
                app.windows[index].close_requests += 1;
            }
            _ => {}
        }
    }
}

#[test]
fn buffer_scale_changes_preserve_logical_size_and_import_physical_pixels() {
    use smithay::backend::renderer::utils::with_renderer_surface_state;

    let mut session = connect();
    let window = session.open();
    assert!(window.surface.version() >= 3);
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&window.target, owner.clone(), 4, 4).unwrap();
    let hook = register_wl_surface_commit_hook::<Host, _>(&window.target, owner, |result| {
        assert_eq!(result.unwrap(), SurfaceCommitOutcome::Imported);
    })
    .unwrap();

    let geometry = || {
        with_renderer_surface_state(&window.target, |state| {
            (state.buffer_scale(), state.surface_size().unwrap())
        })
        .unwrap()
    };
    let mut buffer = session.map(&window);
    let logical = (2, 2).into();
    let mut previous = 1;
    for (scale, side, frame_id) in [(2, 4, 2), (1, 2, 3)] {
        // The new scale is pending until the new buffer is committed.
        window.surface.set_buffer_scale(scale);
        session.exchange();
        assert_eq!(geometry(), (previous, logical));
        assert!(session.app.windows[window.index].releases.is_empty());

        let next = session.map_size(&window, (side, side));
        assert_eq!(geometry(), (scale, logical));
        {
            let slot = slot.lock().unwrap();
            let frame = slot.front_buffer().unwrap();
            assert_eq!(frame.frame_id, frame_id);
            assert_eq!(
                (i32::from(frame.width), i32::from(frame.height)),
                (side, side)
            );
            assert_eq!(frame.pixels.len(), (side * side * 4) as usize);
        }
        let releases = &mut session.app.windows[window.index].releases;
        assert_eq!(*releases, [buffer.id()]);
        releases.clear();
        buffer.destroy();
        buffer = next;
        previous = scale;
    }
    remove_post_commit_hook(&window.target, hook);
    session.destroy(window, buffer);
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

#[path = "host_session/output_reconnect.rs"]
mod output_reconnect;

impl Dispatch<client_seat::WlSeat, ()> for App {
    fn event(
        app: &mut Self,
        seat: &client_seat::WlSeat,
        event: client_seat::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let client_seat::Event::Capabilities { capabilities } = event {
            let caps = capabilities.into_result().unwrap();
            // The synthetic seat starts with both devices and keeps its pointer.
            assert!(caps.contains(client_seat::Capability::Pointer));
            if app.pointer_device.is_none() {
                assert!(caps.contains(client_seat::Capability::Keyboard));
                app.pointer_device = Some(seat.get_pointer(q, ()));
            }
            if caps.contains(client_seat::Capability::Keyboard) {
                app.keyboard_device
                    .get_or_insert_with(|| seat.get_keyboard(q, ()));
            } else if let Some(keyboard) = app.keyboard_device.take() {
                keyboard.release();
            }
        }
    }
}

#[path = "host_session/keymap.rs"]
mod keymap;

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
            wl_keyboard::Event::Modifiers {
                serial,
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
            } => {
                let surface = app.keyboard_focus.clone().expect("modifiers before enter");
                app.modifiers.push((
                    serial,
                    surface,
                    SerializedMods {
                        depressed: mods_depressed,
                        latched: mods_latched,
                        locked: mods_locked,
                        layout_effective: group,
                    },
                ));
            }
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

#[test]
fn shift_modifiers_follow_keyboard_focus_and_clear_on_release() {
    let mut session = connect();
    let first = session.open();
    let a = session.map(&first);
    let second = session.open();
    let b = session.map(&second);

    let shift = |session: &mut Session, state, serial: u32| {
        session.keyboard.input(
            &mut session.host,
            Keycode::new(42 + 8), // Left Shift, evdev to XKB.
            state,
            serial.into(),
            serial,
            |_, _, _| FilterResult::<()>::Forward,
        );
        session.keyboard.modifier_state()
    };

    session.focus(Some(&first), 1);
    let held = shift(&mut session, KeyState::Pressed, 3);
    assert!(held.shift);
    assert_ne!(held.serialized.depressed, 0);
    session.focus(Some(&second), 4);
    let released = shift(&mut session, KeyState::Released, 6);
    assert!(!released.shift);
    let clear = SerializedMods::default();
    assert_eq!(released.serialized, clear);
    session.focus(Some(&first), 7);
    session.focus(None, 9);

    // The recipient is the surface focused when each modifiers event arrives.
    assert_eq!(
        session.app.modifiers,
        [
            (1, first.surface.clone(), clear),
            (3, first.surface.clone(), held.serialized),
            (4, second.surface.clone(), held.serialized),
            (6, second.surface.clone(), clear),
            (7, first.surface.clone(), clear),
        ]
    );
    session.destroy(first, a);
    session.destroy(second, b);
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
        let event = match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                assert!(app.pointer_focus.replace(surface.clone()).is_none());
                app.pointer_focus_changes += 1;
                PointerEvent::Enter(serial, surface, surface_x, surface_y)
            }
            wl_pointer::Event::Leave { serial, surface } => {
                assert_eq!(app.pointer_focus.take().as_ref(), Some(&surface));
                app.pointer_focus_changes += 1;
                PointerEvent::Leave(serial, surface)
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                assert!(app.pointer_focus.is_some());
                app.motion = Some((surface_x, surface_y));
                PointerEvent::Motion(surface_x, surface_y)
            }
            wl_pointer::Event::Button {
                serial,
                button,
                state,
                ..
            } => {
                assert!(app.pointer_focus.is_some());
                let state = state.into_result().unwrap();
                app.pointer_buttons.push((serial, button, state));
                PointerEvent::Button(serial, button, state)
            }
            wl_pointer::Event::Frame => PointerEvent::Frame,
            _ => return,
        };
        app.pointer_events.push(event);
    }
}

#[test]
fn pointer_grab_keeps_the_original_surface_until_the_last_button_is_released() {
    use smithay::{backend::input::ButtonState, input::pointer::ButtonEvent};
    use wl_pointer::ButtonState::{Pressed, Released};
    use PointerEvent::{Button, Enter, Frame, Leave, Motion};

    const LEFT: u32 = 0x110;
    const RIGHT: u32 = 0x111;
    let mut session = connect();
    let first = session.open();
    let a = session.map(&first);
    let second = session.open();
    let b = session.map(&second);
    session.focus(Some(&first), 1);

    let button = |session: &mut Session, serial: u32, button, state| {
        session.pointer.button(
            &mut session.host,
            &ButtonEvent {
                serial: serial.into(),
                time: serial,
                button,
                state,
            },
        );
        session.pointer.frame(&mut session.host);
    };
    let over_second = |session: &mut Session, serial: u32| {
        session.pointer.motion(
            &mut session.host,
            Some((second.target.clone(), (2., 0.).into())),
            &MotionEvent {
                location: (2.5, 0.5).into(),
                serial: serial.into(),
                time: serial,
            },
        );
        session.pointer.frame(&mut session.host);
    };

    button(&mut session, 3, LEFT, ButtonState::Pressed);
    button(&mut session, 4, RIGHT, ButtonState::Pressed);
    button(&mut session, 5, LEFT, ButtonState::Released);
    over_second(&mut session, 6);
    session.exchange();
    assert!(session.pointer.has_grab(3.into()));
    session.assert_focus(Some(&first));

    button(&mut session, 7, RIGHT, ButtonState::Released);
    assert!(!session.pointer.is_grabbed());
    // The next motion uses the second surface's origin. Keyboard focus stays put.
    over_second(&mut session, 8);
    session.exchange();
    assert_eq!(session.app.keyboard_focus.as_ref(), Some(&first.surface));
    assert_eq!(session.app.pointer_focus.as_ref(), Some(&second.surface));
    assert_eq!(
        session.app.pointer_events,
        [
            Enter(2, first.surface.clone(), 0.5, 0.5),
            Frame,
            Button(3, LEFT, Pressed),
            Frame,
            Button(4, RIGHT, Pressed),
            Frame,
            Button(5, LEFT, Released),
            Frame,
            Motion(2.5, 0.5),
            Frame,
            Button(7, RIGHT, Released),
            Frame,
            Leave(8, first.surface.clone()),
            Frame,
            Enter(8, second.surface.clone(), 0.5, 0.5),
            Frame,
        ]
    );
    session.focus(None, 9);
    session.destroy(first, a);
    session.destroy(second, b);
}

delegate_noop!(App: ignore wl_shm::WlShm);

#[path = "host_session/shm_formats.rs"]
mod shm_formats;

delegate_noop!(App: ignore wl_shm_pool::WlShmPool);

#[path = "host_session/input_region.rs"]
mod input_region;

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

#[test]
fn revoked_slot_rejects_queued_commits_without_delaying_buffer_release() {
    let mut session = connect();
    let window = session.open();
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&window.target, owner.clone(), 2, 2).unwrap();
    let (tx, rx) = mpsc::channel();
    let hook =
        register_wl_surface_commit_hook::<Host, _>(&window.target, owner.clone(), move |result| {
            tx.send(result).unwrap();
        })
        .unwrap();

    let first = session.map(&window);
    assert_eq!(rx.try_recv().unwrap(), Ok(SurfaceCommitOutcome::Imported));
    let pixels = Arc::downgrade(&slot.lock().unwrap().front_buffer().unwrap().pixels);

    // Put a damage-only commit on the wire before revocation. Deliberately
    // keep the hook installed to exercise a callback that runs too late.
    window.surface.damage(0, 0, 1, 1);
    window.surface.commit();
    session.connection.flush().unwrap();
    slot.lock().unwrap().revoke().unwrap();
    session.exchange();
    assert_eq!(rx.try_recv().unwrap(), Err(SurfaceBufferError::Revoked));
    assert!(session.app.windows[window.index].releases.is_empty());

    // Smithay still replaces the actual wl_buffer even when the import fails.
    let second = session.map_pixels(&window, (2, 2), [0xff123456; 4]);
    assert_eq!(
        rx.try_iter().collect::<Vec<_>>(),
        [Err(SurfaceBufferError::Revoked)]
    );
    {
        let slot = slot.lock().unwrap();
        assert!(slot.front_buffer().is_none());
        assert!(slot.back_buffer().is_none());
    }
    assert_eq!(
        std::mem::take(&mut session.app.windows[window.index].releases),
        [first.id()]
    );
    first.destroy();
    remove_post_commit_hook(&window.target, hook);
    assert!(matches!(
        register_wl_surface_commit_hook::<Host, _>(&window.target, owner.clone(), |_| {}),
        Err(SurfaceBufferError::Revoked)
    ));
    session.destroy(window, second);

    assert!(pixels.upgrade().is_some());
    slot.lock().unwrap().confirm_exact_reap(&owner).unwrap();
    assert!(pixels.upgrade().is_none());
}

struct Window {
    index: usize,
    initial_serial: Serial,
    surface: wl_surface::WlSurface,
    role: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    target: WlSurface,
}

fn connect_client(dh: &mut DisplayHandle) -> (Connection, EventQueue<App>) {
    let (server, client) = UnixStream::pair().unwrap();
    let _peer = dh.insert_client(server, Arc::new(Peer::default())).unwrap();
    let connection = Connection::from_socket(client).unwrap();
    let queue = connection.new_event_queue::<App>();
    let _registry = connection.display().get_registry(&queue.handle(), ());
    (connection, queue)
}

/// Drives one client at a time. The clipboard peer test switches the active
/// connection, queue and app together while sharing the display and seat.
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

fn add_keyboard(seat: &mut Seat<Host>) -> KeyboardHandle<Host> {
    seat.add_keyboard(
        XkbConfig {
            layout: "us",
            ..Default::default()
        },
        200,
        25,
    )
    .unwrap()
}

fn connect() -> Session {
    let display = Display::<Host>::new().unwrap();
    let mut dh = display.handle();
    let mut host = Host {
        display: dh.clone(),
        data_device: DataDeviceState::new::<Host>(&dh),
        abandoned_selection_writes: 0,
        cursor: None,
        shm: ShmState::new::<Host>(&dh, []),
        seats: SeatState::new(),
        compositor: CompositorState::new::<Host>(&dh),
        shell: XdgShellState::new::<Host>(&dh),
        earlier_acks: Vec::new(),
        ack: None,
        pong: None,
        destroyed: None,
        earlier_destroyed: Vec::new(),
    };
    let mut seat = host.seats.new_wl_seat(&dh, "synthetic");
    let keyboard = add_keyboard(&mut seat);
    let pointer = seat.add_pointer();
    let (connection, queue) = connect_client(&mut dh);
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

#[test]
fn keyboard_reconnect_preserves_the_pointer_and_restores_focus_delivery() {
    const LEFT_BUTTON: u32 = 0x110;
    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let seat_id = session.app.clipboard.seat.as_ref().unwrap().id();
    let client = window.target.client().unwrap();
    let resource = client
        .object_from_protocol_id::<wl_seat::WlSeat>(&session.host.display, seat_id.protocol_id())
        .unwrap();
    let mut seat = Seat::<Host>::from_resource(&resource).unwrap();

    session.focus(Some(&window), 1);
    session.set_keyboard_focus(None, 3);
    let move_pointer = |session: &mut Session, serial: u32, location: (f64, f64)| {
        session.pointer.motion(
            &mut session.host,
            Some((window.target.clone(), (0., 0.).into())),
            &MotionEvent {
                location: location.into(),
                serial: serial.into(),
                time: serial,
            },
        );
    };
    let button = |session: &mut Session, serial: u32, state| {
        session.pointer.button(
            &mut session.host,
            &ButtonEvent {
                serial: serial.into(),
                time: serial,
                button: LEFT_BUTTON,
                state,
            },
        );
        session.pointer.frame(&mut session.host);
        session.exchange();
    };
    move_pointer(&mut session, 4, (1., 1.));
    button(&mut session, 5, ButtonState::Pressed);
    assert_eq!(session.app.motion.take(), Some((1., 1.)));
    assert_eq!(
        session.app.pointer_buttons,
        [(5, LEFT_BUTTON, wl_pointer::ButtonState::Pressed)]
    );
    let original = session.app.keyboard_device.clone().unwrap();
    let pointer = session.app.pointer_device.clone().unwrap();
    let check_pointer = |session: &Session| {
        assert!(pointer.is_alive());
        assert_eq!(session.app.pointer_device.as_ref(), Some(&pointer));
        assert_eq!(session.app.pointer_focus.as_ref(), Some(&window.surface));
        assert_eq!(session.app.pointer_focus_changes, 1);
    };
    seat.remove_keyboard();
    session.exchange();
    assert!(session.app.keyboard_device.is_none());
    assert!(!original.is_alive());
    check_pointer(&session);

    session.keyboard = add_keyboard(&mut seat);
    session.exchange();
    session.exchange(); // Bind the replacement keyboard before moving focus.
    assert_ne!(session.app.keyboard_device.as_ref().unwrap(), &original);
    check_pointer(&session);
    move_pointer(&mut session, 6, (1.5, 1.5));
    button(&mut session, 7, ButtonState::Released);
    assert_eq!(session.app.motion.take(), Some((1.5, 1.5)));
    assert_eq!(
        session.app.pointer_buttons,
        [
            (5, LEFT_BUTTON, wl_pointer::ButtonState::Pressed),
            (7, LEFT_BUTTON, wl_pointer::ButtonState::Released),
        ]
    );
    check_pointer(&session);
    session.set_keyboard_focus(Some(&window), 8);
    session.key(30, KeyState::Pressed, 9);
    session.key(30, KeyState::Released, 10);
    session.set_keyboard_focus(None, 11);
    session.exchange();
    assert_eq!(
        session.app.keyboard_events,
        [
            KeyboardEvent::Enter(1, window.surface.clone(), vec![]),
            KeyboardEvent::Leave(3, window.surface.clone()),
            KeyboardEvent::Enter(8, window.surface.clone(), vec![]),
            KeyboardEvent::Key(9, 30, wl_keyboard::KeyState::Pressed),
            KeyboardEvent::Key(10, 30, wl_keyboard::KeyState::Released),
            KeyboardEvent::Leave(11, window.surface.clone()),
        ]
    );
    session.destroy(window, buffer);
}

impl Session {
    fn exchange(&mut self) {
        assert!(
            self.host.earlier_acks.is_empty() && self.host.ack.is_none(),
            "unconsumed configure ACKs"
        );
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
        for (index, config) in self.app.pending_configures.drain() {
            config.surface.ack_configure(config.serial);
            let events = &mut self.app.windows[index];
            assert!(events
                .acked
                .replace((config.serial.into(), config.size))
                .is_none());
        }
    }

    fn acknowledge_configure(
        &mut self,
        index: usize,
        expected_size: (i32, i32),
    ) -> (WlSurface, Serial) {
        // The client queues ack_configure during dispatch. Only the next
        // exchange may deliver it to the compositor.
        self.exchange();
        let events = &mut self.app.windows[index];
        let (serial, size) = events.acked.take().expect("missing client configure");
        assert_eq!(size, expected_size);
        assert!(events.releases.is_empty());
        assert!(self.host.ack.is_none());
        self.exchange();
        let (target, ack) = self.host.ack.take().expect("missing configure ack");
        assert_eq!(ack, serial);
        assert!(self.app.windows[index].releases.is_empty());
        (target, serial)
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
        let (target, serial) = self.acknowledge_configure(index, (2, 2));
        // Compare the two ends of a live object on this one connection.
        assert_eq!(target.id().protocol_id(), surface.id().protocol_id());
        assert_eq!(self.app.windows[index].close_requests, 0);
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
        size: (i32, i32),
        pixels: [u32; 4],
    ) -> wl_buffer::WlBuffer {
        let buffer = self.attach_pixels(window, size, pixels);
        window.surface.commit();
        self.exchange();
        buffer
    }

    fn attach_pixels(
        &self,
        window: &Window,
        (width, height): (i32, i32),
        pixels: [u32; 4],
    ) -> wl_buffer::WlBuffer {
        let q = self.queue.handle();
        let surface = &window.surface;
        let mut writer = std::io::BufWriter::new(tempfile::tempfile().unwrap());
        for pixel in pixels.into_iter().cycle().take((width * height) as usize) {
            writer.write_all(&pixel.to_ne_bytes()).unwrap();
        }
        // Flush the complete frame before sharing the file with the compositor.
        let file = writer.into_inner().unwrap();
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

    fn retire_replaced_buffer(&mut self, window: &Window, old: wl_buffer::WlBuffer) {
        let releases = &mut self.app.windows[window.index].releases;
        assert_eq!(releases.as_slice(), [old.id()]);
        // Retain capacity for the next replacement or detach.
        releases.clear();
        old.destroy();
    }

    fn close_and_detach(&mut self, window: &Window) {
        assert!(self.app.windows[window.index].releases.is_empty());
        assert_eq!(
            self.app.windows[window.index].close_requests, 0,
            "close already received before normal teardown"
        );
        self.host.window(&window.target).send_close();
        self.exchange();
        self.detach_after_close(window, 1);
    }

    fn detach_after_close(&mut self, window: &Window, expected_close_requests: usize) {
        assert_eq!(
            self.app.windows[window.index].close_requests,
            expected_close_requests
        );
        assert!(self.app.windows[window.index].releases.is_empty());
        window.surface.attach(None, 0, 0);
        window.surface.commit();
        self.exchange();
        assert_eq!(
            self.app.windows[window.index].close_requests,
            expected_close_requests
        );
        assert_eq!(self.app.windows[window.index].releases.len(), 1);
    }

    fn retire_window_focus(&mut self, window: &Window) {
        use smithay::utils::SERIAL_COUNTER;

        // A destroyed wl_surface cannot receive leave. Retire its proxy
        // locally and clear only the matching seat targets on the server.
        if self.app.keyboard_focus.as_ref() == Some(&window.surface) {
            self.app.keyboard_focus = None;
        }
        if self.app.pointer_focus.as_ref() == Some(&window.surface) {
            self.app.pointer_focus = None;
        }
        if self.keyboard.current_focus().as_ref() == Some(&window.target) {
            self.keyboard
                .set_focus(&mut self.host, None, SERIAL_COUNTER.next_serial());
            // Smithay 0.7 does not call focus_changed on the last leave.
            set_data_device_focus(&self.host.display, &self.seat, None);
        }
        if self.pointer.current_focus().as_ref() == Some(&window.target) {
            self.pointer.motion(
                &mut self.host,
                None,
                &MotionEvent {
                    location: self.pointer.current_location(),
                    serial: SERIAL_COUNTER.next_serial(),
                    time: 0,
                },
            );
        }
    }

    fn destroy(&mut self, window: Window, buffer: wl_buffer::WlBuffer) {
        let index = window.index;
        window.toplevel.destroy();
        window.role.destroy();
        window.surface.destroy();
        self.exchange();
        self.retire_window_focus(&window);
        assert_eq!(self.host.destroyed.take(), Some(window.target));
        assert!(self.host.earlier_destroyed.is_empty());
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
fn padded_shm_rows_respect_offset_and_the_advertised_alpha_format() {
    let mut session = connect();
    for (format, alpha) in [
        (wl_shm::Format::Argb8888, [0x40, 0x80, 0xc0, 0xff]),
        (wl_shm::Format::Xrgb8888, [0xff; 4]),
    ] {
        let window = session.open();
        let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
        let slot = attach_to_wl_surface(&window.target, owner.clone(), 2, 2).unwrap();
        let hook = register_wl_surface_commit_hook::<Host, _>(&window.target, owner, |result| {
            assert_eq!(result.unwrap(), SurfaceCommitOutcome::Imported);
        })
        .unwrap();

        // One prefix word and one padding word per row, all outside the image.
        let words = [
            0xdeadbeefu32,
            0x40112233,
            0x80445566,
            0xdeadbeef,
            0xc0778899,
            0xffaabbcc,
            0xdeadbeef,
        ];
        let mut file = tempfile::tempfile().unwrap();
        let bytes = words.map(u32::to_ne_bytes);
        file.write_all(bytes.as_flattened()).unwrap();
        let q = session.queue.handle();
        let shm = session.app.shm.as_ref().unwrap();
        let pool = shm.create_pool(file.as_fd(), bytes.as_flattened().len() as i32, &q, ());
        let buffer = pool.create_buffer(4, 2, 2, 12, format, &q, window.index);
        pool.destroy();
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.damage(0, 0, 2, 2);
        window.surface.commit();
        session.exchange();

        assert_eq!(
            &*slot.lock().unwrap().front_buffer().unwrap().pixels,
            &[
                0x11, 0x22, 0x33, alpha[0], 0x44, 0x55, 0x66, alpha[1], 0x77, 0x88, 0x99, alpha[2],
                0xaa, 0xbb, 0xcc, alpha[3],
            ],
            "{format:?}"
        );
        remove_post_commit_hook(&window.target, hook);
        session.destroy(window, buffer);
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
fn damage_only_commit_keeps_the_snapshot_and_the_attached_buffer() {
    let mut session = connect();
    let window = session.open();
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(&window.target, owner.clone(), 2, 2).unwrap();
    let (tx, rx) = mpsc::channel();
    let hook = register_wl_surface_commit_hook::<Host, _>(&window.target, owner, move |result| {
        tx.send(result.unwrap()).unwrap();
    })
    .unwrap();
    let buffer = session.map(&window);
    assert_eq!(rx.try_recv().unwrap(), SurfaceCommitOutcome::Imported);
    let original = slot.lock().unwrap().front_buffer().unwrap().clone();

    // Damage alone leaves the existing attachment in place.
    window.surface.damage(0, 0, 1, 1);
    window.surface.commit();
    session.exchange();
    assert_eq!(rx.try_recv().unwrap(), SurfaceCommitOutcome::Unchanged);
    assert!(session.app.windows[window.index].releases.is_empty());
    {
        let slot = slot.lock().unwrap();
        let frame = slot.front_buffer().unwrap();
        assert_eq!(frame.frame_id, original.frame_id);
        assert!(Arc::ptr_eq(&frame.pixels, &original.pixels));
        assert!(slot.back_buffer().is_none());
    }

    session.close_and_detach(&window);
    assert_eq!(rx.try_recv().unwrap(), SurfaceCommitOutcome::Detached);
    assert!(slot.lock().unwrap().front_buffer().is_none());
    remove_post_commit_hook(&window.target, hook);
    session.destroy(window, buffer);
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
    session.retire_replaced_buffer(&window, first);
    remove_post_commit_hook(target, hook);

    let replacement = register().unwrap();
    session.close_and_detach(&window);
    assert!(slot.lock().unwrap().front_buffer().is_none());
    remove_post_commit_hook(target, replacement);
    session.destroy(window, second);
}

#[test]
fn late_output_bind_reports_only_current_surface_membership() {
    use SurfaceOutput::{Enter, Leave};

    let mut session = connect();
    let first = session.open();
    let a = session.map(&first);
    let second = session.open();
    let b = session.map(&second);
    let output = Output::new(
        "hotplug".into(),
        PhysicalProperties {
            size: (300, 200).into(),
            subpixel: Subpixel::Unknown,
            make: "synthetic".into(),
            model: "host".into(),
        },
    );
    let mode = Mode {
        size: (1200, 800).into(),
        refresh: 60_000,
    };
    output.change_current_state(Some(mode), None, Some(Scale::Integer(2)), None);
    output.set_preferred(mode);
    output.create_global::<Host>(&session.display.handle());

    // The second window leaves before the client binds this output.
    output.enter(&first.target);
    output.enter(&second.target);
    output.leave(&second.target);
    session.exchange();
    assert!(session.app.surface_outputs.is_empty());
    let [bound] = session.app.outputs.as_slice() else {
        panic!("expected one output");
    };
    let bound = bound.clone();
    session.exchange();
    assert_eq!(
        session.app.surface_outputs,
        [Enter(first.surface.clone(), bound.clone())]
    );

    // Repeat each update to check that only membership changes are sent.
    for _ in 0..2 {
        output.leave(&first.target);
        output.enter(&second.target);
    }
    output.leave(&second.target);
    session.exchange();
    assert_eq!(
        session.app.surface_outputs,
        [
            Enter(first.surface.clone(), bound.clone()),
            Leave(first.surface.clone(), bound.clone()),
            Enter(second.surface.clone(), bound.clone()),
            Leave(second.surface.clone(), bound),
        ]
    );
    session.destroy(first, a);
    session.destroy(second, b);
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
        assert_eq!(
            session.acknowledge_configure(window.index, size),
            (window.target.clone(), serial)
        );
        assert_eq!(toplevel.current_state().size, Some(previous.into()));

        let next = session.map_size(&window, size);
        assert_eq!(toplevel.current_state().size, Some(size.into()));
        session.retire_replaced_buffer(&window, buffer);
        buffer = next;
        previous = size;
        last_serial = serial;
    }
    session.close_and_detach(&window);
    session.destroy(window, buffer);
}

#[test]
fn surface_reattachment_preserves_the_original_assignment_and_frame() {
    let mut session = connect();
    let window = session.open();
    let target = &window.target;
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(target, owner.clone(), 2, 2).unwrap();
    let hook = register_wl_surface_commit_hook::<Host, _>(target, owner.clone(), |_| {}).unwrap();
    let buffer = session.map(&window);
    let original = slot.lock().unwrap().front_buffer().unwrap().clone();

    let next_generation = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 6).unwrap();
    for (binding, width, height) in [
        (next_generation, 2, 2),
        (owner.clone(), 3, 2),
        (owner.clone(), 2, 3),
    ] {
        assert!(matches!(
            attach_to_wl_surface(target, binding, width, height),
            Err(SurfaceBufferError::SurfaceAssignmentMismatch)
        ));
    }

    let same = attach_to_wl_surface(target, owner, 2, 2).unwrap();
    assert!(Arc::ptr_eq(&slot, &same));
    assert_eq!(same.lock().unwrap().front_buffer(), Some(&original));
    remove_post_commit_hook(target, hook);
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
    assert_eq!(session.app.windows[second.index].close_requests, 0);
    assert!(session.app.windows[second.index].releases.is_empty());
    session.assert_focus(Some(&second));

    session.focus(None, 5);
    session.close_and_detach(&second);
    session.destroy(second, second_buffer);
    assert!(session.host.shell.toplevel_surfaces().is_empty());
}

#[test]
fn a_released_shm_buffer_can_be_reattached_after_its_pool_is_destroyed() {
    let mut session = connect();
    let window = session.open();
    let target = &window.target;
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let slot = attach_to_wl_surface(target, owner.clone(), 2, 2).unwrap();
    let hook = register_wl_surface_commit_hook::<Host, _>(target, owner, |result| {
        assert_eq!(result.unwrap(), SurfaceCommitOutcome::Imported);
    })
    .unwrap();

    // map_pixels destroys each pool after creating its buffer.
    let first = session.map(&window);
    let original = slot.lock().unwrap().front_buffer().unwrap().clone();
    let second = session.map_pixels(&window, (2, 2), [0xff123456; 4]);
    assert_eq!(session.app.windows[window.index].releases, [first.id()]);

    // Reuse the same client object only after its release.
    window.surface.attach(Some(&first), 0, 0);
    window.surface.damage(0, 0, 2, 2);
    window.surface.commit();
    session.exchange();
    let releases = &mut session.app.windows[window.index].releases;
    assert_eq!(*releases, [first.id(), second.id()]);
    releases.clear();
    second.destroy();
    {
        let slot = slot.lock().unwrap();
        let front = slot.front_buffer().unwrap();
        let back = slot.back_buffer().unwrap();
        assert_eq!((front.frame_id, back.frame_id), (3, 2));
        assert_eq!(front.pixels, original.pixels);
        assert_eq!(&*back.pixels, &[0x12, 0x34, 0x56, 255].repeat(4));
    }

    remove_post_commit_hook(target, hook);
    // The second use of the first buffer also requires exactly one release.
    session.destroy(window, first);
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

#[test]
fn rejected_import_hooks_leave_the_registration_available_to_the_owner() {
    let mut session = connect();
    let window = session.open();
    let target = &window.target;
    let owner = SurfaceOwnerBinding::new("session-host-fixture", 41, 7, 3, 5).unwrap();
    let stale = SurfaceOwnerBinding::new("session-host-fixture", 41, 6, 3, 5).unwrap();
    let (tx, rx) = mpsc::channel();
    let register = |binding| {
        let tx = tx.clone();
        register_wl_surface_commit_hook::<Host, _>(target, binding, move |result| {
            tx.send(result).unwrap();
        })
    };

    assert!(matches!(
        register(owner.clone()),
        Err(SurfaceBufferError::SurfaceSlotNotAttached)
    ));
    let slot = attach_to_wl_surface(target, owner.clone(), 2, 2).unwrap();
    assert!(matches!(
        register(stale),
        Err(SurfaceBufferError::UnauthorizedOwner)
    ));

    let hook = register(owner).unwrap();
    let buffer = session.map(&window);
    assert_eq!(
        rx.try_iter().collect::<Vec<_>>(),
        [Ok(SurfaceCommitOutcome::Imported)]
    );
    assert_eq!(slot.lock().unwrap().front_buffer().unwrap().frame_id, 1);
    remove_post_commit_hook(target, hook);
    session.destroy(window, buffer);
}
