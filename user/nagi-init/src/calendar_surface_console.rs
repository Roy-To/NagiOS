//! Calendar adapter for C2's shared, bounded Desktop surface client.
//!
//! Desktop/C3 supply the already-created per-child stream and its routing
//! configuration. This module opens no channel and creates no Session,
//! process, surface, or focus authority. C2 validates server-assigned surface
//! generations and routes ordinary input only to the focused lease; secure
//! input remains on C1. Calendar currently consumes physical key events only.

use crate::{ui::Painter, ui_console::NagiConsole};
use libnagi::{InputEvent, INPUT_EVENT_KEY, SURFACE_BYTES, SURFACE_HEIGHT, SURFACE_WIDTH};
use nagi_desktop_surface_contract::{
    SurfaceClient, SurfaceClientError, SurfaceFrameWriter, SurfaceInputCancel, SurfaceInputEvent,
    SurfaceInputKind, SurfaceInputReceiver, MAX_FRAME_BYTES,
};
use std::{
    io,
    os::unix::net::UnixStream,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread::{self, JoinHandle},
    time::Duration,
};

const PIXEL_COUNT: usize = SURFACE_WIDTH as usize * SURFACE_HEIGHT as usize;
const FRAME_WIDTH: u16 = SURFACE_WIDTH as u16;
const FRAME_HEIGHT: u16 = SURFACE_HEIGHT as u16;

const _: () = assert!(SURFACE_BYTES == PIXEL_COUNT * 4);
const _: () = assert!(SURFACE_BYTES <= MAX_FRAME_BYTES);

/// Adapts Calendar's existing painter and keyboard loop to the shared C2
/// client. The split blocking input reader lets Calendar retain its 100 ms
/// identity/session checks; dropping the console cancels both stream halves.
#[allow(dead_code)]
pub(crate) struct CalendarSurfaceConsole {
    frame_writer: SurfaceFrameWriter,
    inputs: Receiver<io::Result<Option<InputEvent>>>,
    cancel: SurfaceInputCancel,
    input_worker: Option<JoinHandle<()>>,
    pixels: Vec<u32>,
    rgba8: Vec<u8>,
}

#[allow(dead_code)]
impl CalendarSurfaceConsole {
    /// The Desktop caller passes its client over the C3-created stream. The
    /// only app-supplied values in that client are NIPC route identifiers;
    /// C1 Session and C3 process ownership stay on the Desktop side.
    pub(crate) fn new(mut client: SurfaceClient<UnixStream>) -> io::Result<Self> {
        let ready = client.initialize().map_err(surface_client_error)?;
        if ready.max_width < FRAME_WIDTH || ready.max_height < FRAME_HEIGHT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Desktop surface is smaller than Calendar's fixed raster",
            ));
        }

        let (frame_writer, input_reader, cancel) =
            client.into_split().map_err(surface_client_error)?;
        let (input_sender, inputs) = mpsc::channel();
        let input_worker = thread::Builder::new()
            .name("calendar-surface-input".to_owned())
            .spawn(move || receive_calendar_keys(input_reader, input_sender))?;

        Ok(Self {
            frame_writer,
            inputs,
            cancel,
            input_worker: Some(input_worker),
            pixels: vec![0; PIXEL_COUNT],
            rgba8: Vec::with_capacity(SURFACE_BYTES),
        })
    }
}

impl NagiConsole for CalendarSurfaceConsole {
    fn present(&mut self, render: impl FnOnce(&mut Painter<'_>)) -> io::Result<()> {
        render(&mut Painter::new(&mut self.pixels));

        self.rgba8.clear();
        for pixel in &self.pixels {
            self.rgba8.extend_from_slice(&pixel.to_le_bytes());
        }

        self.frame_writer
            .present_frame(FRAME_WIDTH, FRAME_HEIGHT, &self.rgba8)
            .map(|_| ())
            .map_err(surface_client_error)
    }

    fn next_key_timeout(&mut self, timeout: Duration) -> io::Result<Option<InputEvent>> {
        match self.inputs.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(worker_closed()),
        }
    }
}

