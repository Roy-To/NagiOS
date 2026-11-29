//! App-side bridge from the existing Files drawing contract to the shared
//! Desktop surface client.
//!
//! This module does not create or authenticate the stream. C3 supplies the
//! inherited stream and the caller supplies the NIPC route configuration.
//! C2 remains responsible for surface assignment, focus routing, generation
//! checks, and revocation; Files remains responsible for operation-specific
//! C1 and capability checks.

use std::io::{Read, Write};

use nagi_desktop_surface_contract::{
    SurfaceClient, SurfaceClientConfig, SurfaceClientError, SurfaceInputEvent, SurfaceReady,
};

use crate::FilesCanvas;

/// A Files painter that can expose the raster it just drew for Desktop
/// presentation. Pixels are tightly packed RGBA8 in row-major order, matching
/// the shared surface contract. This trait does not prescribe a text renderer
/// or palette implementation.
pub trait FilesRgba8Canvas: FilesCanvas {
    /// Raster width and height in pixels; these are not window geometry.
    fn raster_size(&self) -> (u16, u16);

    /// The complete tightly packed RGBA8 raster for `raster_size`.
    fn rgba8_pixels(&self) -> &[u8];
}

/// Thin Files app adapter over the shared C2 surface contract.
///
/// The caller draws the existing Files view through [`FilesCanvas`] into a
/// `FilesRgba8Canvas`, then this adapter presents that raster. Input events
/// are returned unchanged from C2 so the app's common physical-input mapping
/// can interpret them; this adapter does not assign key/button meanings or
/// authorize filesystem effects.
pub struct FilesSurfaceAdapter<S> {
    client: SurfaceClient<S>,
}

impl<S: Read + Write> FilesSurfaceAdapter<S> {
    /// Wrap the C3-provided stream without opening or authenticating a channel.
    pub fn new(stream: S, config: SurfaceClientConfig) -> Self {
        Self {
            client: SurfaceClient::new(stream, config),
        }
    }

    /// Read the Desktop's one-time server-assigned surface route.
    pub fn initialize(&mut self) -> Result<SurfaceReady, SurfaceClientError> {
        self.client.initialize()
    }

    /// Submit the pixels already drawn by the Files painter.
    pub fn present_canvas<C: FilesRgba8Canvas>(
        &mut self,
        canvas: &C,
    ) -> Result<u64, SurfaceClientError> {
        let (width, height) = canvas.raster_size();
        self.client
            .present_frame(width, height, canvas.rgba8_pixels())
    }

    /// Draw the Files view using its existing canvas contract, then submit the
    /// resulting raster to the Desktop surface.
    pub fn render_and_present<C, D>(
        &mut self,
        canvas: &mut C,
        draw: D,
    ) -> Result<u64, SurfaceClientError>
    where
        C: FilesRgba8Canvas,
        D: FnOnce(&mut C),
    {
        draw(canvas);
        self.present_canvas(canvas)
    }

    /// Receive the next focus-routed physical input event from C2 unchanged.
    /// The wire contract has no text/IME event; secure input remains on C1.
    pub fn receive_input_event(&mut self) -> Result<Option<SurfaceInputEvent>, SurfaceClientError> {
        self.client.receive_input_event()
    }

