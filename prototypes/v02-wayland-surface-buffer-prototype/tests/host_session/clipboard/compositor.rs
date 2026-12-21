//! Transfer small synthetic text payloads in both directions on one seat.
use super::{connect, MIME, TEXT};
use crate::{wl_seat, Host, Resource, Seat, Session};
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, request_data_device_client_selection, set_data_device_selection,
    SelectionRequestError,
};
use std::{io::Read, os::fd::AsFd, os::unix::net::UnixStream};
use wayland_client::Proxy;

fn read_to_eof(mut reader: impl Read + AsFd) -> Vec<u8> {
    use smithay::reexports::rustix::fs::{fcntl_setfl, OFlags};
    fcntl_setfl(&reader, OFlags::NONBLOCK).unwrap();
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    bytes
}

fn request_client_text(
    session: &mut Session,
    seat: &Seat<Host>,
) -> Result<Vec<u8>, SelectionRequestError> {
    let (reader, writer) = UnixStream::pair().unwrap();
    request_data_device_client_selection(seat, MIME.into(), writer.into())?;
    session.exchange();
    Ok(read_to_eof(reader))
}

#[test]
fn compositor_reads_then_replaces_and_clears_a_client_selection() {
    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let q = session.queue.handle();
    let clipboard = &session.app.clipboard;
    let manager = clipboard.manager.as_ref().unwrap();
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
    let original = session.app.clipboard.selections[1].clone().unwrap();
    assert_eq!(
        request_client_text(&mut session, &seat).unwrap(),
        TEXT.as_bytes()
    );
    assert_eq!(session.app.clipboard.sent, std::slice::from_ref(&source));
    assert!(session.app.clipboard.cancelled.is_empty());

    // Switch providers without a client-side clear or a focus transition.
    let hosted = "compositor · 合成テキスト\n";
    set_data_device_selection(
        &session.host.display,
        &seat,
        vec![MIME.into()],
        hosted.into(),
    );
    session.exchange();
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.cancelled, std::slice::from_ref(&source));
    assert_eq!(clipboard.formats, [MIME, MIME]);
    assert_eq!(clipboard.selections.len(), 3);
    let offer = clipboard.selections[2].clone().unwrap();
    assert_ne!(original, offer);
    original.destroy();
    source.destroy();
    assert!(matches!(
        request_client_text(&mut session, &seat),
        Err(SelectionRequestError::ServerSideSelection)
    ));

    // Abandon the first read before the compositor handles it. The same
    // server-side offer must still service both a socket and a pipe.
    assert_eq!(session.host.abandoned_selection_writes, 0);
    let (abandoned, writer) = UnixStream::pair().unwrap();
    offer.receive(MIME.into(), writer.as_fd());
    drop((abandoned, writer));
    session.exchange();
    assert_eq!(session.host.abandoned_selection_writes, 1);

    let (reader, writer) = UnixStream::pair().unwrap();
    offer.receive(MIME.into(), writer.as_fd());
    drop(writer);
    let (pipe, writer) = std::io::pipe().unwrap();
    offer.receive(MIME.into(), writer.as_fd());
    drop(writer);
    session.exchange();
    assert_eq!(read_to_eof(reader), hosted.as_bytes());
    assert_eq!(read_to_eof(pipe), hosted.as_bytes());
    assert_eq!(session.host.abandoned_selection_writes, 1);
    assert_eq!(session.app.clipboard.sent, std::slice::from_ref(&source));

    clear_data_device_selection(&session.host.display, &seat);
    session.exchange();
    assert!(matches!(
        request_client_text(&mut session, &seat),
        Err(SelectionRequestError::NoSelection)
    ));
    assert_eq!(session.app.clipboard.cancelled, [source]);
    assert_eq!(
        session.app.clipboard.selections,
        [None, Some(original), Some(offer.clone()), None]
    );
    offer.destroy();
    device.release();
    session.focus(None, 3);
    session.destroy(window, buffer);
}
