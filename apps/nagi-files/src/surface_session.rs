//! Product Files display/input loop over the C3-inherited Desktop surface.

use std::{
    io,
    os::unix::net::UnixStream,
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
};

use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ESCAPE, INPUT_KEY_UP};
use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind};

use crate::{
    canvas::draw_three_pane_at,
    localization::{self, Locale},
    FilesApp, FilesCanvasRect, FilesError, FilesErrorKind, FilesRgba8Canvas, FilesSurfaceAdapter,
    Location,
};

use super::surface_canvas::FilesSurfaceCanvas;

#[path = "surface_owner_view.rs"]
mod owner_view;

/// Bound queued C2 input while preserving event order. When the app loop falls
/// behind, the blocking sender applies backpressure to the single stream reader
/// instead of dropping key transitions or treating a full queue as disconnect.
const INPUT_EVENT_QUEUE_CAPACITY: usize = 32;
/// Waiting keyboard records taken into one frame while a name is edited.
/// Presses and releases both count, so that each redraw still has a bound.
const MAX_WAITING_INPUTS_PER_FRAME: usize = 64;

type InputWorkerMessage = Result<Option<SurfaceInputEvent>, io::Error>;

fn input_event_channel() -> (SyncSender<InputWorkerMessage>, Receiver<InputWorkerMessage>) {
    mpsc::sync_channel(INPUT_EVENT_QUEUE_CAPACITY)
}

/// Runs the display-only surface in the existing host fixtures.
pub fn run_files_surface_session(stream: UnixStream, locale: Locale) -> io::Result<()> {
    run_surface(stream, locale, None, false)
}

/// Product entry. The Files owner channel is separate from frames and keys.
pub fn run_brokered_files_surface_session(
    stream: UnixStream,
    locale: Locale,
    owner: UnixStream,
) -> io::Result<()> {
    run_brokered_surface(stream, locale, owner, false)
}

/// Product entry when the trusted Desktop requested a one-shot Files preview.
pub fn run_home_selected_files_surface_session(
    stream: UnixStream,
    locale: Locale,
    owner: UnixStream,
) -> io::Result<()> {
    run_brokered_surface(stream, locale, owner, true)
}

fn run_brokered_surface(
    stream: UnixStream,
    locale: Locale,
    owner: UnixStream,
    open_home_file: bool,
) -> io::Result<()> {
    let timeout = Some(std::time::Duration::from_secs(3));
    owner.set_read_timeout(timeout)?;
    owner.set_write_timeout(timeout)?;
    run_surface(stream, locale, Some(owner), open_home_file)
}

fn run_surface(
    stream: UnixStream,
    locale: Locale,
    owner: Option<UnixStream>,
    open_home_file: bool,
) -> io::Result<()> {
    let mut adapter = FilesSurfaceAdapter::from_inherited_stream(stream).map_err(surface_error)?;
    let ready = adapter.initialize().map_err(surface_error)?;
    if owner.is_some() {
        adapter
            .negotiate_launched_pointer_wheel()
            .map_err(surface_error)?;
    }
    let mut canvas = FilesSurfaceCanvas::for_assignment(ready.max_width, ready.max_height)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty Files surface bounds"))?;
    let (mut presenter, mut reader, cancel) = adapter.into_split().map_err(surface_error)?;
    let (events_tx, events_rx) = input_event_channel();
    let input_worker = thread::Builder::new()
        .name("nagi-files-surface-input".to_owned())
        .spawn(move || loop {
            let message = reader.receive_input_event().map_err(surface_error);
            let terminal = !matches!(&message, Ok(Some(_)));
            if events_tx.send(message).is_err() || terminal {
                return;
            }
        })?;

    let mut app = FilesApp::new(Location::root());
    let unavailable = localization::error_message(
        locale,
        &FilesError::new(FilesErrorKind::ProviderUnavailable),
    );
    let mut owner = owner.map(owner_view::OwnerView::new);
    let mut result = match owner.as_mut() {
        Some(owner) if open_home_file => owner.open_home_file()
            .and_then(|()| owner.refresh(&mut app, Location::root())),
        Some(owner) => owner.refresh(&mut app, Location::root()),
        None => Ok(()),
    };
    let message = if owner.is_some() {
        localization::text(locale, "files.empty").unwrap_or_default()
    } else {
        &unavailable
    };
    if result.is_ok() {
        result = redraw(
            &app,
            message,
            owner.as_mut(),
            locale,
            &mut canvas,
            &mut presenter,
        );
    }
    if result.is_ok() {
        result = drive_surface(&mut app, &mut owner, &events_rx, |app, owner| {
            redraw(app, message, owner, locale, &mut canvas, &mut presenter)
        });
    }

    // Dropping the receiver releases a worker blocked by a full queue. Cancel
    // then wakes a worker blocked in the stream read before it is joined.
    drop(events_rx);
    let cancel_result = cancel.cancel().map_err(surface_error);
    if input_worker.join().is_err() && result.is_ok() {
        result = Err(io::Error::other("Files surface input worker panicked"));
    }
    result.and(cancel_result)
}

