//! Physical key codes from the NIPC v1 surface (Linux input codes, US layout)
//! to Terminal keys (design §4.3). Only printable ASCII is produced until the
//! shared input method path exists (D-6). Caps Lock and Escape are not used.

use crate::Key;

const LEFT_SHIFT: u16 = 42;
const RIGHT_SHIFT: u16 = 54;
const LEFT_CTRL: u16 = 29;
const RIGHT_CTRL: u16 = 97;

/// `(code, plain, shifted)` for the US layout's printable keys.
const PRINTABLE: &[(u16, char, char)] = &[
    (2, '1', '!'),
    (3, '2', '@'),
    (4, '3', '#'),
    (5, '4', '$'),
    (6, '5', '%'),
    (7, '6', '^'),
    (8, '7', '&'),
    (9, '8', '*'),
    (10, '9', '('),
    (11, '0', ')'),
    (12, '-', '_'),
    (13, '=', '+'),
    (26, '[', '{'),
    (27, ']', '}'),
    (39, ';', ':'),
    (40, '\'', '"'),
    (41, '`', '~'),
    (43, '\\', '|'),
    (51, ',', '<'),
    (52, '.', '>'),
    (53, '/', '?'),
    (57, ' ', ' '),
];

/// Letter keys in code order, row by row.
const LETTER_ROWS: [(u16, &str); 3] = [(16, "qwertyuiop"), (30, "asdfghjkl"), (44, "zxcvbnm")];

#[derive(Debug, Default)]
pub struct KeyMapper {
    shift: [bool; 2],
    ctrl: [bool; 2],
}

impl KeyMapper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets held Shift and Ctrl keys. Call it when input comes back after a
    /// pause, such as a screen lock, since their releases may have been missed.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Applies one key event. Releases only update Shift and Ctrl.
    pub fn handle(&mut self, code: u16, pressed: bool) -> Option<Key> {
        match code {
            LEFT_SHIFT => self.shift[0] = pressed,
            RIGHT_SHIFT => self.shift[1] = pressed,
            LEFT_CTRL => self.ctrl[0] = pressed,
            RIGHT_CTRL => self.ctrl[1] = pressed,
            _ if pressed => return self.key(code),
            _ => {}
        }
        None
    }

    fn key(&self, code: u16) -> Option<Key> {
        let shift = self.shift.contains(&true);
        let letter = letter(code);
        if self.ctrl.contains(&true) {
            return match letter {
                Some('c') => Some(Key::CtrlC),
                Some('l') => Some(Key::CtrlL),
                _ => None,
            };
        }
        Some(match code {
            28 | 96 => Key::Enter,
            14 => Key::Backspace,
            103 => Key::Up,
            108 => Key::Down,
            105 => Key::Left,
            106 => Key::Right,
            104 => Key::PageUp,
            109 => Key::PageDown,
            _ => {
                if let Some(ch) = letter {
                    return Some(Key::Char(if shift { ch.to_ascii_uppercase() } else { ch }));
                }
                let (_, plain, shifted) = PRINTABLE.iter().find(|(c, _, _)| *c == code)?;
                Key::Char(if shift { *shifted } else { *plain })
            }
        })
    }
}

fn letter(code: u16) -> Option<char> {
    LETTER_ROWS.iter().find_map(|(start, letters)| {
        let index = usize::from(code.checked_sub(*start)?);
        letters.chars().nth(index)
    })
}
