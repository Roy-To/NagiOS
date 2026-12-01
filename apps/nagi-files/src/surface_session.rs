//! Product Files display/input loop over the C3-inherited Desktop surface.

use std::{io, os::unix::net::UnixStream, sync::mpsc, thread};

use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ESCAPE, INPUT_KEY_UP};
use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind};

use crate::{
    draw_three_pane,
    localization::{self, Locale},
    FilesApp, FilesCanvasRect, FilesError, FilesErrorKind, FilesRgba8Canvas, FilesSurfaceAdapter,
    Location,
};

use super::surface_canvas::FilesSurfaceCanvas;

/// Runs Files on the C3-provided surface stream.
///
/// The current product tree does not yet provide Files' authenticated C1 root
/// and per-operation authorizer to this child. The view therefore shows the
/// localized unavailable state instead of an empty or host-backed listing.
pub fn run_files_surface_session(stream: UnixStream, locale: Locale) -> io::Result<()> {
    let mut adapter = FilesSurfaceAdapter::from_inherited_stream(stream).map_err(surface_error)?;
    let ready = adapter.initialize().map_err(surface_error)?;
    let mut canvas = FilesSurfaceCanvas::for_assignment(ready.max_width, ready.max_height)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty Files surface bounds"))?;
    let (mut presenter, mut reader, cancel) = adapter.into_split().map_err(surface_error)?;
    let (events_tx, events_rx) = mpsc::channel();
    let input_worker = thread::Builder::new()
        .name("nagi-files-surface-input".to_owned())
        .spawn(move || loop {
            match reader.receive_input_event() {
                Ok(Some(event)) => {
                    if events_tx.send(Ok(Some(event))).is_err() {
                        return;
                    }
                }
                Ok(None) => {
                    let _ = events_tx.send(Ok(None));
                    return;
                }
                Err(error) => {
                    let _ = events_tx.send(Err(surface_error(error)));
                    return;
                }
            }
        })?;

    let mut app = FilesApp::new(Location::root());
    let unavailable = localization::error_message(
        locale,
        &FilesError::new(FilesErrorKind::ProviderUnavailable),
    );
    let mut result = redraw(&app, &unavailable, locale, &mut canvas, &mut presenter);

    if result.is_ok() {
        loop {
            match events_rx.recv() {
                Ok(Ok(Some(event))) => {
                    if apply_focused_input(&mut app, event) {
                        break;
                    }
                    result = redraw(&app, &unavailable, locale, &mut canvas, &mut presenter);
                    if result.is_err() {
                        break;
                    }
                }
                Ok(Ok(None)) | Err(_) => break,
                Ok(Err(error)) => {
                    result = Err(error);
                    break;
                }
            }
        }
    }

    let cancel_result = cancel.cancel().map_err(surface_error);
    if input_worker.join().is_err() && result.is_ok() {
        result = Err(io::Error::other("Files surface input worker panicked"));
    }
    result.and(cancel_result)
}

fn redraw(
    app: &FilesApp,
    empty_message: &str,
    locale: Locale,
    canvas: &mut FilesSurfaceCanvas,
    presenter: &mut crate::FilesSurfaceFramePresenter,
) -> io::Result<()> {
    let layout = app.state.layout();
    presenter
        .render_and_present(canvas, |canvas| {
            let (width, height) = canvas.raster_size();
            draw_three_pane(
                canvas,
                FilesCanvasRect::new(0, 0, i32::from(width), i32::from(height)),
                &layout,
                empty_message,
                locale,
            )
        })
        .map(|_| ())
        .map_err(surface_error)
}

/// Returns true when the focused input requests that the child close.
fn apply_focused_input(app: &mut FilesApp, event: SurfaceInputEvent) -> bool {
    let SurfaceInputKind::Key {
        code,
        pressed: true,
    } = event.kind
    else {
        return false;
    };
    match code {
        INPUT_KEY_ESCAPE => true,
        INPUT_KEY_UP => {
            move_selection(&mut app.state, -1);
            false
        }
        INPUT_KEY_DOWN => {
            move_selection(&mut app.state, 1);
            false
        }
        _ => false,
    }
}

fn move_selection(state: &mut crate::FilesViewState, delta: isize) {
    if state.entries.is_empty() {
        return;
    }
    let current = state
        .focused
        .and_then(|focused| state.entries.iter().position(|entry| entry.id == focused));
    let next = match (current, delta) {
        (None, delta) if delta < 0 => state.entries.len() - 1,
        (None, _) => 0,
        (Some(index), delta) if delta < 0 => index.saturating_sub(delta.unsigned_abs()),
        (Some(index), _) => index
            .saturating_add(delta as usize)
            .min(state.entries.len() - 1),
    };
    let id = state.entries[next].id;
    let _ = state.select(id, false);
}

fn surface_error(error: impl std::fmt::Debug) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Desktop surface: {error:?}"),
    )
}

#[cfg(test)]
mod tests {
    use std::{io, os::unix::net::UnixStream, thread, time::Duration};

    use nagi_abi::INPUT_KEY_DOWN;
    use nagi_desktop_surface_contract::{
        decode_frame_message, FrameBegin, SurfaceFrameMessage, SurfaceInputEvent, SurfaceInputKind,
        SurfaceReady, FRAME_BEGIN_PAYLOAD_TYPE, FRAME_CHUNK_PAYLOAD_TYPE,
        FRAME_COMMIT_PAYLOAD_TYPE, INPUT_EVENT_PAYLOAD_TYPE, SURFACE_READY_PAYLOAD_TYPE,
    };
    use nagi_nipc_v1_stream::{read_frame, write_frame};
    use nagi_sdk::{
        app_contract::{
            CorrelationId, IpcEnvelope, MessageKind, OrderingMetadata, IPC_PROTOCOL_VERSION,
        },
        AppId,
    };

