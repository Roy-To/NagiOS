use super::{connect, App, MIME, TEXT};
use std::{io::Write, os::fd::AsFd, os::unix::net::UnixStream};
use wayland_client::{
    protocol::{wl_data_offer::WlDataOffer, wl_data_source},
    Connection, Dispatch, QueueHandle,
};

const PLAIN: &str = "text/plain";
const FIRST_TEXT: &str = "first selection\n";

struct PlainText;

impl Dispatch<wl_data_source::WlDataSource, PlainText> for App {
    fn event(
        app: &mut Self,
        source: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &PlainText,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                assert_eq!(mime_type, PLAIN);
                assert!(!app.clipboard.cancelled.contains(source));
                std::fs::File::from(fd)
                    .write_all(FIRST_TEXT.as_bytes())
                    .unwrap();
                app.clipboard.sent.push(source.clone());
            }
            wl_data_source::Event::Cancelled => app.clipboard.cancelled.push(source.clone()),
            _ => {}
        }
    }
}

fn request_and_destroy(offer: &WlDataOffer, format: &str) -> UnixStream {
    let (reader, writer) = UnixStream::pair().unwrap();
    reader.set_nonblocking(true).unwrap();
    offer.receive(format.into(), writer.as_fd());
    offer.destroy();
    reader
}

#[test]
fn replacing_a_selection_cancels_only_the_previous_source() {
    replace_selection(false);
}

#[test]
fn queued_pastes_complete_when_the_offer_is_destroyed_before_dispatch() {
    replace_selection(true);
}

fn replace_selection(paste: bool) {
    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let q = session.queue.handle();
    let clipboard = &session.app.clipboard;
    let manager = clipboard.manager.as_ref().unwrap();
    let device = manager.get_data_device(clipboard.seat.as_ref().unwrap(), &q, ());
    let first = manager.create_data_source(&q, PlainText);
    first.offer(PLAIN.into());
    let second = manager.create_data_source(&q, ());
    second.offer(MIME.into());
    session.exchange();
    session.focus(Some(&window), 1);

    device.set_selection(Some(&first), 1);
    session.exchange();
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.formats, [PLAIN]);
    assert!(clipboard.sent.is_empty());
    assert!(clipboard.cancelled.is_empty());
    let first_offer = clipboard.selections[1].clone().unwrap();

    // Queue receive, offer destruction and replacement before the next dispatch.
    let pending = paste.then(|| request_and_destroy(&first_offer, PLAIN));
    device.set_selection(Some(&second), 1);
    session.exchange();
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.cancelled, std::slice::from_ref(&first));
    assert_eq!(clipboard.formats, [PLAIN, MIME]);
    if let Some(reader) = pending {
        assert_eq!(std::io::read_to_string(reader).unwrap(), FIRST_TEXT);
        assert_eq!(clipboard.sent, std::slice::from_ref(&first));
    } else {
        first_offer.destroy();
    }
    let second_offer = clipboard.selections[2].clone().unwrap();
    assert_ne!(first_offer, second_offer);
    first.destroy();

    let pending = paste.then(|| request_and_destroy(&second_offer, MIME));
    device.set_selection(None, 1);
    session.exchange();
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.cancelled, [first.clone(), second.clone()]);
    assert_eq!(
        clipboard.selections,
        [None, Some(first_offer), Some(second_offer.clone()), None]
    );
    if let Some(reader) = pending {
        assert_eq!(std::io::read_to_string(reader).unwrap(), TEXT);
        assert_eq!(clipboard.sent, [first, second.clone()]);
    } else {
        assert!(clipboard.sent.is_empty());
        second_offer.destroy();
    }
    second.destroy();
    device.release();
    session.focus(None, 3);
    session.destroy(window, buffer);
}
