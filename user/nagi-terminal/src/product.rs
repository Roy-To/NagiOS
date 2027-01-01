//! Runs Terminal on the NIPC v1 Desktop surface (design §4.1, §5.1).
//!
//! The Desktop assigns the surface size once, so a product Terminal never
//! sees [`InputEvent::Resized`]. Focus is reported only through each input
//! event's focus generation: when it changes, focus left and came back while
//! key releases may have been lost, so [`InputEvent::FocusReturned`] comes
//! first. Pointer events change nothing.
//!
//! PID 1 hands Terminal its own storage area as `/data` inside the app's root
//! (design §3.2 of `docs/architecture/terminal-0.2-launch-design.md`). The
//! entry opens it as the workspace. When it cannot, Terminal still starts,
//! shows the reason on screen, and workspace commands say they are
//! unavailable instead of pretending to work. No host path is ever shown.

use crate::app::{self, InputEvent, RunEnd};
use crate::screen::Screen;
use crate::workspace::DirWorkspace;
use crate::Terminal;
use nagi_desktop_surface_contract::{
    SurfaceClient, SurfaceClientError, SurfaceInputEvent, SurfaceInputKind,
};
use nagi_localization::Locale;
use std::collections::VecDeque;
use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::path::Path;

/// Terminal's app ID (design D-8).
pub const APP_IDENTIFIER: &[u8] = b"org.nagi.terminal";

/// Where Terminal's storage area appears inside the app's root. PID 1 mounts
/// the area there for apps started with an application storage policy, as
/// for Settings, so the place is fixed and not passed as an argument.
pub const WORKSPACE_ROOT: &str = "/data";

/// Why the storage area could not be opened as the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceUnavailable {
    /// Nothing is at the storage area's place.
    Missing,
    /// Something other than a folder is there.
    NotADirectory,
    /// A link is there; links are never followed.
    Link,
    /// A folder is there, but it cannot be read.
    Unreadable,
}

impl WorkspaceUnavailable {
    /// The message key shown on screen. The messages name no host path.
    pub fn message_key(self) -> &'static str {
        match self {
            Self::Missing => "terminal.storage.missing",
            Self::NotADirectory => "terminal.storage.not_a_directory",
            Self::Link => "terminal.storage.link",
            Self::Unreadable => "terminal.storage.unreadable",
        }
    }
}

/// Opens `root` as Terminal's workspace when it is a readable folder that is
/// not a link.
pub fn open_workspace(root: &Path) -> Result<DirWorkspace, WorkspaceUnavailable> {
    let meta = match std::fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(WorkspaceUnavailable::Missing)
        }
        Err(_) => return Err(WorkspaceUnavailable::Unreadable),
    };
    if meta.file_type().is_symlink() {
        return Err(WorkspaceUnavailable::Link);
    }
    if !meta.is_dir() {
        return Err(WorkspaceUnavailable::NotADirectory);
    }
    std::fs::read_dir(root).map_err(|_| WorkspaceUnavailable::Unreadable)?;
    Ok(DirWorkspace::new(root.to_path_buf()))
}

/// A Terminal whose workspace is the folder at `root`. When it cannot be
/// opened, the Terminal has no workspace and its first line is the reason,
/// shown as an error, so the user sees why `ls` and the other workspace
/// commands are unavailable (design Q2, option b).
pub fn start_terminal(locale: Locale, root: &Path) -> Terminal {
    match open_workspace(root) {
        Ok(workspace) => Terminal::with_workspace(locale, Box::new(workspace)),
        Err(reason) => {
            let mut terminal = Terminal::new(locale);
            terminal.error(crate::messages::text(locale, reason.message_key()));
            terminal
        }
    }
}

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
            SurfaceInputKind::PointerMotion { .. }
            | SurfaceInputKind::PointerButton { .. }
            | SurfaceInputKind::PointerWheel { .. } => InputEvent::Pointer,
        });
        events
    }
}

/// The process exit code for how the loop ended: the code `exit` gave, 0 when
/// PID 1 closed the surface (for example when the session is revoked while
/// Terminal is open; logout happens only from the Desktop, after Terminal has
/// closed), and 1 for a failed frame or input.
pub fn exit_code(end: RunEnd) -> i32 {
    match end {
        RunEnd::Exited { code } => code,
        RunEnd::InputClosed => 0,
        RunEnd::InputFailed | RunEnd::FrameFailed => 1,
    }
}

/// Runs Terminal on `stream`, the Desktop surface stream from PID 1, with
/// the storage area at [`WORKSPACE_ROOT`] as its workspace, until the user
/// exits or the surface stops. The frame uses the whole assigned size, up to
/// the contract's 1024×768.
pub fn run_surface(stream: UnixStream, locale: Locale) -> Result<RunEnd, SurfaceClientError> {
    run_surface_with_workspace(stream, locale, Path::new(WORKSPACE_ROOT))
}

/// [`run_surface`] with the workspace at `root`. The product always uses
/// [`WORKSPACE_ROOT`]; tests give a temporary folder.
pub fn run_surface_with_workspace(
    stream: UnixStream,
    locale: Locale,
    root: &Path,
) -> Result<RunEnd, SurfaceClientError> {
    let (client, ready) = SurfaceClient::from_inherited_stream(stream, APP_IDENTIFIER)?;
    let (mut frames, mut input, _cancel) = client.into_split()?;
    let mut screen = Screen::for_surface(ready.max_width, ready.max_height);
    let mut terminal = start_terminal(locale, root);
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
