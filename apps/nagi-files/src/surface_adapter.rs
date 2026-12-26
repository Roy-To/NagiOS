//! App-side bridge from the existing Files drawing contract to the shared
//! Desktop surface client.
//!
//! The production C3 launcher is expected to supply the per-child stream;
//! this module neither creates nor authenticates it. C2 remains responsible
//! for assignment, focus routing, generation checks, and revocation. Files
//! remains responsible for operation-specific C1 and capability checks.

use std::os::unix::net::UnixStream;

use nagi_desktop_surface_contract::{
    SurfaceClient, SurfaceClientConfig, SurfaceClientError, SurfaceFrameWriter, SurfaceInputCancel,
    SurfaceInputEvent, SurfaceInputReceiver, SurfaceReady,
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

/// Initialization phase for the shared C2 surface channel.
///
/// Call `initialize` to receive the server-assigned route, then `into_split`
/// before running the app loop. The returned blocking input reader should be
/// moved to a dedicated task; frame production can continue through the
/// separate presenter while that task waits for input.
pub struct FilesSurfaceAdapter {
    client: SurfaceClient<UnixStream>,
}

impl FilesSurfaceAdapter {
    /// Wrap a caller-supplied Unix stream without opening or authenticating it.
    pub fn new(stream: UnixStream, config: SurfaceClientConfig) -> Self {
        Self {
            client: SurfaceClient::new(stream, config),
        }
    }

    /// Read the first assignment on the C3-inherited product Files stream.
    pub fn from_inherited_stream(stream: UnixStream) -> Result<Self, SurfaceClientError> {
        let (client, _) = SurfaceClient::from_inherited_stream(stream, b"org.nagi.files")?;
        Ok(Self { client })
    }

    /// Read the Desktop's one-time server-assigned surface route.
    pub fn initialize(&mut self) -> Result<SurfaceReady, SurfaceClientError> {
        self.client.initialize()
    }

    pub(crate) fn negotiate_launched_pointer_wheel(&mut self) -> Result<(), SurfaceClientError> {
        self.client.negotiate_launched_pointer_wheel()
    }

    /// Split frame output, blocking physical input, and cancellation according
    /// to the shared C2 contract. The input reader must not block the app loop.
    pub fn into_split(
        self,
    ) -> Result<
        (
            FilesSurfaceFramePresenter,
            FilesSurfaceInputReader,
            SurfaceInputCancel,
        ),
        SurfaceClientError,
    > {
        let (frames, input, cancel) = self.client.into_split()?;
        Ok((
            FilesSurfaceFramePresenter { writer: frames },
            FilesSurfaceInputReader { receiver: input },
            cancel,
        ))
    }
}

/// Files drawing adapter for the nonblocking app loop's frame path.
pub struct FilesSurfaceFramePresenter {
    writer: SurfaceFrameWriter,
}

impl FilesSurfaceFramePresenter {
    /// Submit the pixels already drawn by the Files painter.
    pub fn present_canvas<C: FilesRgba8Canvas>(
        &mut self,
        canvas: &C,
    ) -> Result<u64, SurfaceClientError> {
        let (width, height) = canvas.raster_size();
        self.writer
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
}

/// Blocking physical key/pointer input path. Keep this reader on a dedicated
/// task and forward its typed C2 events to the app loop for normal processing.
/// This adapter does not define key/button mappings, Unicode/IME wire events,
/// or permission for Files operations.
pub struct FilesSurfaceInputReader {
    receiver: SurfaceInputReceiver,
}

impl FilesSurfaceInputReader {
    /// Receive the next C2-routed event. This call blocks until input or EOF.
    pub fn receive_input_event(&mut self) -> Result<Option<SurfaceInputEvent>, SurfaceClientError> {
        self.receiver.receive_input_event()
    }
}

#[cfg(test)]
mod tests {
    use std::{os::unix::net::UnixStream, sync::mpsc, time::Duration};

    use nagi_desktop_surface_contract::{
        decode_frame_message, FrameBegin, SurfaceFrameMessage, SurfaceInputEvent, SurfaceInputKind,
        SurfaceReady, FRAME_BEGIN_PAYLOAD_TYPE, FRAME_CHUNK_PAYLOAD_TYPE,
        FRAME_COMMIT_PAYLOAD_TYPE, INPUT_EVENT_PAYLOAD_TYPE, MAX_SURFACE_HEIGHT, MAX_SURFACE_WIDTH,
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

    use super::{FilesRgba8Canvas, FilesSurfaceAdapter, FilesSurfaceFramePresenter};
    use crate::{FilesCanvas, FilesCanvasRect};
    use nagi_desktop_surface_contract::{SurfaceClientConfig, SurfaceInputCancel};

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
            correlation_id: CorrelationId([0; 16]),
            request_id: None,
            ordering: OrderingMetadata {
                timestamp_micros: None,
                sequence: Some(sequence),
            },
            payload_type,
            payload,
        }
    }

    fn surface_pair() -> (FilesSurfaceAdapter, UnixStream) {
        let app_id = AppId::from_identifier(APP_ID.as_bytes());
        let desktop_id = AppId::from_identifier(DESKTOP_ID.as_bytes());
        let (mut desktop, app) = UnixStream::pair().unwrap();
        let ready_payload = ready().encode_payload().unwrap();
        write_frame(
            &mut desktop,
            &routed_event(
                desktop_id,
                app_id,
                SURFACE_READY_PAYLOAD_TYPE,
                &ready_payload,
                1,
            ),
        )
        .unwrap();
        let config = SurfaceClientConfig {
            app_id,
            desktop_id,
            correlation_id: CorrelationId([0; 16]),
        };
        (FilesSurfaceAdapter::new(app, config), desktop)
    }

    fn input_event(sequence: u64, kind: SurfaceInputKind) -> SurfaceInputEvent {
        SurfaceInputEvent {
            surface_id: 71,
            surface_generation: 12,
            focus_generation: 3,
            sequence,
            kind,
        }
    }

    fn write_input(desktop: &mut UnixStream, event: SurfaceInputEvent, envelope_sequence: u64) {
        let payload = event.encode_payload().unwrap();
        write_frame(
            desktop,
            &routed_event(
                AppId::from_identifier(DESKTOP_ID.as_bytes()),
                AppId::from_identifier(APP_ID.as_bytes()),
                INPUT_EVENT_PAYLOAD_TYPE,
                &payload,
                envelope_sequence,
            ),
        )
        .unwrap();
    }

    fn presenter_and_ready(
        mut adapter: FilesSurfaceAdapter,
    ) -> (FilesSurfaceFramePresenter, SurfaceInputCancel) {
        assert_eq!(adapter.initialize().unwrap(), ready());
        let (presenter, _input, cancel) = adapter.into_split().unwrap();
        (presenter, cancel)
    }

    #[test]
    fn existing_files_draw_callback_is_submitted_as_a_bounded_rgba_frame() {
        let app_id = AppId::from_identifier(APP_ID.as_bytes());
        let desktop_id = AppId::from_identifier(DESKTOP_ID.as_bytes());
        let (mut desktop, app) = UnixStream::pair().unwrap();
        let payload = ready().encode_payload().unwrap();
        let mut event = routed_event(desktop_id, app_id, SURFACE_READY_PAYLOAD_TYPE, &payload, 1);
        event.correlation_id = ready().correlation_id();
        write_frame(&mut desktop, &event).unwrap();
        let adapter = FilesSurfaceAdapter::from_inherited_stream(app).unwrap();
        let (mut presenter, _cancel) = presenter_and_ready(adapter);
        let mut canvas = RasterCanvas::new(2, 2);
        let frame_id = presenter
            .render_and_present(&mut canvas, |canvas| {
                canvas.draw_count += 1;
                canvas.pixels.fill(0x5a);
            })
            .unwrap();
        assert_eq!(frame_id, 1);
        assert_eq!(canvas.draw_count, 1);

        let begin_wire = read_frame(&mut desktop).unwrap().unwrap();
        let begin_envelope = IpcEnvelope::decode(&begin_wire).unwrap();
        assert_eq!(begin_envelope.correlation_id, ready().correlation_id());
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
        let chunk_wire = read_frame(&mut desktop).unwrap().unwrap();
        let chunk_envelope = IpcEnvelope::decode(&chunk_wire).unwrap();
        let SurfaceFrameMessage::Chunk(chunk) = decode_frame_message(&chunk_envelope).unwrap()
        else {
            panic!("expected frame chunk");
        };
        assert_eq!(chunk.pixels, &[0x5a; 16]);
        let commit_wire = read_frame(&mut desktop).unwrap().unwrap();
        let commit_envelope = IpcEnvelope::decode(&commit_wire).unwrap();
        assert!(matches!(
            decode_frame_message(&commit_envelope),
            Ok(SurfaceFrameMessage::Commit(_))
        ));
    }

    #[test]
    fn dedicated_input_reader_forwards_physical_events_while_frames_continue() {
        let (adapter, mut desktop) = surface_pair();
        let mut adapter = adapter;
        assert_eq!(adapter.initialize().unwrap(), ready());
        let (mut presenter, mut input, _cancel) = adapter.into_split().unwrap();

        let (started_tx, started_rx) = mpsc::channel();
        let (input_tx, input_rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            input_tx.send(input.receive_input_event()).unwrap();
            input_tx.send(input.receive_input_event()).unwrap();
        });
        started_rx.recv().unwrap();

        let mut canvas = RasterCanvas::new(2, 2);
        assert_eq!(
            presenter
                .render_and_present(&mut canvas, |canvas| canvas.pixels.fill(0x44))
                .unwrap(),
            1
        );
        for expected_type in [
            FRAME_BEGIN_PAYLOAD_TYPE,
            FRAME_CHUNK_PAYLOAD_TYPE,
            FRAME_COMMIT_PAYLOAD_TYPE,
        ] {
            let wire = read_frame(&mut desktop).unwrap().unwrap();
            let envelope = IpcEnvelope::decode(&wire).unwrap();
            assert_eq!(envelope.payload_type, expected_type);
        }

        let key = input_event(
            1,
            SurfaceInputKind::Key {
                code: 30,
                pressed: true,
            },
        );
        let pointer = input_event(2, SurfaceInputKind::PointerMotion { x: 11, y: 19 });
        write_input(&mut desktop, key, 2);
        write_input(&mut desktop, pointer, 3);
        assert_eq!(
            input_rx
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .unwrap(),
            Some(key)
        );
        assert_eq!(
            input_rx
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .unwrap(),
            Some(pointer)
        );
        reader.join().unwrap();
    }

    #[test]
    fn surface_cancel_wakes_the_blocking_input_reader() {
        let (adapter, _desktop) = surface_pair();
        let mut adapter = adapter;
        adapter.initialize().unwrap();
        let (mut presenter, mut input, cancel) = adapter.into_split().unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (input_tx, input_rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            input_tx.send(input.receive_input_event()).unwrap();
        });
        started_rx.recv().unwrap();
        assert_eq!(cancel.cancel().unwrap(), ());
        let result = input_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(matches!(
            result,
            Ok(None)
                | Err(nagi_desktop_surface_contract::SurfaceClientError::Transport(_))
                | Err(nagi_desktop_surface_contract::SurfaceClientError::ChannelPoisoned)
        ));
        let canvas = RasterCanvas::new(1, 1);
        assert!(matches!(
            presenter.present_canvas(&canvas),
            Err(nagi_desktop_surface_contract::SurfaceClientError::ChannelPoisoned)
        ));
        reader.join().unwrap();
    }
}