    use super::{apply_focused_input, run_files_surface_session, Locale};
    use crate::{
        EntryAvailability, EntryKind, FileEntry, FileName, FilesApp, Location, ResourceId,
    };

    const FILES_ID: &str = "org.nagi.files";
    const DESKTOP_ID: &str = "org.nagi.desktop";

    fn routed_event<'a>(
        source: AppId,
        destination: AppId,
        correlation_id: CorrelationId,
        payload_type: &'a str,
        payload: &'a [u8],
        sequence: u64,
    ) -> IpcEnvelope<'a> {
        IpcEnvelope {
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
        }
    }

    fn surface_ready() -> SurfaceReady {
        SurfaceReady {
            surface_id: 37,
            surface_generation: 9,
            max_width: 640,
            max_height: 480,
        }
    }

    fn write_input(stream: &mut UnixStream, sequence: u64, code: u16) {
        let ready = surface_ready();
        let input = SurfaceInputEvent {
            surface_id: ready.surface_id,
            surface_generation: ready.surface_generation,
            focus_generation: 1,
            sequence,
            kind: SurfaceInputKind::Key {
                code,
                pressed: true,
            },
        };
        let payload = input.encode_payload().unwrap();
        let event = routed_event(
            AppId::from_identifier(DESKTOP_ID.as_bytes()),
            AppId::from_identifier(FILES_ID.as_bytes()),
            ready.correlation_id(),
            INPUT_EVENT_PAYLOAD_TYPE,
            &payload,
            sequence + 1,
        );
        write_frame(stream, &event).unwrap();
    }

    #[test]
    fn inherited_surface_renders_files_view_in_the_launch_locale_and_closes_on_escape(
    ) -> io::Result<()> {
        let english = read_first_frame_then_close(Locale::EnUs)?;
        let japanese = read_first_frame_then_close(Locale::JaJp)?;
        assert!(
            english != japanese,
            "the launch locale must change the first Files frame"
        );
        Ok(())
    }

    fn read_first_frame_then_close(locale: Locale) -> io::Result<Vec<u8>> {
        let (mut desktop, files) = UnixStream::pair()?;
        desktop.set_read_timeout(Some(Duration::from_secs(5)))?;
        let ready = surface_ready();
        let ready_payload = ready.encode_payload().unwrap();
        let event = routed_event(
            AppId::from_identifier(DESKTOP_ID.as_bytes()),
            AppId::from_identifier(FILES_ID.as_bytes()),
            ready.correlation_id(),
            SURFACE_READY_PAYLOAD_TYPE,
            &ready_payload,
            1,
        );
        write_frame(&mut desktop, &event).unwrap();

        let child = thread::spawn(move || run_files_surface_session(files, locale));
        let mut saw_begin = false;
        let mut saw_chunk = false;
        let mut pixels = Vec::new();
        loop {
            let wire = read_frame(&mut desktop)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}")))?
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::UnexpectedEof, "missing Files frame event")
                })?;
            let envelope = IpcEnvelope::decode(&wire).unwrap();
            assert_eq!(envelope.correlation_id, ready.correlation_id());
            match decode_frame_message(&envelope).unwrap() {
                SurfaceFrameMessage::Begin(begin) => {
                    assert_eq!(envelope.payload_type, FRAME_BEGIN_PAYLOAD_TYPE);
                    assert_eq!(
                        begin,
                        FrameBegin {
                            surface_id: ready.surface_id,
                            surface_generation: ready.surface_generation,
                            frame_id: 1,
                            width: 640,
                            height: 480,
                        }
                    );
                    saw_begin = true;
                }
                SurfaceFrameMessage::Chunk(chunk) => {
                    assert_eq!(envelope.payload_type, FRAME_CHUNK_PAYLOAD_TYPE);
                    pixels.extend_from_slice(chunk.pixels);
                    saw_chunk = true;
                }
                SurfaceFrameMessage::Commit(_) => {
                    assert_eq!(envelope.payload_type, FRAME_COMMIT_PAYLOAD_TYPE);
                    break;
                }
            }
        }
        assert!(saw_begin && saw_chunk);
        assert_eq!(
            pixels.len(),
            usize::from(ready.max_width) * usize::from(ready.max_height) * 4
        );

        write_input(&mut desktop, 1, nagi_abi::INPUT_KEY_ESCAPE);
        assert!(child.join().unwrap().is_ok());
        Ok(pixels)
    }

    #[test]
    fn focused_arrow_input_uses_existing_files_selection_state() {
        let mut app = FilesApp::new(Location::root());
        for (id, name) in [(1, "first.txt"), (2, "second.txt")] {
            app.state.entries.push(FileEntry {
                id: ResourceId(id),
                name: FileName::parse(name).unwrap(),
                location: Location::root(),
                kind: EntryKind::File,
                size_bytes: Some(1),
                created_at: None,
                modified_at: None,
                tags: Vec::new(),
                availability: EntryAvailability::Available,
            });
        }
        let event = SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation: 1,
            sequence: 1,
            kind: SurfaceInputKind::Key {
                code: INPUT_KEY_DOWN,
                pressed: true,
            },
        };
        assert!(!apply_focused_input(&mut app, event));
        assert_eq!(app.state.focused, Some(ResourceId(1)));
        assert_eq!(
            app.state.selected.iter().copied().collect::<Vec<_>>(),
            [ResourceId(1)]
        );
    }
}
