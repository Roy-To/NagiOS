//! Translate Linux evdev input into Calendar form and Agenda actions.

use nagi_abi::{InputEvent, INPUT_EVENT_KEY};
use nagi_ui::interaction::KeyCode;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CalendarKey {
    Navigation(KeyCode),
    Backspace,
    Delete,
    Text(char),
}

#[derive(Default)]
pub(crate) struct CalendarKeys;

impl CalendarKeys {
    pub(crate) fn translate(&mut self, event: InputEvent) -> Option<CalendarKey> {
        if event.event_type != INPUT_EVENT_KEY {
            return None;
        }
        if event.value != 1 {
            return None;
        }
        use CalendarKey::{Backspace, Delete, Navigation, Text};
        Some(match event.code {
            1 => Navigation(KeyCode::Escape),
            14 => Backspace,
            15 => Navigation(KeyCode::Tab),
            28 | 96 => Navigation(KeyCode::Enter),
            103 => Navigation(KeyCode::ArrowUp),
            105 => Navigation(KeyCode::ArrowLeft),
            106 => Navigation(KeyCode::ArrowRight),
            108 => Navigation(KeyCode::ArrowDown),
            111 => Delete,
            code => Text(char::from(libnagi::keyboard::key_alphanumeric(code)?)),
        })
    }
}
