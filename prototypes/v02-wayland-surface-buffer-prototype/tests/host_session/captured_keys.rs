//! A keyboard resource bound before focus follows the forwarded key state.
use super::{connect, App, FilterResult, KeyState, Keycode};
use std::sync::mpsc;
use wayland_client::{protocol::wl_keyboard, Connection, Dispatch, QueueHandle};

#[derive(Debug, PartialEq)]
enum Input {
    Enter(Vec<u8>),
    Key(u32, wl_keyboard::KeyState),
}

impl Dispatch<wl_keyboard::WlKeyboard, mpsc::Sender<Input>> for App {
    fn event(
        _: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        tx: &mpsc::Sender<Input>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { keys, .. } => tx.send(Input::Enter(keys)).unwrap(),
            wl_keyboard::Event::Key { key, state, .. } => {
                tx.send(Input::Key(key, state.into_result().unwrap()))
                    .unwrap();
            }
            _ => {}
        }
    }
}

#[test]
fn intercepted_keys_stay_out_of_key_events_and_focus_transfers() {
    let mut session = connect();
    let first = session.open();
    let a = session.map(&first);
    let second = session.open();
    let b = session.map(&second);

    let (tx, rx) = mpsc::channel::<Input>();
    let seat = session.app.clipboard.seat.as_ref().unwrap();
    let keyboard = seat.get_keyboard(&session.queue.handle(), tx);
    session.exchange();
    session.focus(Some(&first), 1);

    // Hold one forwarded and one intercepted key together across a focus change.
    for (serial, state) in [(3u32, KeyState::Pressed), (7, KeyState::Released)] {
        for (key, serial) in [(30, serial), (31, serial + 1)] {
            let result = session.keyboard.input(
                &mut session.host,
                Keycode::new(key + 8),
                state,
                serial.into(),
                serial,
                |_, _, _| {
                    if key == 31 {
                        FilterResult::Intercept(())
                    } else {
                        FilterResult::Forward
                    }
                },
            );
            assert_eq!(result, (key == 31).then_some(()));
        }
        if state == KeyState::Pressed {
            session.focus(Some(&second), 5);
        }
    }
    session.focus(Some(&first), 9);
    assert_eq!(
        rx.try_iter().collect::<Vec<_>>(),
        [
            Input::Enter(vec![]),
            Input::Key(30, wl_keyboard::KeyState::Pressed),
            Input::Enter(30u32.to_ne_bytes().to_vec()),
            Input::Key(30, wl_keyboard::KeyState::Released),
            Input::Enter(vec![]),
        ]
    );
    session.focus(None, 11);
    keyboard.release();
    session.destroy(first, a);
    session.destroy(second, b);
}
