//! Runs Terminal on the NIPC v1 Desktop surface (design §4.1, §5.1).
//!
//! The Desktop assigns the surface size once, so a product Terminal never
//! sees [`InputEvent::Resized`]. Focus is reported only through each input
//! event's focus generation: when it changes, focus left and came back while
//! key releases may have been lost, so [`InputEvent::FocusReturned`] comes
//! first. Pointer events change nothing. This entry has no Terminal workspace
//! yet, so workspace commands stay unavailable until PID 1 hands one over.

use crate::app::{self, InputEvent, RunEnd};
use crate::screen::Screen;
use crate::Terminal;
use nagi_desktop_surface_contract::{
    SurfaceClient, SurfaceClientError, SurfaceInputEvent, SurfaceInputKind,
};
use nagi_localization::Locale;
use std::collections::VecDeque;
use std::os::unix::net::UnixStream;

/// Terminal's app ID (design D-8).
pub const APP_IDENTIFIER: &[u8] = b"org.nagi.terminal";

/// Turns surface input into the app loop's events.
#[derive(Debug, Default)]
pub struct InputTranslator {
    focus_generation: Option<u64>,
}

impl InputTranslator {
    pub fn new() -> Self {
        Self::default()
    }

    /// One event, preceded by [`InputEvent::FocusReturned`] when the focus
    /// generation differs from the previous event's.
    pub fn translate(&mut self, event: &SurfaceInputEvent) -> Vec<InputEvent> {
        let mut events = Vec::with_capacity(2);
        let previous = self.focus_generation.replace(event.focus_generation);
        if previous.is_some_and(|previous| previous != event.focus_generation) {
            events.push(InputEvent::FocusReturned);
        }
        events.push(match event.kind {
            SurfaceInputKind::Key { code, pressed } => InputEvent::Key { code, pressed },
            SurfaceInputKind::PointerMotion { .. } | SurfaceInputKind::PointerButton { .. } => {
                InputEvent::Pointer
            }
        });
        events
    }
}

/// The process exit code for how the loop ended: the code `exit` gave, 0 when
/// the Desktop closed the surface (it ends the app, for example on logout),
/// and 1 for a failed frame or input.
pub fn exit_code(end: RunEnd) -> i32 {
    match end {
        RunEnd::Exited { code } => code,
        RunEnd::InputClosed => 0,
        RunEnd::InputFailed | RunEnd::FrameFailed => 1,
    }
}

/// Runs Terminal on `stream`, the Desktop surface stream from PID 1, until
/// the user exits or the surface stops. The frame uses the whole assigned
/// size, up to the contract's 1024×768.
pub fn run_surface(stream: UnixStream, locale: Locale) -> Result<RunEnd, SurfaceClientError> {
    let (client, ready) = SurfaceClient::from_inherited_stream(stream, APP_IDENTIFIER)?;
    let (mut frames, mut input, _cancel) = client.into_split()?;
    let mut screen = Screen::new(ready.max_width, ready.max_height);
    let mut terminal = Terminal::new(locale);
    let mut translator = InputTranslator::new();
    let mut queued = VecDeque::new();
    Ok(app::run(
        &mut terminal,
        &mut screen,
        |width, height, pixels| frames.present_frame(width, height, pixels).map(drop),
        || {
            if let Some(event) = queued.pop_front() {
                return Ok::<_, SurfaceClientError>(Some(event));
            }
            match input.receive_input_event()? {
                Some(event) => {
                    queued.extend(translator.translate(&event));
                    Ok(queued.pop_front())
                }
                None => Ok(None),
            }
        },
    ))
}
