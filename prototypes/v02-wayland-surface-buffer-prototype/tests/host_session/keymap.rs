//! Inspect what a keyboard resource receives before any window has focus.
use super::{connect, App, Keycode, XkbConfig};
use smithay::input::keyboard::xkb;
use std::{fs::File, os::unix::fs::FileExt, sync::mpsc};
use wayland_client::{
    protocol::wl_keyboard::{Event, KeymapFormat, WlKeyboard},
    Connection, Dispatch, QueueHandle,
};

#[derive(Debug, PartialEq)]
enum Setting {
    Keymap(String),
    Repeat { rate: i32, delay: i32 },
}

impl Dispatch<WlKeyboard, mpsc::Sender<Setting>> for App {
    fn event(
        _: &mut Self,
        _: &WlKeyboard,
        event: Event,
        tx: &mpsc::Sender<Setting>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let setting = match event {
            Event::Keymap { format, fd, size } => {
                assert_eq!(format.into_result().unwrap(), KeymapFormat::XkbV1);
                // The sender may have left the shared file offset at EOF.
                let mut bytes = vec![0; size as usize];
                File::from(fd).read_exact_at(&mut bytes, 0).unwrap();
                if bytes.last() == Some(&0) {
                    bytes.pop();
                }
                let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
                let map = xkb::Keymap::new_from_string(
                    &context,
                    String::from_utf8(bytes).unwrap(),
                    xkb::KEYMAP_FORMAT_TEXT_V1,
                    xkb::KEYMAP_COMPILE_NO_FLAGS,
                )
                .expect("invalid wl_keyboard keymap");
                // Decode the physical Q key (evdev 16) using the received map.
                Setting::Keymap(xkb::State::new(&map).key_get_utf8(Keycode::new(16 + 8)))
            }
            Event::RepeatInfo { rate, delay } => Setting::Repeat { rate, delay },
            event => panic!("unexpected event before focus: {event:?}"),
        };
        tx.send(setting).unwrap();
    }
}

#[test]
fn keymap_and_repeat_changes_reach_existing_and_late_keyboards() {
    use Setting::{Keymap, Repeat};

    const INITIAL: Setting = Repeat {
        rate: 25,
        delay: 200,
    };
    const DISABLED: Setting = Repeat {
        rate: 0,
        delay: 300,
    };

    let mut session = connect();
    session.exchange(); // Dispatch seat capabilities before requesting keyboards.
    let seat = session.app.clipboard.seat.clone().unwrap();
    let q = session.queue.handle();
    let (tx, early) = mpsc::channel::<Setting>();
    let first = seat.get_keyboard(&q, tx);
    session.exchange();
    assert_eq!(
        early.try_iter().collect::<Vec<_>>(),
        [Keymap("q".into()), INITIAL]
    );

    session.keyboard.change_repeat_info(0, 300);
    session
        .keyboard
        .set_xkb_config(
            &mut session.host,
            XkbConfig {
                layout: "us",
                variant: "dvorak",
                ..Default::default()
            },
        )
        .unwrap();
    session.exchange();
    assert_eq!(
        early.try_iter().collect::<Vec<_>>(),
        [DISABLED, Keymap("'".into())]
    );

    let (tx, late) = mpsc::channel::<Setting>();
    let second = seat.get_keyboard(&q, tx);
    session.exchange();
    assert_eq!(
        late.try_iter().collect::<Vec<_>>(),
        [Keymap("'".into()), DISABLED]
    );
    assert_eq!(early.try_recv(), Err(mpsc::TryRecvError::Empty));
    first.release();
    second.release();
    session.exchange();
}