    /// Return the wrapped stream to its owner for lifecycle handling.
    pub fn into_inner(self) -> S {
        self.client.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use nagi_desktop_surface_contract::{
        decode_frame_message, FrameBegin, SurfaceFrameMessage, SurfaceInputKind,
        INPUT_EVENT_PAYLOAD_TYPE, MAX_SURFACE_HEIGHT, MAX_SURFACE_WIDTH,
        SURFACE_READY_PAYLOAD_TYPE,
    };
    use nagi_nipc_v1_stream::{read_frame, write_frame};
    use nagi_sdk::{
        app_contract::{
            CorrelationId, IpcEnvelope, MessageKind, OrderingMetadata, IPC_PROTOCOL_VERSION,
        },
        AppId,
    };
    use nagi_ui::{ColorRole, TypeRole};

    use super::{FilesRgba8Canvas, FilesSurfaceAdapter};
    use crate::{FilesCanvas, FilesCanvasRect};
    use nagi_desktop_surface_contract::{SurfaceClientConfig, SurfaceInputEvent, SurfaceReady};

    const APP_ID: &str = "org.nagi.files";
    const DESKTOP_ID: &str = "org.nagi.desktop";

    struct RasterCanvas {
        size: (u16, u16),
        pixels: Vec<u8>,
        draw_count: usize,
    }

    impl RasterCanvas {
        fn new(width: u16, height: u16) -> Self {
            Self {
                size: (width, height),
                pixels: vec![0; usize::from(width) * usize::from(height) * 4],
                draw_count: 0,
            }
        }
    }

    impl FilesCanvas for RasterCanvas {
        fn fill_rect(&mut self, _bounds: FilesCanvasRect, _color: ColorRole) {}

        fn frame_rect(&mut self, _bounds: FilesCanvasRect, _color: ColorRole) {}

        fn text(
            &mut self,
            _bounds: FilesCanvasRect,
            _value: &str,
            _typography: TypeRole,
            _color: ColorRole,
        ) {
        }
    }

    impl FilesRgba8Canvas for RasterCanvas {
        fn raster_size(&self) -> (u16, u16) {
            self.size
        }

        fn rgba8_pixels(&self) -> &[u8] {
            &self.pixels
        }
    }

    fn ready() -> SurfaceReady {
        SurfaceReady {
            surface_id: 71,
            surface_generation: 12,
            max_width: MAX_SURFACE_WIDTH,
            max_height: MAX_SURFACE_HEIGHT,
        }
    }

    fn routed_event<'a>(
        source: AppId,
        destination: AppId,
        payload_type: &'a str,
        payload: &'a [u8],
        sequence: u64,
    ) -> IpcEnvelope<'a> {
        IpcEnvelope {
            protocol_version: IPC_PROTOCOL_VERSION,
            source,
            destination: Some(destination),
            kind: MessageKind::Event,
            correlation_id: CorrelationId([4; 16]),
            request_id: None,
            ordering: OrderingMetadata {
                timestamp_micros: None,
                sequence: Some(sequence),
            },
            payload_type,
            payload,
        }
    }

    fn stream_with_ready_and_inputs(inputs: &[SurfaceInputEvent]) -> Cursor<Vec<u8>> {
        let app_id = AppId::from_identifier(APP_ID.as_bytes());
        let desktop_id = AppId::from_identifier(DESKTOP_ID.as_bytes());
        let ready_payload = ready().encode_payload().unwrap();
        let mut bytes = Vec::new();
        write_frame(
            &mut bytes,
            &routed_event(
                desktop_id,
                app_id,
                SURFACE_READY_PAYLOAD_TYPE,
                &ready_payload,
                1,
            ),
        )
        .unwrap();
        for (index, input) in inputs.iter().enumerate() {
            let payload = input.encode_payload().unwrap();
            write_frame(
                &mut bytes,
                &routed_event(
                    desktop_id,
                    app_id,
                    INPUT_EVENT_PAYLOAD_TYPE,
                    &payload,
                    index as u64 + 2,
                ),
            )
            .unwrap();
        }
        Cursor::new(bytes)
    }

    fn adapter(stream: Cursor<Vec<u8>>) -> FilesSurfaceAdapter<Cursor<Vec<u8>>> {
        let config = SurfaceClientConfig {
            app_id: AppId::from_identifier(APP_ID.as_bytes()),
            desktop_id: AppId::from_identifier(DESKTOP_ID.as_bytes()),
            correlation_id: CorrelationId([4; 16]),
        };
        FilesSurfaceAdapter::new(stream, config)
    }

    #[test]
    fn existing_files_draw_callback_is_submitted_as_a_bounded_rgba_frame() {
        let mut surface = adapter(stream_with_ready_and_inputs(&[]));
        assert_eq!(surface.initialize().unwrap(), ready());

        let mut canvas = RasterCanvas::new(2, 2);
        let frame_id = surface
            .render_and_present(&mut canvas, |canvas| {
                canvas.draw_count += 1;
                canvas.pixels.fill(0x5a);
            })
            .unwrap();
        assert_eq!(frame_id, 1);
        assert_eq!(canvas.draw_count, 1);

        let bytes = surface.into_inner().into_inner();
        let mut cursor = Cursor::new(bytes);
        let _ready = read_frame(&mut cursor).unwrap().unwrap();
        let begin_wire = read_frame(&mut cursor).unwrap().unwrap();
        let begin_envelope = IpcEnvelope::decode(&begin_wire).unwrap();
        assert_eq!(
            decode_frame_message(&begin_envelope),
            Ok(SurfaceFrameMessage::Begin(FrameBegin {
                surface_id: 71,
                surface_generation: 12,
                frame_id: 1,
                width: 2,
                height: 2,
            }))
        );
        assert!(read_frame(&mut cursor).unwrap().is_some());
        let commit_wire = read_frame(&mut cursor).unwrap().unwrap();
        let commit_envelope = IpcEnvelope::decode(&commit_wire).unwrap();
        assert!(matches!(
            decode_frame_message(&commit_envelope),
            Ok(SurfaceFrameMessage::Commit(_))
        ));
    }

    #[test]
    fn c2_physical_key_and_pointer_are_returned_without_app_specific_remapping() {
        let key = SurfaceInputEvent {
            surface_id: 71,
            surface_generation: 12,
            focus_generation: 3,
            sequence: 1,
            kind: SurfaceInputKind::Key {
                code: 30,
                pressed: true,
            },
        };
        let pointer = SurfaceInputEvent {
            surface_id: 71,
            surface_generation: 12,
            focus_generation: 3,
            sequence: 2,
            kind: SurfaceInputKind::PointerMotion { x: 11, y: 19 },
        };
        let mut surface = adapter(stream_with_ready_and_inputs(&[key, pointer]));
        assert_eq!(surface.initialize().unwrap(), ready());
        assert_eq!(surface.receive_input_event().unwrap(), Some(key));
        assert_eq!(surface.receive_input_event().unwrap(), Some(pointer));
    }
}
