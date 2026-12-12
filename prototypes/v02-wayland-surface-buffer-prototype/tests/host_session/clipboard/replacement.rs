use super::{connect, MIME};

#[test]
fn replacing_a_selection_cancels_only_the_previous_source() {
    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let q = session.queue.handle();
    let clipboard = &session.app.clipboard;
    let manager = clipboard.manager.as_ref().unwrap();
    let device = manager.get_data_device(clipboard.seat.as_ref().unwrap(), &q, ());
    let first = manager.create_data_source(&q, ());
    first.offer("text/plain".into());
    let second = manager.create_data_source(&q, ());
    second.offer(MIME.into());
    session.exchange();
    session.focus(Some(&window), 1);

    device.set_selection(Some(&first), 1);
    session.exchange();
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.formats, ["text/plain"]);
    assert!(clipboard.cancelled.is_empty());
    let first_offer = clipboard.selections[1].clone().unwrap();

    // Change the selection without moving keyboard focus or requesting data.
    device.set_selection(Some(&second), 1);
    session.exchange();
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.cancelled, std::slice::from_ref(&first));
    assert_eq!(clipboard.formats, ["text/plain", MIME]);
    let second_offer = clipboard.selections[2].clone().unwrap();
    assert_ne!(first_offer, second_offer);
    first_offer.destroy();
    first.destroy();

    device.set_selection(None, 1);
    session.exchange();
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.cancelled, [first, second.clone()]);
    assert_eq!(
        clipboard.selections,
        [None, Some(first_offer), Some(second_offer.clone()), None]
    );
    assert!(clipboard.sent.is_empty());
    second_offer.destroy();
    second.destroy();
    device.release();
    session.focus(None, 3);
    session.destroy(window, buffer);
}
