//! Notes-side adapter for the Desktop-owned surface channel.
//!
//! The Desktop/C2 contract owns focus, Session and C3 process binding, surface
//! generations, and revocation. This module accepts only the inherited client
//! configuration and the server-assigned route; it never supplies authority
//! claims. It transports already-rendered RGBA8 frames and preserves physical
//! key/pointer events for Notes' input owner. It does not turn physical key
//! codes into Unicode text or implement IME composition; those shared input
//! paths are not part of the current C2 surface contract.
//!
//! This transport boundary does not add a Notes pixel rasterizer or connect a
//! product process launcher. Those producers/callers remain separate work.

use std::{
    io,
    os::unix::net::UnixStream,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use nagi_desktop_surface_contract::{
    SurfaceClient, SurfaceClientConfig, SurfaceClientError, SurfaceFrameWriter, SurfaceInputCancel,
    SurfaceInputEvent, SurfaceInputReceiver, SurfaceReady, MAX_FRAME_BYTES, MAX_SURFACE_HEIGHT,
    MAX_SURFACE_WIDTH,
};
use nagi_model::AppId;

/// Product Notes package identity. `APP_ID` remains the development Notes ID.
pub const PRODUCT_NOTES_APP_ID: AppId = AppId::from_identifier(b"org.nagi.notes");

fn is_product_notes_app_id(app_id: u64) -> bool {
    app_id == PRODUCT_NOTES_APP_ID.0
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NotesRgbaFrame<'a> {
    pub width: u16,
    pub height: u16,
    /// Tight RGBA8 pixels, four bytes per pixel, in row-major order.
    pub pixels: &'a [u8],
}

impl NotesRgbaFrame<'_> {
    fn validate_for(self, ready: SurfaceReady) -> Result<(), NotesSurfaceError> {
        if self.width == 0
            || self.height == 0
            || self.width > ready.max_width
            || self.height > ready.max_height
            || self.width > MAX_SURFACE_WIDTH
            || self.height > MAX_SURFACE_HEIGHT
        {
            return Err(NotesSurfaceError::FrameDimensions);
        }
        let expected = usize::from(self.width)
            .checked_mul(usize::from(self.height))
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|bytes| *bytes <= MAX_FRAME_BYTES)
            .ok_or(NotesSurfaceError::FrameDimensions)?;
        if self.pixels.len() != expected {
            return Err(NotesSurfaceError::FrameByteLength {
                expected,
                actual: self.pixels.len(),
            });
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum NotesSurfaceError {
    ProductAppIdMismatch,
    NotInitialized,
    Closed,
    FrameDimensions,
    FrameByteLength { expected: usize, actual: usize },
    Contract(SurfaceClientError),
    Cancel(io::Error),
}

#[derive(Clone, Debug, Default)]
struct SurfaceChannelState(Arc<AtomicBool>);

impl SurfaceChannelState {
    fn ensure_open(&self) -> Result<(), NotesSurfaceError> {
        if self.0.load(Ordering::Acquire) {
            Err(NotesSurfaceError::Closed)
        } else {
            Ok(())
        }
    }

    fn close(&self) {
        self.0.store(true, Ordering::Release);
    }
}

/// App-side transport adapter. Construct it inside the Notes child with the
/// C3-created inherited stream and its route configuration. C1 Session and C3
/// process identity/generation remain server-side; `SurfaceReady` values are
/// routing metadata, not credentials.
pub struct NotesSurfaceAdapter {
    client: Option<SurfaceClient<UnixStream>>,
    ready: Option<SurfaceReady>,
    channel: SurfaceChannelState,
}

impl NotesSurfaceAdapter {
    /// Reject a route configured for a development or different app identity.
    pub fn new(stream: UnixStream, config: SurfaceClientConfig) -> Result<Self, NotesSurfaceError> {
        if !is_product_notes_app_id(config.app_id.0) {
            return Err(NotesSurfaceError::ProductAppIdMismatch);
        }
        Ok(Self {
            client: Some(SurfaceClient::new(stream, config)),
            ready: None,
            channel: SurfaceChannelState::default(),
        })
    }

    /// Receive the server-assigned surface route before presenting any frame.
    pub fn initialize(&mut self) -> Result<SurfaceReady, NotesSurfaceError> {
        self.channel.ensure_open()?;
        let client = self.client.as_mut().ok_or(NotesSurfaceError::Closed)?;
        match client.initialize() {
            Ok(ready) => {
                self.ready = Some(ready);
                Ok(ready)
            }
            Err(error) => {
                self.channel.close();
                Err(NotesSurfaceError::Contract(error))
            }
        }
    }

    /// Split the initialized stream so the blocking input reader can run on a
    /// dedicated task while the app loop keeps its existing Session checks.
    pub fn into_split(
        self,
    ) -> Result<
        (
            NotesSurfaceFrameWriter,
            NotesSurfaceInputReceiver,
            NotesSurfaceCancel,
        ),
        NotesSurfaceError,
    > {
        self.channel.ensure_open()?;
        let ready = self.ready.ok_or(NotesSurfaceError::NotInitialized)?;
        let client = self.client.ok_or(NotesSurfaceError::Closed)?;
        let (frames, input, cancel) = client.into_split().map_err(NotesSurfaceError::Contract)?;
        Ok((
            NotesSurfaceFrameWriter {
                frames,
                ready,
                channel: self.channel.clone(),
            },
            NotesSurfaceInputReceiver {
                input,
                channel: self.channel.clone(),
            },
            NotesSurfaceCancel {
                cancel,
                channel: self.channel,
            },
        ))
    }

    pub fn surface_ready(&self) -> Option<SurfaceReady> {
        self.ready
    }
}

/// App-side writer for bounded RGBA8 frames.
pub struct NotesSurfaceFrameWriter {
    frames: SurfaceFrameWriter,
    ready: SurfaceReady,
    channel: SurfaceChannelState,
}

impl NotesSurfaceFrameWriter {
    /// Present a frame produced by Notes' rendering layer.
    pub fn present_frame(&mut self, frame: NotesRgbaFrame<'_>) -> Result<u64, NotesSurfaceError> {
        self.channel.ensure_open()?;
        frame.validate_for(self.ready)?;
        match self
            .frames
            .present_frame(frame.width, frame.height, frame.pixels)
        {
            Ok(frame_id) => Ok(frame_id),
            Err(error) => {
                // The C2 split client poisons and shuts down both halves.
                self.channel.close();
                Err(NotesSurfaceError::Contract(error))
            }
        }
    }
}

/// Blocking physical-input receiver. Run it on a dedicated reader task.
pub struct NotesSurfaceInputReceiver {
    input: SurfaceInputReceiver,
    channel: SurfaceChannelState,
}

impl NotesSurfaceInputReceiver {
    /// Receive the focused physical event unchanged. Secret text remains on
    /// C1's path. EOF or any contract/transport error makes the channel terminal.
    pub fn receive_input_event(&mut self) -> Result<Option<SurfaceInputEvent>, NotesSurfaceError> {
        self.channel.ensure_open()?;
        match self.input.receive_input_event() {
            Ok(Some(event)) => {
                // Drop a concurrently received event if cancellation won the race.
                self.channel.ensure_open()?;
                Ok(Some(event))
            }
            Ok(None) => {
                self.channel.close();
                Ok(None)
            }
            Err(error) => {
                // The C2 split client poisons and shuts down both halves.
                self.channel.close();
                Err(NotesSurfaceError::Contract(error))
            }
        }
    }
}

/// Cancels the shared stream and wakes a blocked input reader on revocation.
pub struct NotesSurfaceCancel {
    cancel: SurfaceInputCancel,
    channel: SurfaceChannelState,
}

impl NotesSurfaceCancel {
    /// Mark this adapter terminal before shutting down both local stream sides.
    pub fn cancel(&self) -> Result<(), NotesSurfaceError> {
        self.channel.close();
        self.cancel.cancel().map_err(NotesSurfaceError::Cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> SurfaceReady {
        SurfaceReady {
            surface_id: 1,
            surface_generation: 3,
            max_width: 800,
            max_height: 600,
        }
    }

    #[test]
    fn notes_frames_require_exact_rgba8_length_and_server_bounds() {
        let pixels = [0u8; 16];
        assert!(matches!(
            NotesRgbaFrame {
                width: 2,
                height: 2,
                pixels: &pixels,
            }
            .validate_for(ready()),
            Ok(())
        ));
        assert!(matches!(
            NotesRgbaFrame {
                width: 2,
                height: 2,
                pixels: &pixels[..15],
            }
            .validate_for(ready()),
            Err(NotesSurfaceError::FrameByteLength {
                expected: 16,
                actual: 15
            })
        ));
        assert!(matches!(
            NotesRgbaFrame {
                width: 801,
                height: 1,
                pixels: &[],
            }
            .validate_for(ready()),
            Err(NotesSurfaceError::FrameDimensions)
        ));
        assert!(matches!(
            NotesRgbaFrame {
                width: 0,
                height: 1,
                pixels: &[],
            }
            .validate_for(ready()),
            Err(NotesSurfaceError::FrameDimensions)
        ));
    }

    #[test]
    fn maximum_surface_frame_stays_within_contract_byte_budget() {
        let bytes = vec![0u8; MAX_FRAME_BYTES];
        let frame = NotesRgbaFrame {
            width: MAX_SURFACE_WIDTH,
            height: MAX_SURFACE_HEIGHT,
            pixels: &bytes,
        };
        assert!(matches!(
            frame.validate_for(SurfaceReady {
                max_width: MAX_SURFACE_WIDTH,
                max_height: MAX_SURFACE_HEIGHT,
                ..ready()
            }),
            Ok(())
        ));
    }

    #[test]
    fn adapter_accepts_only_the_product_notes_route_identity() {
        assert!(is_product_notes_app_id(
            AppId::from_identifier(b"org.nagi.notes").0
        ));
        assert!(!is_product_notes_app_id(
            AppId::from_identifier(b"com.nagi.notes").0
        ));
    }

    #[test]
    fn channel_close_is_shared_by_frame_reader_and_cancel_handles() {
        let frames = SurfaceChannelState::default();
        let reader = frames.clone();
        let cancel = reader.clone();

        cancel.close();

        assert!(matches!(
            frames.ensure_open(),
            Err(NotesSurfaceError::Closed)
        ));
        assert!(matches!(
            reader.ensure_open(),
            Err(NotesSurfaceError::Closed)
        ));
        assert!(matches!(
            cancel.ensure_open(),
            Err(NotesSurfaceError::Closed)
        ));
    }
}
