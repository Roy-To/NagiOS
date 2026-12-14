//! Clipboard protocol exercise confined to the synthetic seat and socket pair.
use super::{connect, App, Host};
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
        }
    }
}
impl ClientDndGrabHandler for Host {}
impl ServerDndGrabHandler for Host {}
impl DataDeviceHandler for Host {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device
    }
}
delegate_data_device!(Host);

#[derive(Default)]
pub(super) struct Clipboard {
    pub(super) manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    pub(super) seat: Option<wl_seat::WlSeat>,
    pending: Option<wl_data_offer::WlDataOffer>,
    selections: Vec<Option<wl_data_offer::WlDataOffer>>,
    formats: Vec<String>,
    sent: Vec<wl_data_source::WlDataSource>,
    cancelled: Vec<wl_data_source::WlDataSource>,
}

delegate_noop!(App: ignore wl_data_device_manager::WlDataDeviceManager);

impl Dispatch<wl_data_device::WlDataDevice, ()> for App {
    event_created_child!(App, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);

    fn event(
        app: &mut Self,
        _: &wl_data_device::WlDataDevice,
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
            }
            _ => unreachable!("no drag-and-drop in this session"),
        }
    }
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
                UnixStream::from(fd).write_all(TEXT.as_bytes()).unwrap();
                app.clipboard.sent.push(source.clone());
            }
            wl_data_source::Event::Cancelled => app.clipboard.cancelled.push(source.clone()),
            _ => {}
        }
    }
}

#[test]
fn focused_client_round_trips_a_text_selection_and_clears_it() {
    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let q = session.queue.handle();
    let clipboard = &session.app.clipboard;
    let manager = clipboard.manager.as_ref().unwrap();
    let device = manager.get_data_device(clipboard.seat.as_ref().unwrap(), &q, ());

    // An unfocused client cannot install a selection to be offered on focus.
    let ignored = manager.create_data_source(&q, ());
    ignored.offer(MIME.into());
    device.set_selection(Some(&ignored), 1);
    let source = manager.create_data_source(&q, ());
    source.offer(MIME.into());
    session.exchange();
    session.focus(Some(&window), 2);
    assert_eq!(session.app.clipboard.selections, [None]);
    ignored.destroy();

    device.set_selection(Some(&source), 2);
    session.exchange();
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.formats, [MIME]);
    assert_eq!(clipboard.selections.len(), 2);
    let offer = clipboard.selections[1].clone().unwrap();
    assert!(clipboard.sent.is_empty());

    let (mut reader, writer) = UnixStream::pair().unwrap();
    offer.receive(MIME.into(), writer.as_fd());
    drop(writer);
    session.exchange();
    reader.set_nonblocking(true).unwrap();
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, TEXT.as_bytes());
    assert_eq!(session.app.clipboard.sent, std::slice::from_ref(&source));
    assert!(session.app.clipboard.cancelled.is_empty());

    device.set_selection(None, 2);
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
    session.focus(None, 4);
    session.close_and_detach(&window);
    session.destroy(window, buffer);
}
