//! Turns the surface's Linux evdev key codes into keys of the screens.

use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind};
use nagi_ui::interaction::KeyCode;

const BACKSPACE: u16 = 14;
const ENTER: u16 = 28;
const KEYPAD_ENTER: u16 = 96;
const DELETE: u16 = 111;
const LEFT_SHIFT: u16 = 42;
const RIGHT_SHIFT: u16 = 54;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Press {
    Text(char),
    Backspace,
    Delete,
    Navigation(KeyCode),
}

impl Press {
    pub(super) fn is_enter(self) -> bool {
        self == Self::Navigation(KeyCode::Enter)
    }
}

/// The held Shift keys and the focus they were pressed in.
#[derive(Debug, Default)]
pub(super) struct Keys {
    left_shift: bool,
    right_shift: bool,
    focus_generation: Option<u64>,
}

impl Keys {
    pub(super) fn closes(event: &SurfaceInputEvent) -> bool {
        matches!(
            event.kind,
            SurfaceInputKind::Key {
                code: 1,
                pressed: true
            }
        )
    }

    pub(super) fn activates(event: &SurfaceInputEvent) -> bool {
        matches!(
            event.kind,
            SurfaceInputKind::Key {
                code: ENTER | KEYPAD_ENTER,
                pressed: true
            }
        )
    }

    /// What a key press means. Releases, Shift, pointers and other keys give
    /// nothing.
    pub(super) fn press(&mut self, event: &SurfaceInputEvent) -> Option<Press> {
        let previous = self.focus_generation.replace(event.focus_generation);
        if previous != Some(event.focus_generation) {
            // A release may have been lost while the focus was elsewhere.
            (self.left_shift, self.right_shift) = (false, false);
        }
        let SurfaceInputKind::Key { code, pressed } = event.kind else {
            return None;
        };
        match code {
            LEFT_SHIFT => self.left_shift = pressed,
            RIGHT_SHIFT => self.right_shift = pressed,
            _ => {}
        }
        if !pressed {
            return None;
        }
        Some(match code {
            BACKSPACE => Press::Backspace,
            DELETE => Press::Delete,
            1 => Press::Navigation(KeyCode::Escape),
            15 => Press::Navigation(KeyCode::Tab),
            ENTER | KEYPAD_ENTER => Press::Navigation(KeyCode::Enter),
            102 => Press::Navigation(KeyCode::Home),
            103 => Press::Navigation(KeyCode::ArrowUp),
            105 => Press::Navigation(KeyCode::ArrowLeft),
            106 => Press::Navigation(KeyCode::ArrowRight),
            107 => Press::Navigation(KeyCode::End),
            108 => Press::Navigation(KeyCode::ArrowDown),
            _ => Press::Text(character(code, self.left_shift || self.right_shift)?),
        })
    }

    /// Whether the key does nothing but change typed text.
    pub(super) fn is_text(code: u16) -> bool {
        matches!(code, BACKSPACE | DELETE | LEFT_SHIFT | RIGHT_SHIFT)
            || character(code, false).is_some()
    }
}

/// The US layout, as in the other first-party apps.
fn character(code: u16, shift: bool) -> Option<char> {
    const ROWS: [(u16, &str, &str); 5] = [
        (2, "1234567890-=", "!@#$%^&*()_+"),
        (16, "qwertyuiop[]", "QWERTYUIOP{}"),
        (30, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
        (43, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
        (57, " ", " "),
    ];
    ROWS.iter().find_map(|(first, plain, shifted)| {
        let index = usize::from(code.checked_sub(*first)?);
        let row = if shift { shifted } else { plain };
        row.as_bytes().get(index).map(|&byte| char::from(byte))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: u16, pressed: bool, focus_generation: u64) -> SurfaceInputEvent {
        SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation,
            sequence: 1,
            kind: SurfaceInputKind::Key { code, pressed },
        }
    }

    #[test]
    fn every_printable_ascii_character_has_one_key() {
        let mut typed: Vec<_> = (0..=255)
            .filter(|code| *code != 57)
            .flat_map(|code| [character(code, false), character(code, true)])
            .flatten()
            .collect();
        typed.sort_unstable();
        let printable: Vec<_> = ('!'..='~').collect();
        assert_eq!(typed, printable);
        assert_eq!(character(57, false), Some(' '));
        // Codes from linux/input-event-codes.h: KEY_GRAVE, KEY_BACKSLASH, KEY_SLASH.
        for (code, expected) in [(41, '`'), (43, '\\'), (53, '/')] {
            assert_eq!(character(code, false), Some(expected));
        }
    }

    #[test]
    fn shift_ends_with_its_release_or_with_the_focus() {
        let mut keys = Keys::default();
        assert_eq!(keys.press(&key(LEFT_SHIFT, true, 1)), None);
        assert_eq!(keys.press(&key(30, true, 1)), Some(Press::Text('A')));
        assert_eq!(keys.press(&key(30, false, 1)), None);
        assert_eq!(keys.press(&key(LEFT_SHIFT, false, 1)), None);
        assert_eq!(keys.press(&key(30, true, 1)), Some(Press::Text('a')));
        keys.press(&key(RIGHT_SHIFT, true, 1));
        assert_eq!(keys.press(&key(30, true, 2)), Some(Press::Text('a')));
    }
}