fn drive_surface(
    app: &mut FilesApp,
    owner: &mut Option<owner_view::OwnerView>,
    events_rx: &Receiver<InputWorkerMessage>,
    mut redraw: impl FnMut(&FilesApp, Option<&mut owner_view::OwnerView>) -> io::Result<()>,
) -> io::Result<()> {
    let mut held_back = None;
    loop {
        let received = match held_back.take() {
            Some(message) => Ok(message),
            None => events_rx.recv(),
        };
        let event = match received {
            Ok(Ok(Some(event))) => event,
            Ok(Ok(None)) | Err(_) => break,
            Ok(Err(error)) => {
                return Err(error);
            }
        };
        let gather_waiting = owner
            .as_ref()
            .is_some_and(|owner| owner.accepts_waiting_name_input(&event));
        let action = match owner.as_mut() {
            Some(owner) => owner.on_input(app, event),
            None => Ok(apply_focused_input(app, event)),
        };
        match action {
            Ok(InputDisposition::Close) => break,
            Ok(InputDisposition::StateChanged) => {
                if gather_waiting {
                    if let Some(owner) = owner.as_mut() {
                        gather_waiting_name_input(app, owner, events_rx, &mut held_back)?;
                    }
                }
                redraw(app, owner.as_mut())?;
            }
            Ok(InputDisposition::Unchanged) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn gather_waiting_name_input(
    app: &mut FilesApp,
    owner: &mut owner_view::OwnerView,
    events_rx: &Receiver<InputWorkerMessage>,
    held_back: &mut Option<InputWorkerMessage>,
) -> io::Result<()> {
    for _ in 0..MAX_WAITING_INPUTS_PER_FRAME {
        let message = match events_rx.try_recv() {
            Ok(message) => message,
            Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => break,
        };
        let event = match message {
            Ok(Some(event)) if owner.accepts_waiting_name_input(&event) => event,
            other => {
                *held_back = Some(other);
                break;
            }
        };
        match owner.on_input(app, event)? {
            InputDisposition::StateChanged | InputDisposition::Unchanged => {}
            InputDisposition::Close => {
                return Err(io::Error::other(
                    "waiting name input acquired a closing action",
                ));
            }
        }
    }
    Ok(())
}

fn redraw(
    app: &FilesApp,
    empty_message: &str,
    owner: Option<&mut owner_view::OwnerView>,
    locale: Locale,
    canvas: &mut FilesSurfaceCanvas,
    presenter: &mut crate::FilesSurfaceFramePresenter,
) -> io::Result<()> {
    let layout = app.state.layout();
    presenter
        .render_and_present(canvas, |canvas| {
            let (width, height) = canvas.raster_size();
            let (width, height) = (i32::from(width), i32::from(height));
            let (bounds, resource_scroll) = match owner {
                Some(owner) => {
                    let strip = owner.pointer_strip_height(width, height);
                    let panes_height = owner.draw_overlay(canvas, width, height - strip, locale);
                    let bounds = FilesCanvasRect::new(0, 0, width, panes_height);
                    owner.set_panes_bounds(bounds);
                    owner.draw_pointer_controls(canvas, app, width, height, locale);
                    (bounds, owner.resource_scroll())
                }
                None => (FilesCanvasRect::new(0, 0, width, height), None),
            };
            draw_three_pane_at(
                canvas,
                bounds,
                &layout,
                empty_message,
                locale,
                resource_scroll,
            );
        })
        .map(|_| ())
        .map_err(surface_error)
}

/// Describes whether focused input closes the child or changes visible state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InputDisposition {
    Close,
    StateChanged,
    Unchanged,
}

fn apply_focused_input(app: &mut FilesApp, event: SurfaceInputEvent) -> InputDisposition {
    let SurfaceInputKind::Key {
        code,
        pressed: true,
    } = event.kind
    else {
        return InputDisposition::Unchanged;
    };
    match code {
        INPUT_KEY_ESCAPE => InputDisposition::Close,
        INPUT_KEY_UP => {
            if move_selection(&mut app.state, -1) {
                InputDisposition::StateChanged
            } else {
                InputDisposition::Unchanged
            }
        }
        INPUT_KEY_DOWN => {
            if move_selection(&mut app.state, 1) {
                InputDisposition::StateChanged
            } else {
                InputDisposition::Unchanged
            }
        }
        _ => InputDisposition::Unchanged,
    }
}

fn move_selection(state: &mut crate::FilesViewState, delta: isize) -> bool {
    if state.entries.is_empty() {
        return false;
    }
    let previous_focus = state.focused;
    let previous_selection = state.selected.clone();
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
    state.focused != previous_focus || state.selected != previous_selection
}

fn surface_error(error: impl std::fmt::Debug) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Desktop surface: {error:?}"),
    )
}

