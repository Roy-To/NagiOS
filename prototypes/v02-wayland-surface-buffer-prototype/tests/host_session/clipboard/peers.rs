//! Two clients share the synthetic seat but have independent Wayland connections.
use super::{MIME, TEXT};
use crate::{connect, connect_client, App, Session};
use std::{io::Read, mem::swap, os::fd::AsFd, os::unix::net::UnixStream};
use wayland_client::{
    protocol::{wl_data_device::WlDataDevice, wl_data_source::WlDataSource},
    Connection, EventQueue,
};

struct SecondClient {
    connection: Connection,
    queue: EventQueue<App>,
    app: App,
}

impl SecondClient {
    fn new(session: &Session) -> Self {
        let (connection, queue) = connect_client(&mut session.display.handle());
        Self {
            connection,
            queue,
            app: App::default(),
        }
    }

    // Use the same window and dispatch helpers on both sockets. The display,
    // seat and compositor stay in place while the active client changes.
    fn run<T>(&mut self, session: &mut Session, action: impl FnOnce(&mut Session) -> T) -> T {
        self.switch(session);
        let result = action(session);
        self.switch(session);
        result
    }

    fn switch(&mut self, session: &mut Session) {
        swap(&mut self.connection, &mut session.connection);
        swap(&mut self.queue, &mut session.queue);
        swap(&mut self.app, &mut session.app);
    }
}

fn endpoints(session: &mut Session) -> (WlDataDevice, WlDataSource) {
    let q = session.queue.handle();
    let clipboard = &session.app.clipboard;
    let manager = clipboard.manager.as_ref().unwrap();
    let device = manager.get_data_device(clipboard.seat.as_ref().unwrap(), &q, ());
    let source = manager.create_data_source(&q, ());
    source.offer(MIME.into());
    session.exchange();
    (device, source)
}

#[test]
fn selection_crosses_connections_only_after_keyboard_focus_moves() {
    let mut sender = connect();
    let window = sender.open();
    let buffer = sender.map(&window);
    let (device, source) = endpoints(&mut sender);
    let mut receiver = SecondClient::new(&sender);
    let (other, other_buffer, target, ignored) = receiver.run(&mut sender, |client| {
        client.exchange();
        let other = client.open();
        let buffer = client.map(&other);
        let (device, source) = endpoints(client);
        (other, buffer, device, source)
    });

    sender.focus(Some(&window), 1);
    assert_eq!(sender.app.clipboard.selections, [None]);
    device.set_selection(Some(&source), 1);
    sender.exchange();
    let original = sender.app.clipboard.selections[1].clone().unwrap();

    let offer = receiver.run(&mut sender, |client| {
        // Both devices were bound before the selection was installed.
        target.set_selection(Some(&ignored), 1);
        client.exchange();
        client.assert_focus(None);
        assert!(client.app.clipboard.pending.is_none());
        assert!(client.app.clipboard.formats.is_empty());
        assert!(client.app.clipboard.selections.is_empty());

        // Leave the pointer on the sender throughout the transfer.
        client
            .keyboard
            .set_focus(&mut client.host, Some(other.target.clone()), 3.into());
        client.exchange();
        assert_eq!(client.app.keyboard_focus.as_ref(), Some(&other.surface));
        assert!(client.app.pointer_focus.is_none());
        assert_eq!(client.app.clipboard.formats, [MIME]);
        assert_eq!(client.app.clipboard.selections.len(), 1);
        client.app.clipboard.selections[0].clone().unwrap()
    });
    sender.exchange();
    assert!(sender.app.keyboard_focus.is_none());
    assert_eq!(sender.app.pointer_focus.as_ref(), Some(&window.surface));
    assert_eq!(
        sender.app.clipboard.selections,
        [None, Some(original.clone())]
    );
    assert!(sender.app.clipboard.cancelled.is_empty());
    assert!(sender.app.clipboard.sent.is_empty());
    original.destroy();
    sender.exchange();

    let (mut reader, writer) = UnixStream::pair().unwrap();
    offer.receive(MIME.into(), writer.as_fd());
    drop(writer);
    receiver.run(&mut sender, Session::exchange);
    sender.exchange();
    reader.set_nonblocking(true).unwrap();
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, TEXT.as_bytes());
    assert_eq!(sender.app.clipboard.sent, std::slice::from_ref(&source));
    assert!(receiver.app.clipboard.sent.is_empty());
    assert!(sender.app.clipboard.cancelled.is_empty());

    receiver.run(&mut sender, |client| {
        target.set_selection(None, 3);
        client.exchange();
        assert_eq!(client.app.clipboard.selections, [Some(offer.clone()), None]);
        assert!(client.app.clipboard.cancelled.is_empty());
        offer.destroy();
        ignored.destroy();
        target.release();
        client.focus(None, 5);
        client.destroy(other, other_buffer);
    });
    sender.exchange();
    sender.assert_focus(None);
    assert_eq!(
        sender.app.clipboard.cancelled,
        std::slice::from_ref(&source)
    );
    assert_eq!(sender.app.clipboard.selections.len(), 2);
    source.destroy();
    device.release();
    sender.destroy(window, buffer);
}