impl Drop for CalendarSurfaceConsole {
    fn drop(&mut self) {
        let _ = self.cancel.cancel();
        if let Some(input_worker) = self.input_worker.take() {
            let _ = input_worker.join();
        }
    }
}

fn receive_calendar_keys(
    mut input_reader: SurfaceInputReceiver,
    input_sender: Sender<io::Result<Option<InputEvent>>>,
) {
    loop {
        let result = match input_reader.receive_input_event() {
            Ok(Some(event)) => {
                if let Some(key) = calendar_key_event(event) {
                    if input_sender.send(Ok(Some(key))).is_err() {
                        return;
                    }
                }
                continue;
            }
            Ok(None) => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Desktop closed the Calendar surface channel",
            )),
            Err(error) => Err(surface_client_error(error)),
        };

        let _ = input_sender.send(result);
        return;
    }
}

fn calendar_key_event(event: SurfaceInputEvent) -> Option<InputEvent> {
    match event.kind {
        SurfaceInputKind::Key { code, pressed } => Some(InputEvent {
            event_type: INPUT_EVENT_KEY,
            code,
            value: if pressed { 1 } else { 0 },
        }),
        SurfaceInputKind::PointerMotion { .. }
        | SurfaceInputKind::PointerButton { .. }
        | SurfaceInputKind::PointerWheel { .. } => None,
    }
}

fn surface_client_error(error: SurfaceClientError) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Desktop surface: {error:?}"),
    )
}

