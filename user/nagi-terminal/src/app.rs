//! The app loop between the surface and Terminal (design §4.1). It draws a
//! frame, then turns each key press into a Terminal key and draws again. The
//! connection itself (the NIPC v1 `SurfaceClient` on the stream PID 1 hands
//! over) is attached by the product entry, which depends on the launch work
//! in design unit 3, so this loop takes plain functions.

use crate::keys::KeyMapper;
use crate::screen::Screen;
use crate::{State, Terminal};

/// A surface input event, reduced to what Terminal uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    Key {
        code: u16,
        pressed: bool,
    },
    /// Pointer motion and buttons; every action is reachable without one.
    Pointer,
    /// The surface now has this pixel size.
    Resized {
        width: u16,
        height: u16,
    },
    /// Input reaches Terminal again after a pause, such as a screen lock or
    /// lost focus. Key releases may have been missed meanwhile.
    FocusReturned,
}

/// Why the loop stopped. Only `Exited` is a normal end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    Exited {
        code: i32,
    },
    /// The surface closed input, for example on logout or revocation.
    InputClosed,
    InputFailed,
    FrameFailed,
}

/// Draws, waits for input and applies it until Terminal exits or the surface
/// stops. A resize replaces `screen` and redraws at the new size.
pub fn run<P, N, PE, NE>(
    terminal: &mut Terminal,
    screen: &mut Screen,
    mut present: P,
    mut next: N,
) -> RunEnd
where
    P: FnMut(u16, u16, &[u8]) -> Result<(), PE>,
    N: FnMut() -> Result<Option<InputEvent>, NE>,
{
    let mut keys = KeyMapper::new();
    screen.fit(terminal);
    loop {
        if let State::Exited { code } = terminal.state() {
            return RunEnd::Exited { code };
        }
        if present(screen.width(), screen.height(), &screen.render(terminal)).is_err() {
            return RunEnd::FrameFailed;
        }
        loop {
            match next() {
                Ok(Some(InputEvent::Key { code, pressed })) => {
                    if let Some(key) = keys.handle(code, pressed) {
                        terminal.handle_key(key);
                        break;
                    }
                }
                Ok(Some(InputEvent::Resized { width, height })) => {
                    *screen = Screen::new(width, height);
                    screen.fit(terminal);
                    break;
                }
                Ok(Some(InputEvent::FocusReturned)) => keys.reset(),
                Ok(Some(InputEvent::Pointer)) => {}
                Ok(None) => return RunEnd::InputClosed,
                Err(_) => return RunEnd::InputFailed,
            }
        }
    }
}
