//! Shared conversion from Login physical key codes to ASCII.

/// US-layout physical key code to the character accepted by Login.
///
/// This preserves Login's existing lowercase letters, digits, and hyphen.
pub const fn key_char(code: u16) -> Option<u8> {
    const LETTERS: [(u16, u8); 26] = [
        (16, b'q'),
        (17, b'w'),
        (18, b'e'),
        (19, b'r'),
        (20, b't'),
        (21, b'y'),
        (22, b'u'),
        (23, b'i'),
        (24, b'o'),
        (25, b'p'),
        (30, b'a'),
        (31, b's'),
        (32, b'd'),
        (33, b'f'),
        (34, b'g'),
        (35, b'h'),
        (36, b'j'),
        (37, b'k'),
        (38, b'l'),
        (44, b'z'),
        (45, b'x'),
        (46, b'c'),
        (47, b'v'),
        (48, b'b'),
        (49, b'n'),
        (50, b'm'),
    ];
    match code {
        2..=10 => Some(b'1' + (code - 2) as u8),
        11 => Some(b'0'),
        12 => Some(b'-'),
        _ => {
            let mut index = 0;
            while index < LETTERS.len() {
                if LETTERS[index].0 == code {
                    return Some(LETTERS[index].1);
                }
                index += 1;
            }
            None
        }
    }
}

/// Return only lowercase ASCII letters and digits from Login's key table.
///
/// Calendar and Notes use this app-input subset; the event wire continues to
/// carry the original physical key code.
pub const fn key_alphanumeric(code: u16) -> Option<u8> {
    match key_char(code) {
        Some(byte) => {
            if (byte >= b'a' && byte <= b'z') || (byte >= b'0' && byte <= b'9') {
                Some(byte)
            } else {
                None
            }
        }
        None => None,
    }
}
