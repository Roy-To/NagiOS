//! Clipboard protocol exercise confined to the synthetic seat and socket pair.
use super::{connect, App, Host, Session};
use smithay::{
    delegate_data_device,
    wayland::selection::{
        data_device::{
            ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
        },
        SelectionHandler, SelectionTarget,
    },
};
use std::{
    io::{Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
};
use wayland_client::{
    delegate_noop, event_created_child,
    protocol::{wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_seat},
    Connection, Dispatch, QueueHandle,
};

#[path = "clipboard/replacement.rs"]
mod replacement;

const MIME: &str = "text/plain;charset=utf-8";
const TEXT: &str = "synthetic · 合成\n";

#[path = "clipboard/compositor.rs"]
mod compositor;

impl SelectionHandler for Host {
    type SelectionUserData = String;

    fn send_selection(
        &mut self,
        target: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
        _: smithay::input::Seat<Self>,
        text: &Self::SelectionUserData,
    ) {
        assert_eq!(target, SelectionTarget::Clipboard);
        assert_eq!(mime_type, MIME);
        if let Err(error) = std::fs::File::from(fd).write_all(text.as_bytes()) {
            // The recipient can stop reading without clearing the selection.
            assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
            self.abandoned_selection_writes += 1;
        }
    }
}
impl ClientDndGrabHandler for Host {}
impl ServerDndGrabHandler for Host {}
#[path = "clipboard/owner_disconnect.rs"]
mod owner_disconnect;

impl DataDeviceHandler for Host {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device
    }
}
delegate_data_device!(Host);

#[path = "clipboard/peers.rs"]
mod peers;

#[derive(Default)]
pub(super) struct Clipboard {
    pub(super) manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    pub(super) seat: Option<wl_seat::WlSeat>,
    pending: Option<wl_data_offer::WlDataOffer>,
    selections: Vec<Option<wl_data_offer::WlDataOffer>>,
    selection_devices: Vec<wl_data_device::WlDataDevice>,
    formats: Vec<String>,
    sent: Vec<wl_data_source::WlDataSource>,
    aborted: Vec<wl_data_source::WlDataSource>,
    cancelled: Vec<wl_data_source::WlDataSource>,
}

#[path = "clipboard/source_destroy.rs"]
mod source_destroy;

delegate_noop!(App: ignore wl_data_device_manager::WlDataDeviceManager);

#[path = "clipboard/formats.rs"]
mod formats;

impl Dispatch<wl_data_device::WlDataDevice, ()> for App {
    event_created_child!(App, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);

    fn event(
        app: &mut Self,
        device: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let clipboard = &mut app.clipboard;
        match event {
            wl_data_device::Event::DataOffer { id } => {
                assert!(clipboard.pending.replace(id).is_none());
            }
            wl_data_device::Event::Selection { id } => {
                assert_eq!(id, clipboard.pending.take());
                clipboard.selections.push(id);
                clipboard.selection_devices.push(device.clone());
            }
            _ => unreachable!("no drag-and-drop in this session"),
        }
    }
}

#[test]
fn releasing_the_publishing_device_keeps_the_seat_selection_for_another_device() {
    use smithay::reexports::wayland_server::{protocol::wl_data_device::WlDataDevice, Resource};
    use wayland_client::Proxy;

    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let q = session.queue.handle();
    let clipboard = &session.app.clipboard;
    let manager = clipboard.manager.as_ref().unwrap();
    let seat = clipboard.seat.as_ref().unwrap();
    let publisher = manager.get_data_device(seat, &q, ());
    let recipient = manager.get_data_device(seat, &q, ());
    let source = manager.create_data_source(&q, ());
    source.offer(MIME.into());
    session.exchange();
    session.focus(Some(&window), 1);
    assert_eq!(session.app.clipboard.selections, [None, None]);

    publisher.set_selection(Some(&source), 1);
    session.exchange();
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.formats, [MIME, MIME]);
    assert_eq!(clipboard.selections.len(), 4);
    // Match by recipient, regardless of the order of the two announcements.
    let offer_for = |device: &wl_data_device::WlDataDevice| {
        clipboard
            .selection_devices
            .iter()
            .zip(&clipboard.selections)
            .find_map(|(target, offer)| offer.as_ref().filter(|_| target == device))
            .unwrap()
            .clone()
    };
    let retired = offer_for(&publisher);
    let offer = offer_for(&recipient);
    assert_ne!(retired, offer);
    let server_device = window
        .target
        .client()
        .unwrap()
        .object_from_protocol_id::<WlDataDevice>(
            &session.host.display,
            publisher.id().protocol_id(),
        )
        .unwrap();
    retired.destroy();
    publisher.release();
    session.exchange();
    assert!(!publisher.is_alive() && !server_device.is_alive());
    assert!(source.is_alive() && recipient.is_alive());
    assert!(session.app.clipboard.cancelled.is_empty());
    assert_eq!(session.app.clipboard.selections.len(), 4);

    let (reader, writer) = UnixStream::pair().unwrap();
    offer.receive(MIME.into(), writer.as_fd());
    drop(writer);
    session.exchange();
    reader.set_nonblocking(true).unwrap();
    assert_eq!(std::io::read_to_string(reader).unwrap(), TEXT);
    assert_eq!(session.app.clipboard.sent, std::slice::from_ref(&source));

    recipient.set_selection(None, 1);
    session.exchange();
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.cancelled, std::slice::from_ref(&source));
    assert_eq!(&clipboard.selections[4..], &[None]);
    assert_eq!(
        &clipboard.selection_devices[4..],
        std::slice::from_ref(&recipient)
    );
    offer.destroy();
    source.destroy();
    recipient.release();
    session.focus(None, 3);
    session.destroy(window, buffer);
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for App {
    fn event(
        app: &mut Self,
        offer: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            assert_eq!(app.clipboard.pending.as_ref(), Some(offer));
            app.clipboard.formats.push(mime_type);
        }
    }
}

