//! Notes-side adapter for the Desktop-owned surface channel.
//!
//! The Desktop/C2 contract owns focus, Session and C3 process binding, surface
//! generations, and revocation. This module uses the C3-inherited stream
//! and the server-assigned route; it never supplies authority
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
    SurfaceInputContext, SurfaceInputEvent, SurfaceInputReceiver, SurfaceReady, MAX_FRAME_BYTES,
    MAX_SURFACE_HEIGHT, MAX_SURFACE_WIDTH,
};
use nagi_model::AppId;

const PRODUCT_NOTES_IDENTIFIER: &[u8] = b"org.nagi.notes";

/// Product Notes package identity. `APP_ID` remains the development Notes ID.
pub const PRODUCT_NOTES_APP_ID: AppId = AppId::from_identifier(PRODUCT_NOTES_IDENTIFIER);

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

    fn close(&self) -> bool {
        !self.0.swap(true, Ordering::AcqRel)
    }

    fn contract_failure(&self, error: SurfaceClientError) -> NotesSurfaceError {
        if self.close() {
            NotesSurfaceError::Contract(error)
        } else {
            NotesSurfaceError::Closed
        }
    }

    fn value_if_open<T>(&self, value: T) -> Result<T, NotesSurfaceError> {
        self.ensure_open()?;
        Ok(value)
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

    /// Read the first assignment on the C3-inherited product Notes stream.
    pub fn from_inherited_stream(stream: UnixStream) -> Result<Self, NotesSurfaceError> {
        let (client, ready) =
            SurfaceClient::from_inherited_stream(stream, PRODUCT_NOTES_IDENTIFIER)
                .map_err(NotesSurfaceError::Contract)?;
        Ok(Self {
            client: Some(client),
            ready: Some(ready),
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
            Err(error) => Err(self.channel.contract_failure(error)),
        }
    }

    pub(crate) fn negotiate_launched_pointer_wheel(&mut self) -> Result<(), NotesSurfaceError> {
        self.channel.ensure_open()?;
        let client = self.client.as_mut().ok_or(NotesSurfaceError::Closed)?;
        client
            .negotiate_launched_pointer_wheel()
            .map_err(|error| self.channel.contract_failure(error))
    }

    pub(crate) fn negotiate_launched_input_context(&mut self) -> Result<bool, NotesSurfaceError> {
        self.channel.ensure_open()?;
        let client = self.client.as_mut().ok_or(NotesSurfaceError::Closed)?;
        client
            .negotiate_launched_input_context()
            .map_err(|error| self.channel.contract_failure(error))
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
        self.present_frame_with_after_write(frame, || {})
    }

    fn present_frame_with_after_write(
        &mut self,
        frame: NotesRgbaFrame<'_>,
        after_write: impl FnOnce(),
    ) -> Result<u64, NotesSurfaceError> {
        self.channel.ensure_open()?;
        frame.validate_for(self.ready)?;
        let result = self
            .frames
            .present_frame(frame.width, frame.height, frame.pixels);
        after_write();
        match result {
            Ok(frame_id) => self.channel.value_if_open(frame_id),
            Err(error) => {
                // The C2 split client poisons and shuts down both halves.
                Err(self.channel.contract_failure(error))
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
        self.receive_input_event_with_after_read(|| {})
    }

    pub fn receive_input_context(
        &mut self,
    ) -> Result<Option<SurfaceInputContext>, NotesSurfaceError> {
        self.channel.ensure_open()?;
        let result = self.input.receive_input_context();
        match result {
            Ok(Some(context)) => self.channel.value_if_open(Some(context)),
            Ok(None) => {
                if self.channel.close() {
                    Ok(None)
                } else {
                    Err(NotesSurfaceError::Closed)
                }
            }
            Err(error) => Err(self.channel.contract_failure(error)),
        }
    }

    fn receive_input_event_with_after_read(
        &mut self,
        after_read: impl FnOnce(),
    ) -> Result<Option<SurfaceInputEvent>, NotesSurfaceError> {
        self.channel.ensure_open()?;
        let result = self.input.receive_input_event();
        after_read();
        match result {
            Ok(Some(event)) => {
                // Drop a concurrently received event if cancellation won the race.
                self.channel.value_if_open(Some(event))
            }
            Ok(None) => {
                if self.channel.close() {
                    Ok(None)
                } else {
                    Err(NotesSurfaceError::Closed)
                }
            }
            Err(error) => {
                // Cancellation wins over the read-side error it triggers.
                Err(self.channel.contract_failure(error))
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
    use nagi_desktop_surface_contract::{SurfaceOwnerBinding, SurfaceServer};

    fn ready() -> SurfaceReady {
        SurfaceReady {
            surface_id: 1,
            surface_generation: 3,
            max_width: 800,
            max_height: 600,
        }
    }

    fn client_config() -> SurfaceClientConfig {
        SurfaceClientConfig {
            app_id: PRODUCT_NOTES_APP_ID,
            desktop_id: AppId::from_identifier(b"org.nagi.desktop"),
            correlation_id: ready().correlation_id(),
        }
    }

    fn initialized_server(stream: UnixStream) -> SurfaceServer {
        let assignment = ready();
        let owner = SurfaceOwnerBinding::new(
            "notes-session",
            42,
            7,
            assignment.surface_id,
            assignment.surface_generation,
        )
        .unwrap();
        let mut server = SurfaceServer::new(stream, owner, client_config(), assignment).unwrap();
        server.initialize().unwrap();
        server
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
    fn inherited_stream_bootstraps_notes_and_commits_the_first_frame() {
        let (app_stream, desktop_stream) = UnixStream::pair().unwrap();
        let mut server = initialized_server(desktop_stream);
        let mut adapter = NotesSurfaceAdapter::from_inherited_stream(app_stream).unwrap();
        assert_eq!(adapter.surface_ready(), Some(ready()));
        assert_eq!(adapter.initialize().unwrap(), ready());
        let (mut frames, _input, _cancel) = adapter.into_split().unwrap();

        assert!(matches!(
            frames.present_frame(NotesRgbaFrame {
                width: 2,
                height: 2,
                pixels: &[0x5a; 16],
            }),
            Ok(1)
        ));
        assert!(matches!(server.receive_frame(), Ok(Some(false))));
        assert!(matches!(server.receive_frame(), Ok(Some(false))));
        assert!(matches!(server.receive_frame(), Ok(Some(true))));
        assert_eq!(server.presented_frame().unwrap().pixels, &[0x5a; 16]);
    }

    #[test]
    fn frame_writer_reports_closed_if_cancel_wins_after_write() {
        let (app_stream, desktop_stream) = UnixStream::pair().unwrap();
        let mut server = initialized_server(desktop_stream);
        let mut adapter = NotesSurfaceAdapter::new(app_stream, client_config()).unwrap();
        adapter.initialize().unwrap();
        let (mut frames, _input, cancel) = adapter.into_split().unwrap();

        assert!(matches!(
            frames.present_frame_with_after_write(
                NotesRgbaFrame {
                    width: 2,
                    height: 2,
                    pixels: &[0x5a; 16],
                },
                || {
                    let _ = cancel.cancel();
                }
            ),
            Err(NotesSurfaceError::Closed)
        ));
        assert!(matches!(server.receive_frame(), Ok(Some(false))));
        assert!(matches!(server.receive_frame(), Ok(Some(false))));
        assert!(matches!(server.receive_frame(), Ok(Some(true))));
    }

    #[test]
    fn input_eof_closes_the_adapter_channel() {
        let (app_stream, desktop_stream) = UnixStream::pair().unwrap();
        let server = initialized_server(desktop_stream);
        let mut adapter = NotesSurfaceAdapter::new(app_stream, client_config()).unwrap();
        adapter.initialize().unwrap();
        let (_frames, mut input, _cancel) = adapter.into_split().unwrap();

        drop(server);

        assert!(matches!(input.receive_input_event(), Ok(None)));
        assert!(matches!(
            input.receive_input_event(),
            Err(NotesSurfaceError::Closed)
        ));
    }

    #[test]
    fn split_cancel_reports_closed_to_input_and_frame_adapters() {
        let (app_stream, desktop_stream) = UnixStream::pair().unwrap();
        let _server = initialized_server(desktop_stream);
        let mut adapter = NotesSurfaceAdapter::new(app_stream, client_config()).unwrap();
        adapter.initialize().unwrap();
        let (mut frames, mut input, cancel) = adapter.into_split().unwrap();

        cancel.cancel().unwrap();

        assert!(matches!(
            input.receive_input_event(),
            Err(NotesSurfaceError::Closed)
        ));
        assert!(matches!(
            frames.present_frame(NotesRgbaFrame {
                width: 1,
                height: 1,
                pixels: &[0; 4],
            }),
            Err(NotesSurfaceError::Closed)
        ));
    }

    #[test]
    fn input_error_after_cancel_is_reported_as_closed() {
        use std::io::Write;
        use std::net::Shutdown;

        let (app_stream, desktop_stream) = UnixStream::pair().unwrap();
        let mut desktop_writer = desktop_stream.try_clone().unwrap();
        let _server = initialized_server(desktop_stream);
        let mut adapter = NotesSurfaceAdapter::new(app_stream, client_config()).unwrap();
        adapter.initialize().unwrap();
        let (_frames, mut input, cancel) = adapter.into_split().unwrap();

        // A truncated NIPC header produces a real C2 transport error. The
        // cancellation hook runs before the adapter maps that result.
        desktop_writer.write_all(b"N").unwrap();
        desktop_writer.shutdown(Shutdown::Write).unwrap();
        assert!(matches!(
            input.receive_input_event_with_after_read(|| {
                let _ = cancel.cancel();
            }),
            Err(NotesSurfaceError::Closed)
        ));
    }

    #[test]
    fn late_contract_error_after_cancel_is_reported_as_closed() {
        let channel = SurfaceChannelState::default();
        assert!(channel.close());

        assert!(matches!(
            channel.contract_failure(SurfaceClientError::ChannelPoisoned),
            NotesSurfaceError::Closed
        ));
    }

    #[test]
    fn contract_error_closes_an_open_channel() {
        let channel = SurfaceChannelState::default();

        assert!(matches!(
            channel.contract_failure(SurfaceClientError::ChannelPoisoned),
            NotesSurfaceError::Contract(SurfaceClientError::ChannelPoisoned)
        ));
        assert!(matches!(
            channel.ensure_open(),
            Err(NotesSurfaceError::Closed)
        ));
    }

    #[test]
    fn successful_operation_is_rejected_when_cancel_wins_before_return() {
        let channel = SurfaceChannelState::default();
        assert!(channel.close());

        assert!(matches!(
            channel.value_if_open(17_u64),
            Err(NotesSurfaceError::Closed)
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
