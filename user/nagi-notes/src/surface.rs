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

use std::io::{Read, Write};

use nagi_desktop_surface_contract::{
    SurfaceClient, SurfaceClientConfig, SurfaceClientError, SurfaceInputEvent, SurfaceReady,
    MAX_FRAME_BYTES, MAX_SURFACE_HEIGHT, MAX_SURFACE_WIDTH,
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
}

/// App-side transport adapter. Construct it inside the Notes child with the
/// C3-created inherited stream and its route configuration. C1 Session and C3
/// process identity/generation remain server-side; `SurfaceReady` values are
/// routing metadata, not credentials.
pub struct NotesSurfaceAdapter<S> {
    client: SurfaceClient<S>,
    ready: Option<SurfaceReady>,
    closed: bool,
}

impl<S: Read + Write> NotesSurfaceAdapter<S> {
    /// Reject a route configured for a development or different app identity.
    pub fn new(stream: S, config: SurfaceClientConfig) -> Result<Self, NotesSurfaceError> {
        if !is_product_notes_app_id(config.app_id.0) {
            return Err(NotesSurfaceError::ProductAppIdMismatch);
        }
        Ok(Self {
            client: SurfaceClient::new(stream, config),
            ready: None,
            closed: false,
        })
    }

    /// Receive the server-assigned surface route before presenting any frame.
    pub fn initialize(&mut self) -> Result<SurfaceReady, NotesSurfaceError> {
        self.ensure_open()?;
        match self.client.initialize() {
            Ok(ready) => {
                self.ready = Some(ready);
                Ok(ready)
            }
            Err(error) => {
                self.closed = true;
                Err(NotesSurfaceError::Contract(error))
            }
        }
    }

    /// Present one bounded RGBA8 frame produced by the app's rendering layer.
    pub fn present_frame(&mut self, frame: NotesRgbaFrame<'_>) -> Result<u64, NotesSurfaceError> {
        self.ensure_open()?;
        let ready = self.ready.ok_or(NotesSurfaceError::NotInitialized)?;
        frame.validate_for(ready)?;
        match self
            .client
            .present_frame(frame.width, frame.height, frame.pixels)
        {
            Ok(frame_id) => Ok(frame_id),
            Err(error) => {
                // The client may have written part of a frame before the
                // transport failed. Do not retry on an uncertain stream.
                self.closed = true;
                Err(NotesSurfaceError::Contract(error))
            }
        }
    }

    /// Receive the focused physical event unchanged. The Desktop routes only
    /// ordinary input to the focused lease; secret text remains on C1's path.
    /// EOF or any contract/transport error makes this adapter terminal.
    pub fn receive_input_event(&mut self) -> Result<Option<SurfaceInputEvent>, NotesSurfaceError> {
        self.ensure_open()?;
        if self.ready.is_none() {
            return Err(NotesSurfaceError::NotInitialized);
        }
        match self.client.receive_input_event() {
            Ok(Some(event)) => Ok(Some(event)),
            Ok(None) => {
                self.closed = true;
                Ok(None)
            }
            Err(error) => {
                self.closed = true;
                Err(NotesSurfaceError::Contract(error))
            }
        }
    }

    pub fn surface_ready(&self) -> Option<SurfaceReady> {
        self.ready
    }

    fn ensure_open(&self) -> Result<(), NotesSurfaceError> {
        if self.closed {
            Err(NotesSurfaceError::Closed)
        } else {
            Ok(())
        }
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
}
