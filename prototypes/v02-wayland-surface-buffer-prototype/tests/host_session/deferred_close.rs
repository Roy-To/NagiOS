use super::*;

#[test]
#[should_panic(expected = "close already received before normal teardown")]
fn normal_teardown_rejects_a_close_received_early() {
    let mut session = connect();
    let window = session.open();
    let _buffer = session.map(&window);
    session.host.window(&window.target).send_close();
    session.exchange();
    session.close_and_detach(&window);
}

#[test]
fn repeated_close_requests_allow_redrawing_until_the_client_detaches() {
    let mut session = connect();
    let window = session.open();
    let index = window.index;
    let buffer = session.map(&window);
    session.focus(Some(&window), 1);

    // A client may defer the close while asking the user to save changes.
    for expected_requests in 1..=2 {
        session.host.window(&window.target).send_close();
        session.exchange();
        let events = &session.app.windows[index];
        assert_eq!(events.close_requests, expected_requests);
        assert!(events.releases.is_empty());
        assert!(session.host.destroyed.is_none());
        session.assert_focus(Some(&window));
    }

    let prompt = session.map_pixels(&window, (2, 2), [0xff123456; 4]);
    assert_eq!(session.app.windows[index].close_requests, 2);
    assert_eq!(
        std::mem::take(&mut session.app.windows[index].releases),
        [buffer.id()]
    );
    buffer.destroy();
    session.assert_focus(Some(&window));

    session.focus(None, 3);
    session.detach_after_close(&window, 2);
    session.destroy(window, prompt);
    assert_eq!(session.app.windows[index].close_requests, 2);
    assert!(session.host.shell.toplevel_surfaces().is_empty());
}
