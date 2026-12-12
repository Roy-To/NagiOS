use super::*;

#[derive(Debug, PartialEq)]
enum Notice {
    Enter(u32, Vec<u8>),
    Modifiers {
        serial: u32,
        depressed: u32,
        locked: u32,
    },
    Leave(u32),
}

impl Dispatch<wl_keyboard::WlKeyboard, mpsc::Sender<Notice>> for App {
    fn event(
        _: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        tx: &mpsc::Sender<Notice>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let notice = match event {
            wl_keyboard::Event::Enter { serial, keys, .. } => Notice::Enter(serial, keys),
            wl_keyboard::Event::Modifiers {
                serial,
                mods_depressed,
                mods_locked,
                ..
            } => Notice::Modifiers {
                serial,
                depressed: mods_depressed,
                locked: mods_locked,
            },
            wl_keyboard::Event::Leave { serial, .. } => Notice::Leave(serial),
            wl_keyboard::Event::Key { .. } => {
                panic!("a key transition outside focus was delivered")
            }
            _ => return,
        };
        tx.send(notice).unwrap();
    }
}

#[test]
fn refocusing_reports_lock_and_held_keys_changed_while_unfocused() {
    const CAPS_LOCK: u32 = 58;
    const A: u32 = 30;
    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let seat = session.app.clipboard.seat.as_ref().unwrap();
    let (tx, rx) = mpsc::channel::<Notice>();
    let keyboard = seat.get_keyboard(&session.queue.handle(), tx);
    session.exchange();
    let notices = || rx.try_iter().collect::<Vec<_>>();
    let check_enter = |session: &mut Session, serial, keys, locked| {
        session.focus(Some(&window), serial);
        assert_eq!(
            notices(),
            [
                Notice::Enter(serial, keys),
                Notice::Modifiers {
                    serial,
                    depressed: 0,
                    locked
                },
            ]
        );
    };
    check_enter(&mut session, 1, vec![], 0);

    // Both the lock toggle and the change in held keys happen in the gap
    // between leave and enter. Only their resulting state should be sent.
    for (serial, state, caps_on, keys) in [
        (3u32, KeyState::Pressed, true, A.to_ne_bytes().to_vec()),
        (10, KeyState::Released, false, vec![]),
    ] {
        session.focus(None, serial);
        assert_eq!(notices(), [Notice::Leave(serial)]);
        for (code, transition, when) in [
            (CAPS_LOCK, KeyState::Pressed, serial + 2),
            (CAPS_LOCK, KeyState::Released, serial + 3),
            (A, state, serial + 4),
        ] {
            session.keyboard.input(
                &mut session.host,
                Keycode::new(code + 8),
                transition,
                when.into(),
                when,
                |_, _, _| FilterResult::<()>::Forward,
            );
        }
        session.exchange();
        assert!(notices().is_empty());
        let mods = session.keyboard.modifier_state();
        assert_eq!(mods.caps_lock, caps_on);
        assert_eq!(mods.serialized.locked != 0, caps_on);
        check_enter(&mut session, serial + 5, keys, mods.serialized.locked);
    }

    session.focus(None, 17);
    keyboard.release();
    session.destroy(window, buffer);
}