#[test]
fn closing_one_paste_reader_does_not_cancel_the_next_transfer() {
    use smithay::reexports::rustix::fs::{fcntl_setfl, OFlags};

    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let q = session.queue.handle();
    let clipboard = &session.app.clipboard;
    let manager = clipboard.manager.as_ref().unwrap();
    let device = manager.get_data_device(clipboard.seat.as_ref().unwrap(), &q, ());
    let source = manager.create_data_source(&q, ());
    source.offer(MIME.into());
    session.exchange();
    session.focus(Some(&window), 1);
    device.set_selection(Some(&source), 1);
    session.exchange();
    let offer = session.app.clipboard.selections[1].clone().unwrap();

    // Abandon the first request, then read from both a socket and a pipe.
    let (abandoned, writer) = UnixStream::pair().unwrap();
    offer.receive(MIME.into(), writer.as_fd());
    drop((abandoned, writer));
    let (reader, writer) = UnixStream::pair().unwrap();
    offer.receive(MIME.into(), writer.as_fd());
    drop(writer);
    let (pipe, writer) = std::io::pipe().unwrap();
    fcntl_setfl(&pipe, OFlags::NONBLOCK).unwrap();
    offer.receive(MIME.into(), writer.as_fd());
    drop(writer);
    session.exchange();

    reader.set_nonblocking(true).unwrap();
    assert_eq!(std::io::read_to_string(reader).unwrap(), TEXT);
    assert_eq!(std::io::read_to_string(pipe).unwrap(), TEXT);
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.aborted, std::slice::from_ref(&source));
    assert_eq!(clipboard.sent, [source.clone(), source.clone()]);
    assert!(clipboard.cancelled.is_empty());
    assert_eq!(clipboard.selections, [None, Some(offer.clone())]);

    device.set_selection(None, 1);
    session.exchange();
    assert_eq!(
        session.app.clipboard.cancelled,
        std::slice::from_ref(&source)
    );
    offer.destroy();
    source.destroy();
    device.release();
    session.focus(None, 3);
    session.destroy(window, buffer);
}

impl Dispatch<wl_data_source::WlDataSource, ()> for App {
    fn event(
        app: &mut Self,
        source: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                assert_eq!(mime_type, MIME);
                // The recipient chooses the descriptor type, including pipes.
                match std::fs::File::from(fd).write_all(TEXT.as_bytes()) {
                    Ok(()) => app.clipboard.sent.push(source.clone()),
                    Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {
                        app.clipboard.aborted.push(source.clone());
                    }
                    Err(error) => panic!("clipboard write failed: {error}"),
                }
            }
            wl_data_source::Event::Cancelled => app.clipboard.cancelled.push(source.clone()),
            _ => {}
        }
    }
}

impl Session {
    fn data_device(&self) -> wl_data_device::WlDataDevice {
        let clipboard = &self.app.clipboard;
        let manager = clipboard.manager.as_ref().unwrap();
        manager.get_data_device(clipboard.seat.as_ref().unwrap(), &self.queue.handle(), ())
    }

    fn text_source(&self) -> wl_data_source::WlDataSource {
        let manager = self.app.clipboard.manager.as_ref().unwrap();
        let source = manager.create_data_source(&self.queue.handle(), ());
        source.offer(MIME.into());
        source
    }

