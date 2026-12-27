use super::*;
use smithay::wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData};

#[test]
fn a_commit_uses_the_last_ack_even_when_a_newer_resize_is_in_flight() {
    let mut session = connect();
    let window = session.open();
    let initial = session.map(&window);
    let toplevel = session.host.window(&window.target).clone();
    let resize = |size: (i32, i32)| {
        toplevel.with_pending_state(|state| state.size = Some(size.into()));
        toplevel.send_configure()
    };
    let serials = || {
        with_states(&window.target, |states| {
            let role = states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .unwrap()
                .lock()
                .unwrap();
            (role.configure_serial, role.current_serial)
        })
    };
    let client_ack = |session: &mut Session| session.app.windows[window.index].acked.take();
    let server_ack = |session: &mut Session, serial| {
        assert_eq!(
            session.host.ack.take(),
            Some((window.target.clone(), serial))
        );
    };

    // The client acknowledges A, then B, but never draws A.
    let a = resize((3, 2));
    session.exchange();
    assert_eq!(client_ack(&mut session), Some((a, (3, 2))));
    let b = resize((4, 3));
    session.exchange();
    server_ack(&mut session, a);
    assert_eq!(client_ack(&mut session), Some((b, (4, 3))));
    assert_eq!(serials(), (Some(a), Some(window.initial_serial)));
    assert_eq!(toplevel.current_state().size, Some((2, 2).into()));
    assert!(session.app.windows[window.index].releases.is_empty());

    // The ACK and commit for B reach the server before the client sees C.
    let c = resize((5, 4));
    let middle = session.map_size(&window, (4, 3));
    server_ack(&mut session, b);
    assert_eq!(client_ack(&mut session), Some((c, (5, 4))));
    assert_eq!(serials(), (Some(b), Some(b)));
    assert_eq!(toplevel.current_state().size, Some((4, 3).into()));
    assert_eq!(
        std::mem::take(&mut session.app.windows[window.index].releases),
        [initial.id()]
    );
    initial.destroy();

    // Acknowledging C alone must not replace B or release its storage.
    session.exchange();
    server_ack(&mut session, c);
    assert_eq!(serials(), (Some(c), Some(b)));
    assert_eq!(toplevel.current_state().size, Some((4, 3).into()));
    assert!(session.app.windows[window.index].releases.is_empty());

    let latest = session.map_size(&window, (5, 4));
    assert_eq!(serials(), (Some(c), Some(c)));
    assert_eq!(toplevel.current_state().size, Some((5, 4).into()));
    assert_eq!(
        std::mem::take(&mut session.app.windows[window.index].releases),
        [middle.id()]
    );
    middle.destroy();
    session.destroy(window, latest);
}
