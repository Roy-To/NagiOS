use super::{connect, MIME};
use crate::{set_data_device_focus, App, Peer, Session};
use smithay::reexports::wayland_server::{protocol::wl_data_source::WlDataSource, Resource};
use std::{
    io::{ErrorKind, Read},
    os::{fd::AsFd, unix::net::UnixStream},
    sync::Arc,
};
use wayland_client::{protocol::wl_data_device::WlDataDevice, Connection, Proxy};

fn bind_device(session: &Session) -> WlDataDevice {
    let clipboard = &session.app.clipboard;
    clipboard.manager.as_ref().unwrap().get_data_device(
        clipboard.seat.as_ref().unwrap(),
        &session.queue.handle(),
        (),
    )
}

#[test]
fn owner_disconnect_during_paste_closes_the_writer_and_clears_the_next_offer() {
    let mut session = connect();
    let owner = session.open();
    let buffer = session.map(&owner);
    let device = bind_device(&session);
    let source = session
        .app
        .clipboard
        .manager
        .as_ref()
        .unwrap()
        .create_data_source(&session.queue.handle(), ());
    source.offer(MIME.into());
    session.exchange();
    let server_source = owner
        .target
        .client()
        .unwrap()
        .object_from_protocol_id::<WlDataSource>(&session.host.display, source.id().protocol_id())
        .unwrap();
    session.focus(Some(&owner), 1);
    device.set_selection(Some(&source), 1);
    session.exchange();
    session.app.clipboard.selections[1]
        .as_ref()
        .unwrap()
        .destroy();
    session.focus(None, 3);
    session.destroy(owner, buffer);
    assert!(server_source.is_alive());

    // Keep the owner connected, but do not dispatch its send event.
    let (owner_connection, owner_queue, owner_app) =
        (session.connection, session.queue, session.app);
    let (server, client) = UnixStream::pair().unwrap();
    session
        .display
        .handle()
        .insert_client(server, Arc::new(Peer::default()))
        .unwrap();
    session.connection = Connection::from_socket(client).unwrap();
    session.queue = session.connection.new_event_queue();
    session.app = App::default();
    let _registry = session
        .connection
        .display()
        .get_registry(&session.queue.handle(), ());
    session.exchange();
    let receiver = session.open();
    let buffer = session.map(&receiver);
    let recipient = bind_device(&session);
    session.exchange();
    session.focus(Some(&receiver), 5);
    assert_eq!(session.app.clipboard.formats, [MIME]);
    let offer = session.app.clipboard.selections[0].clone().unwrap();

    let (mut reader, writer) = UnixStream::pair().unwrap();
    reader.set_nonblocking(true).unwrap();
    offer.receive(MIME.into(), writer.as_fd());
    drop(writer);
    session.exchange();
    let mut byte = [0u8];
    assert_eq!(
        reader.read(&mut byte).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    assert!(owner_app.clipboard.sent.is_empty());
    drop((owner_connection, owner_queue, owner_app));
    session.exchange();
    assert!(!server_source.is_alive());
    assert_eq!(reader.read(&mut byte).unwrap(), 0);

    // Smithay drops the dead selection when the seat refreshes its recipient.
    offer.destroy();
    session.focus(None, 7);
    set_data_device_focus(&session.host.display, &session.seat, None);
    session.focus(Some(&receiver), 9);
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.selections, [Some(offer), None]);
    assert!(clipboard.pending.is_none());
    assert_eq!(clipboard.formats, [MIME]);
    recipient.release();
    session.focus(None, 11);
    session.destroy(receiver, buffer);
}
