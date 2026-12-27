//! A clipboard source can disappear without an explicit set_selection(NULL).
use super::{connect, MIME, TEXT};
use crate::{set_data_device_focus, wl_seat, Host, Resource, Seat, Session};
use std::{io::Read, os::fd::AsFd, os::unix::net::UnixStream};
use wayland_client::{protocol::wl_data_offer::WlDataOffer, Proxy};

fn read_offer(session: &mut Session, offer: &WlDataOffer) -> Vec<u8> {
    let (mut reader, writer) = UnixStream::pair().unwrap();
    offer.receive(MIME.into(), writer.as_fd());
    drop(writer);
    session.exchange();
    // A leaked writer would give WouldBlock here instead of EOF.
    reader.set_nonblocking(true).unwrap();
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    bytes
}

#[test]
fn destroying_the_selection_source_closes_the_transfer_and_clears_on_refocus() {
    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let q = session.queue.handle();
    let clipboard = &session.app.clipboard;
    let manager = clipboard.manager.clone().unwrap();
    let seat = clipboard.seat.as_ref().unwrap();
    let device = manager.get_data_device(seat, &q, ());
    let resource = window
        .target
        .client()
        .unwrap()
        .object_from_protocol_id::<wl_seat::WlSeat>(&session.host.display, seat.id().protocol_id())
        .unwrap();
    let seat = Seat::<Host>::from_resource(&resource).unwrap();
    let source = manager.create_data_source(&q, ());
    source.offer(MIME.into());
    session.exchange();
    session.focus(Some(&window), 1);
    assert_eq!(session.app.clipboard.selections, [None]);

    device.set_selection(Some(&source), 1);
    session.exchange();
    assert_eq!(session.app.clipboard.formats, [MIME]);
    let offer = session.app.clipboard.selections[1].clone().unwrap();

    // The offer is still held by the recipient when its provider disappears.
    source.destroy();
    session.exchange();
    assert_eq!(
        session.app.clipboard.selections,
        [None, Some(offer.clone())]
    );
    assert!(read_offer(&mut session, &offer).is_empty());
    assert!(session.app.clipboard.sent.is_empty());
    offer.destroy();

    session.focus(None, 3);
    // Smithay 0.7 skips focus_changed on the last leave. Reset the recipient
    // so that re-entry asks the seat to advertise its current selection.
    set_data_device_focus(&session.host.display, &seat, None);
    assert_eq!(session.app.clipboard.selections.len(), 2);
    session.focus(Some(&window), 5);
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.selections, [None, Some(offer), None]);
    assert_eq!(clipboard.formats, [MIME]);
    assert!(clipboard.pending.is_none());
    assert!(clipboard.cancelled.is_empty());

    // A fresh source must still work through the same device and connection.
    let fresh = manager.create_data_source(&q, ());
    fresh.offer(MIME.into());
    device.set_selection(Some(&fresh), 5);
    session.exchange();
    assert_eq!(session.app.clipboard.selections.len(), 4);
    let next = session.app.clipboard.selections[3].clone().unwrap();
    assert_eq!(session.app.clipboard.formats, [MIME, MIME]);
    assert_eq!(read_offer(&mut session, &next), TEXT.as_bytes());
    assert_eq!(session.app.clipboard.sent, std::slice::from_ref(&fresh));

    device.set_selection(None, 5);
    session.exchange();
    assert_eq!(
        session.app.clipboard.cancelled,
        std::slice::from_ref(&fresh)
    );
    next.destroy();
    fresh.destroy();
    device.release();
    session.focus(None, 7);
    session.destroy(window, buffer);
}