#[cfg(test)]
mod tests {
    use std::{
        io,
        os::unix::net::UnixStream,
        sync::mpsc::{self, TrySendError},
        thread,
        time::Duration,
    };

    use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ESCAPE, INPUT_KEY_UP};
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

    use super::{
        apply_focused_input, drive_surface, input_event_channel, run_files_surface_session,
        InputDisposition, InputWorkerMessage, Locale, INPUT_EVENT_QUEUE_CAPACITY,
    };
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

    fn key_input(sequence: u64, code: u16, pressed: bool) -> SurfaceInputEvent {
        let ready = surface_ready();
        SurfaceInputEvent {
            surface_id: ready.surface_id,
            surface_generation: ready.surface_generation,
            focus_generation: 1,
            sequence,
            kind: SurfaceInputKind::Key { code, pressed },
        }
    }

    fn write_input(stream: &mut UnixStream, sequence: u64, code: u16, pressed: bool) {
        let ready = surface_ready();
        let input = key_input(sequence, code, pressed);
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

        let mut trailing_desktop = desktop.try_clone()?;
        let trailing_frame_commits = thread::spawn(move || -> io::Result<usize> {
            let mut commits = 0;
            loop {
                let wire = read_frame(&mut trailing_desktop).map_err(|error| {
                    io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}"))
                })?;
                let Some(wire) = wire else {
                    return Ok(commits);
                };
                let envelope = IpcEnvelope::decode(&wire).map_err(|error| {
                    io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}"))
                })?;
                if envelope.payload_type == FRAME_COMMIT_PAYLOAD_TYPE {
                    commits += 1;
                }
            }
        });

        write_input(&mut desktop, 1, nagi_abi::INPUT_KEY_UP, true);
        write_input(&mut desktop, 2, INPUT_KEY_DOWN, false);
        write_input(&mut desktop, 3, 0x04, true);
        write_input(&mut desktop, 4, nagi_abi::INPUT_KEY_ESCAPE, true);
        assert!(child.join().unwrap().is_ok());
        assert_eq!(trailing_frame_commits.join().unwrap()?, 0);
        Ok(pixels)
    }

    #[test]
    fn input_event_queue_is_bounded_and_distinguishes_full_from_disconnect() {
        let (sender, receiver) = input_event_channel();
        for sequence in 0..INPUT_EVENT_QUEUE_CAPACITY {
            sender
                .try_send(Ok(Some(key_input(
                    sequence as u64 + 1,
                    INPUT_KEY_DOWN,
                    true,
                ))))
                .unwrap();
        }

        assert!(matches!(
            sender.try_send(Ok(None)),
            Err(TrySendError::Full(_))
        ));
        assert_eq!(receiver.try_recv().unwrap().unwrap().unwrap().sequence, 1);
        sender.try_send(Ok(None)).unwrap();

        let blocked_sender = sender.clone();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let forwarder = thread::spawn(move || {
            started_tx.send(()).unwrap();
            blocked_sender.send(Ok(None))
        });
        started_rx.recv().unwrap();
        drop(receiver);
        assert!(forwarder.join().unwrap().is_err());
        assert!(matches!(
            sender.try_send(Ok(None)),
            Err(TrySendError::Disconnected(_))
        ));
    }

    #[test]
    fn queued_name_typing_is_drawn_in_batches_and_escape_is_not_swallowed() {
        const KEY_N: u16 = 49;
        const KEY_A: u16 = 30;

        let (sender, receiver) = mpsc::channel::<InputWorkerMessage>();
        let mut sequence = 0;
        let mut send = |code, pressed| {
            sequence += 1;
            sender
                .send(Ok(Some(key_input(sequence, code, pressed))))
                .unwrap();
        };
        send(KEY_N, true);
        send(KEY_N, false);
        for _ in 0..40 {
            send(KEY_A, true);
            send(KEY_A, false);
        }
        send(INPUT_KEY_ESCAPE, true);
        sender.send(Ok(None)).unwrap();

        let mut app = FilesApp::new(Location::root());
        let (owner, _server) = UnixStream::pair().unwrap();
        let mut owner = Some(super::owner_view::OwnerView::new(owner));
        let mut committed_names = Vec::new();
        drive_surface(&mut app, &mut owner, &receiver, |_, owner| {
            committed_names.push(
                owner
                    .and_then(|owner| owner.name_input())
                    .map(|(name, _)| name.to_owned()),
            );
            Ok(())
        })
        .unwrap();

        assert!(
            committed_names.len() < 20,
            "{} frames for 40 typed keys: {committed_names:?}",
            committed_names.len()
        );
        assert_eq!(committed_names.last(), Some(&None));
        assert!(
            committed_names
                .iter()
                .flatten()
                .any(|name| name.len() == 40),
            "the complete text was never drawn: {committed_names:?}"
        );
    }

    #[test]
    fn queued_name_is_drawn_before_enter_creates_the_folder() {
        use crate::owner_channel::{
            dispatch, encode_message, read_message, Request, MAX_REPLY, MAX_REQUEST,
        };
        use crate::{
            CapabilityGrant, CapabilityRight, CapabilitySet, FilesService, InMemoryProvider,
        };
        use std::io::Write;

        const KEY_N: u16 = 49;
        const KEY_A: u16 = 30;
        const KEY_ENTER: u16 = 28;

        let rights = CapabilitySet::from_grants(
            [
                CapabilityRight::Enumerate,
                CapabilityRight::Read,
                CapabilityRight::Create,
            ]
            .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let provider = InMemoryProvider::new();
        let (owner_client, mut server) = UnixStream::pair().unwrap();
        let (created_tx, created_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            while let Ok(request) = read_message(&mut server, MAX_REQUEST) {
                if let Request::Create { name, .. } = &request {
                    created_tx.send(name.clone()).unwrap();
                }
                let reply = dispatch(&mut service, request);
                server
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
        });

        let (sender, receiver) = mpsc::channel::<InputWorkerMessage>();
        let mut sequence = 0;
        let mut send = |code, pressed| {
            sequence += 1;
            sender
                .send(Ok(Some(key_input(sequence, code, pressed))))
                .unwrap();
        };
        send(KEY_N, true);
        send(KEY_N, false);
        for _ in 0..40 {
            send(KEY_A, true);
            send(KEY_A, false);
        }
        send(KEY_ENTER, true);
        send(KEY_ENTER, false);
        sender.send(Ok(None)).unwrap();

        let expected = "a".repeat(40);
        let mut app = FilesApp::new(Location::root());
        let mut owner = Some(super::owner_view::OwnerView::new(owner_client));
        let mut drawn = Vec::new();
        drive_surface(&mut app, &mut owner, &receiver, |app, owner| {
            drawn.push((
                owner
                    .and_then(|owner| owner.name_input())
                    .map(|(name, _)| name.to_owned()),
                app.state.entries.len(),
            ));
            Ok(())
        })
        .unwrap();

        drop(owner);
        server.join().unwrap();
        assert_eq!(created_rx.try_recv().unwrap(), expected);
        assert!(drawn.len() < 20, "{} frames: {drawn:?}", drawn.len());
        let complete = drawn
            .iter()
            .position(|(name, entries)| name.as_deref() == Some(expected.as_str()) && *entries == 0)
            .expect("the complete name was drawn before submission");
        let created = drawn
            .iter()
            .position(|(name, entries)| name.is_none() && *entries == 1)
            .expect("the refreshed folder was drawn");
        assert!(complete < created, "{drawn:?}");
    }

    #[test]
    fn focused_arrow_input_reports_only_visible_selection_changes() {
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
        assert_eq!(
            apply_focused_input(&mut app, key_input(1, INPUT_KEY_DOWN, true)),
            InputDisposition::StateChanged
        );
        assert_eq!(app.state.focused, Some(ResourceId(1)));
        assert_eq!(
            app.state.selected.iter().copied().collect::<Vec<_>>(),
            [ResourceId(1)]
        );
        assert_eq!(
            apply_focused_input(&mut app, key_input(2, INPUT_KEY_DOWN, true)),
            InputDisposition::StateChanged
        );
        assert_eq!(app.state.focused, Some(ResourceId(2)));
        assert_eq!(
            apply_focused_input(&mut app, key_input(3, INPUT_KEY_DOWN, true)),
            InputDisposition::Unchanged
        );
        assert_eq!(
            apply_focused_input(&mut app, key_input(4, INPUT_KEY_UP, true)),
            InputDisposition::StateChanged
        );
        assert_eq!(app.state.focused, Some(ResourceId(1)));
        assert_eq!(
            apply_focused_input(&mut app, key_input(5, INPUT_KEY_UP, true)),
            InputDisposition::Unchanged
        );
        assert_eq!(
            apply_focused_input(&mut app, key_input(6, INPUT_KEY_ESCAPE, false)),
            InputDisposition::Unchanged
        );
        assert_eq!(
            apply_focused_input(&mut app, key_input(7, INPUT_KEY_ESCAPE, true)),
            InputDisposition::Close
        );
    }

    /// Runs the product entry against an in-memory owner and returns the first
    /// frame plus one frame per pressed key.
    fn brokered_frames(
        files: &[(String, &[u8])],
        locale: Locale,
        keys: &[u16],
    ) -> io::Result<Vec<Vec<u8>>> {
        use crate::owner_channel::{
            dispatch, encode_message, read_message, MAX_REPLY, MAX_REQUEST,
        };
        use crate::{
            CapabilityGrant, CapabilityRight, CapabilitySet, FilesService, InMemoryProvider,
        };
        use std::io::Write;

        let mut provider = InMemoryProvider::new();
        for (name, contents) in files {
            provider
                .insert_file(&Location::parse(name).unwrap(), contents)
                .unwrap();
        }
        let rights = CapabilitySet::from_grants(
            [CapabilityRight::Enumerate, CapabilityRight::Read]
                .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let (owner_client, mut owner) = UnixStream::pair()?;
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            while let Ok(request) = read_message(&mut owner, MAX_REQUEST) {
                let reply = dispatch(&mut service, request);
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
        });

        let (mut desktop, surface) = UnixStream::pair()?;
        desktop.set_read_timeout(Some(Duration::from_secs(5)))?;
        let ready = surface_ready();
        let payload = ready.encode_payload().unwrap();
        write_frame(
            &mut desktop,
            &routed_event(
                AppId::from_identifier(DESKTOP_ID.as_bytes()),
                AppId::from_identifier(FILES_ID.as_bytes()),
                ready.correlation_id(),
                SURFACE_READY_PAYLOAD_TYPE,
                &payload,
                1,
            ),
        )
        .unwrap();
        let child = thread::spawn(move || {
            super::run_brokered_files_surface_session(surface, locale, owner_client)
        });

        let mut frames = vec![read_committed_frame(&mut desktop)?];
        let mut sequence = 0;
        for code in keys {
            sequence += 1;
            write_input(&mut desktop, sequence, *code, true);
            frames.push(read_committed_frame(&mut desktop)?);
        }
        write_input(&mut desktop, sequence + 1, INPUT_KEY_ESCAPE, true);
        // Escape first leaves an open name editor, so also close the surface.
        drop(desktop);
        let _ = child.join().unwrap();
        server.join().unwrap();
        Ok(frames)
    }

    fn read_committed_frame(desktop: &mut UnixStream) -> io::Result<Vec<u8>> {
        let mut pixels = Vec::new();
        loop {
            let wire = read_frame(desktop)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}")))?
                .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
            let envelope = IpcEnvelope::decode(&wire).unwrap();
            match decode_frame_message(&envelope).unwrap() {
                SurfaceFrameMessage::Begin(_) => pixels.clear(),
                SurfaceFrameMessage::Chunk(chunk) => pixels.extend_from_slice(chunk.pixels),
                SurfaceFrameMessage::Commit(_) => return Ok(pixels),
            }
        }
    }

    fn pixel_is(frame: &[u8], x: usize, y: usize, role: nagi_ui::ColorRole) -> bool {
        let color = nagi_ui::color(nagi_ui::ThemeMode::Light, role);
        let offset = (y * 640 + x) * 4;
        frame[offset..offset + 4] == [color.red, color.green, color.blue, color.alpha]
    }

    /// Rows of the frame where the selected resource row is highlighted,
    /// sampled between the row's frame and its text.
    fn highlighted_lines(frame: &[u8]) -> Vec<usize> {
        (0..480)
            .filter(|y| pixel_is(frame, 175, *y, nagi_ui::ColorRole::Selection))
            .collect()
    }

    #[test]
    fn product_surface_keeps_the_selected_row_visible_while_overlays_are_open() -> io::Result<()> {
        const KEY_R: u16 = 19;
        const KEY_ENTER: u16 = 28;
        const KEY_END: u16 = 107;
        let files: Vec<_> = (0..40)
            .map(|index| {
                (
                    format!("item-{index:02}"),
                    b"1\n2\n3\n4\n5\n6\n7\n".as_slice(),
                )
            })
            .collect();
        let frames = brokered_frames(&files, Locale::JaJp, &[KEY_END, KEY_ENTER, KEY_R])?;
        assert!(highlighted_lines(&frames[0]).is_empty());
        for (frame, screen) in frames[1..].iter().zip(["list", "preview", "rename"]) {
            let lines = highlighted_lines(frame);
            assert_eq!(lines.len(), 16, "{screen}: whole row, inside its frame");
            assert_eq!(lines[15] - lines[0], 15, "{screen}: one contiguous row");
        }
        Ok(())
    }

    #[test]
    fn product_surface_explains_an_empty_folder() -> io::Result<()> {
        let mut messages = Vec::new();
        for locale in [Locale::EnUs, Locale::JaJp] {
            let frames = brokered_frames(&[], locale, &[])?;
            let message: Vec<_> = (44..64)
                .flat_map(|y| (172..440).map(move |x| (x, y)))
                .filter(|(x, y)| pixel_is(&frames[0], *x, *y, nagi_ui::ColorRole::TextSecondary))
                .collect();
            assert!(!message.is_empty(), "{locale:?}");
            messages.push(message);
        }
        assert_ne!(messages[0], messages[1]);
        Ok(())
    }
}