    fn receive_text(&mut self, offer: &wl_data_offer::WlDataOffer) {
        assert!(self.app.keyboard_focus.is_some());
        assert_eq!(
            self.app
                .clipboard
                .selections
                .last()
                .and_then(Option::as_ref),
            Some(offer)
        );
        let (mut reader, writer) = UnixStream::pair().unwrap();
        offer.receive(MIME.into(), writer.as_fd());
        drop(writer);
        self.exchange();
        reader.set_nonblocking(true).unwrap();
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, TEXT.as_bytes());
    }
}

#[test]
fn focused_client_round_trips_a_text_selection_and_clears_it() {
    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let device = session.data_device();

    // An unfocused client cannot install a selection to be offered on focus.
    let ignored = session.text_source();
    device.set_selection(Some(&ignored), 1);
    let source = session.text_source();
    session.exchange();
    session.focus(Some(&window), 2);
    assert_eq!(session.app.clipboard.selections, [None]);
    ignored.destroy();

    device.set_selection(Some(&source), 2);
    session.exchange();
    assert_eq!(session.app.clipboard.selections.len(), 2);
    let offer = session.app.clipboard.selections[1].clone().unwrap();

    // The receiving client stays the same across this surface transition.
    let other = session.open();
    let other_buffer = session.map(&other);
    session.focus(Some(&other), 4);
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.selections, [None, Some(offer.clone())]);
    assert!(clipboard.cancelled.is_empty());
    assert_eq!(clipboard.formats, [MIME]);
    assert!(clipboard.sent.is_empty());
    // An unadvertised format must close the descriptor without contacting
    // the source. The same offer must still support its advertised text.
    let (mut rejected, writer) = UnixStream::pair().unwrap();
    offer.receive("image/png".into(), writer.as_fd());
    drop(writer);
    session.exchange();
    rejected.set_nonblocking(true).unwrap();
    assert_eq!(rejected.read(&mut [0; 1]).unwrap(), 0);
    assert!(session.app.clipboard.sent.is_empty());
    assert!(session.app.clipboard.cancelled.is_empty());

    session.receive_text(&offer);
    assert_eq!(session.app.clipboard.sent, std::slice::from_ref(&source));
    assert!(session.app.clipboard.cancelled.is_empty());

    device.set_selection(None, 4);
    session.exchange();
    assert_eq!(
        session.app.clipboard.cancelled,
        std::slice::from_ref(&source)
    );
    assert_eq!(
        session.app.clipboard.selections,
        [None, Some(offer.clone()), None]
    );
    offer.destroy();
    source.destroy();
    device.release();
    session.focus(None, 6);
    session.destroy(other, other_buffer);
    session.close_and_detach(&window);
    session.destroy(window, buffer);
}

#[test]
fn refocusing_reoffers_the_original_selection_after_an_unfocused_write() {
    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let device = session.data_device();
    let source = session.text_source();
    let ignored = session.text_source();
    session.exchange();

    session.focus(Some(&window), 1);
    assert_eq!(session.app.clipboard.selections, [None]);
    device.set_selection(Some(&source), 1);
    session.exchange();
    assert_eq!(session.app.clipboard.formats, [MIME]);
    let original = session.app.clipboard.selections[1].clone().unwrap();

    // Pointer focus alone must not allow the client to replace the selection.
    session.set_keyboard_focus(None, 3);
    session.exchange();
    assert!(session.app.keyboard_focus.is_none());
    assert_eq!(session.app.pointer_focus.as_ref(), Some(&window.surface));
    original.destroy(); // The source survives loss of client focus.
    device.set_selection(Some(&ignored), 1);
    session.exchange();
    assert_eq!(session.app.clipboard.selections.len(), 2);
    assert!(session.app.clipboard.cancelled.is_empty());
    ignored.destroy();

    session.set_keyboard_focus(Some(&window), 5);
    session.exchange();
    session.assert_focus(Some(&window));
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.selections.len(), 3);
    assert_eq!(clipboard.formats, [MIME, MIME]);
    let fresh = clipboard.selections[2].clone().unwrap();
    assert_ne!(fresh, original);
    assert!(clipboard.sent.is_empty());
    session.receive_text(&fresh);
    assert_eq!(session.app.clipboard.sent, std::slice::from_ref(&source));

    device.set_selection(None, 5);
    session.exchange();
    assert_eq!(
        session.app.clipboard.cancelled,
        std::slice::from_ref(&source)
    );
    assert_eq!(
        session.app.clipboard.selections,
        [None, Some(original), Some(fresh.clone()), None]
    );
    fresh.destroy();
    source.destroy();
    device.release();
    session.focus(None, 7);
    session.destroy(window, buffer);
}