fn worker_closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "Calendar surface input worker has stopped",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{rgba, Rect};
    use nagi_desktop_surface_contract::{
        SurfaceClientConfig, SurfaceReady, FRAME_BEGIN_PAYLOAD_TYPE, FRAME_CHUNK_PAYLOAD_TYPE,
        FRAME_COMMIT_PAYLOAD_TYPE, INPUT_EVENT_PAYLOAD_TYPE, SURFACE_READY_PAYLOAD_TYPE,
    };
    use nagi_nipc_v1_stream_candidate::{read_frame, write_frame};
    use nagi_sdk::{
        app_contract::{
            CorrelationId, IpcEnvelope, MessageKind, OrderingMetadata, IPC_PROTOCOL_VERSION,
        },
        AppId,
    };
    use std::{os::unix::net::UnixStream, sync::mpsc, thread, time::Duration};

    fn send_event(
        stream: &mut UnixStream,
        source: AppId,
        destination: AppId,
        correlation_id: CorrelationId,
        sequence: u64,
        payload_type: &'static str,
        payload: &[u8],
    ) {
        let envelope = IpcEnvelope {
            protocol_version: IPC_PROTOCOL_VERSION,
            source,
            destination: Some(destination),
            kind: MessageKind::Event,
            correlation_id,
            request_id: None,
            ordering: OrderingMetadata {
                timestamp_micros: None,
                sequence: Some(sequence),
            },
            payload_type,
            payload,
        };
        write_frame(stream, &envelope).unwrap();
    }

    fn receive_event(stream: &mut UnixStream) -> (String, Vec<u8>, u64) {
        let bytes = read_frame(stream).unwrap().unwrap();
        let envelope = IpcEnvelope::decode(&bytes).unwrap();
        (
            envelope.payload_type.to_owned(),
            envelope.payload.to_vec(),
            envelope.ordering.sequence.unwrap(),
        )
    }

    #[test]
    fn shared_surface_client_copies_calendar_frame_and_keeps_input_polling_timed() {
        let (app_stream, mut desktop_stream) = UnixStream::pair().unwrap();
        let app_id = AppId(71);
        let desktop_id = AppId(72);
        let correlation_id = CorrelationId([0x5a; 16]);
        let (allow_input, wait_for_input) = mpsc::channel();

        let desktop = thread::spawn(move || {
            let ready = SurfaceReady {
                surface_id: 9,
                surface_generation: 3,
                max_width: FRAME_WIDTH,
                max_height: FRAME_HEIGHT,
            }
            .encode_payload()
            .unwrap();
            send_event(
                &mut desktop_stream,
                desktop_id,
                app_id,
                correlation_id,
                1,
                SURFACE_READY_PAYLOAD_TYPE,
                &ready,
            );

            let (begin_type, begin, begin_sequence) = receive_event(&mut desktop_stream);
            assert_eq!(begin_type, FRAME_BEGIN_PAYLOAD_TYPE);
            assert_eq!(begin_sequence, 1);
            assert_eq!(begin.len(), 28);
            assert_eq!(u16::from_le_bytes([begin[24], begin[25]]), FRAME_WIDTH);
            assert_eq!(u16::from_le_bytes([begin[26], begin[27]]), FRAME_HEIGHT);

            let (chunk_type, chunk, chunk_sequence) = receive_event(&mut desktop_stream);
            assert_eq!(chunk_type, FRAME_CHUNK_PAYLOAD_TYPE);
            assert_eq!(chunk_sequence, 2);
            assert_eq!(chunk.len(), 28 + SURFACE_BYTES);
            let pixels = &chunk[28..];
            assert_eq!(&pixels[..4], &[4, 5, 6, 255]);
            let untouched_interior = ((20 * FRAME_WIDTH as usize) + 20) * 4;
            assert_eq!(
                &pixels[untouched_interior..untouched_interior + 4],
                &[1, 2, 3, 255]
            );

            let (commit_type, commit, commit_sequence) = receive_event(&mut desktop_stream);
            assert_eq!(commit_type, FRAME_COMMIT_PAYLOAD_TYPE);
            assert_eq!(commit_sequence, 3);
            assert_eq!(commit.len(), 24);

            wait_for_input.recv_timeout(Duration::from_secs(2)).unwrap();
            let pressed = SurfaceInputEvent {
                surface_id: 9,
                surface_generation: 3,
                focus_generation: 1,
                sequence: 1,
                kind: SurfaceInputKind::Key {
                    code: 28,
                    pressed: true,
                },
            }
            .encode_payload()
            .unwrap();
            send_event(
                &mut desktop_stream,
                desktop_id,
                app_id,
                correlation_id,
                2,
                INPUT_EVENT_PAYLOAD_TYPE,
                &pressed,
            );
            let released = SurfaceInputEvent {
                surface_id: 9,
                surface_generation: 3,
                focus_generation: 1,
                sequence: 2,
                kind: SurfaceInputKind::Key {
                    code: 28,
                    pressed: false,
                },
            }
            .encode_payload()
            .unwrap();
            send_event(
                &mut desktop_stream,
                desktop_id,
                app_id,
                correlation_id,
                3,
                INPUT_EVENT_PAYLOAD_TYPE,
                &released,
            );
        });

        let client = SurfaceClient::new(
            app_stream,
            SurfaceClientConfig {
                app_id,
                desktop_id,
                correlation_id,
            },
        );
        let mut console = CalendarSurfaceConsole::new(client).unwrap();
        console
            .present(|painter| {
                let bounds = Rect::new(0, 0, SURFACE_WIDTH as i32, SURFACE_HEIGHT as i32);
                assert!(bounds.contains(1, 1));
                painter.fill(bounds, rgba(1, 2, 3));
                painter.frame(Rect::new(0, 0, 8, 8), rgba(4, 5, 6));
                painter.text(1, 1, b"A", rgba(7, 8, 9));
            })
            .unwrap();

        assert_eq!(
            console.next_key_timeout(Duration::from_millis(10)).unwrap(),
            None
        );
        allow_input.send(()).unwrap();
        assert_eq!(
            console.next_key_timeout(Duration::from_secs(1)).unwrap(),
            Some(InputEvent {
                event_type: INPUT_EVENT_KEY,
                code: 28,
                value: 1,
            })
        );
        assert_eq!(
            console.next_key_timeout(Duration::from_secs(1)).unwrap(),
            Some(InputEvent {
                event_type: INPUT_EVENT_KEY,
                code: 28,
                value: 0,
            })
        );
        desktop.join().unwrap();
    }

    #[test]
    fn pointer_events_do_not_become_calendar_keyboard_input() {
        let event = SurfaceInputEvent {
            surface_id: 9,
            surface_generation: 3,
            focus_generation: 1,
            sequence: 1,
            kind: SurfaceInputKind::PointerMotion { x: 4, y: 5 },
        };

        assert_eq!(calendar_key_event(event), None);
    }
}
