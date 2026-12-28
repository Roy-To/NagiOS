//! Settings app adapter for the Desktop-owned copied-frame surface contract.
//!
//! The app renders into its own fixed logical surface and copies RGBA8 pixels
//! to the caller's buffer. The Desktop/C2 layer owns NIPC transport, the
//! surface lease, focus routing, and C1 Session/C3 process-generation binding.
//! The semantic input type below is app-local; it is not a wire or authority
//! type and must only be constructed from C2's already-authorized focused
//! surface channel.

use super::{
    panel::{SettingsAction, SettingsPanel},
    preferences::Preferences,
    runtime::{PreferencesPersistence, SettingsRuntime, SettingsSession},
};
use crate::ui::Painter;
use libnagi::{
    InputEvent, INPUT_BUTTON_PRIMARY, INPUT_EVENT_KEY, INPUT_KEY_DOWN, INPUT_KEY_ENTER,
    INPUT_KEY_ESCAPE, INPUT_KEY_SPACE, INPUT_KEY_TAB, INPUT_KEY_UP, SURFACE_HEIGHT, SURFACE_WIDTH,
};
use nagi_desktop_surface_contract::{
    SurfaceClient, SurfaceClientConfig, SurfaceClientError, SurfaceError, SurfaceInputEvent,
    SurfaceInputKind,
};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;

pub(crate) const SETTINGS_SURFACE_WIDTH: usize = SURFACE_WIDTH as usize;
pub(crate) const SETTINGS_SURFACE_HEIGHT: usize = SURFACE_HEIGHT as usize;
pub(crate) const SETTINGS_SURFACE_RGBA8_BYTES: usize =
    SETTINGS_SURFACE_WIDTH * SETTINGS_SURFACE_HEIGHT * 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsSurfaceInput {
    FocusNext,
    FocusPrevious,
    Activate,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsSurfaceAction {
    Ignored,
    Redraw(Preferences),
    Close,
    PasswordChangeRequested,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SurfaceRenderError {
    WrongBufferLength { expected: usize, actual: usize },
}

#[derive(Debug)]
pub(crate) enum SettingsSurfaceAdapterError {
    Client(SurfaceClientError),
    Render(SurfaceRenderError),
}

impl From<SurfaceClientError> for SettingsSurfaceAdapterError {
    fn from(error: SurfaceClientError) -> Self {
        Self::Client(error)
    }
}

impl From<SurfaceRenderError> for SettingsSurfaceAdapterError {
    fn from(error: SurfaceRenderError) -> Self {
        Self::Render(error)
    }
}

pub(crate) struct SettingsSurface<'a, S: PreferencesPersistence> {
    session: SettingsSession<'a, S>,
    panel: SettingsPanel,
}

impl<'a, S: PreferencesPersistence> SettingsSurface<'a, S> {
    pub(crate) fn open(runtime: SettingsRuntime<'a, S>) -> Self {
        // Keep the Desktop language for an unavailable owner. The session
        // remains read-only until a successful reload.
        let locale = runtime.pre_login_locale;
        let session = SettingsSession::open_with_unavailable_locale(runtime, locale);
        let panel = session.panel();
        Self { session, panel }
    }

    pub(crate) fn preferences(&self) -> Preferences {
        self.session.preferences()
    }

    /// Accept a focus-routed semantic command from the Desktop surface owner.
    /// Password bytes and arbitrary key/text events cannot be represented by
    /// this app-facing type; a request to change credentials returns to C1.
    pub(crate) fn handle_focused_input(
        &mut self,
        input: SettingsSurfaceInput,
    ) -> SettingsSurfaceAction {
        let code = match input {
            SettingsSurfaceInput::FocusNext => INPUT_KEY_TAB,
            SettingsSurfaceInput::FocusPrevious => INPUT_KEY_UP,
            SettingsSurfaceInput::Activate => INPUT_KEY_ENTER,
            SettingsSurfaceInput::Cancel => INPUT_KEY_ESCAPE,
        };
        let event = InputEvent {
            event_type: INPUT_EVENT_KEY,
            code,
            value: 1,
        };
        let action = self.panel.on_key(event);
        self.apply_panel_action(action)
    }

    fn handle_surface_input(&mut self, event: SurfaceInputEvent) -> SettingsSurfaceAction {
        match event.kind {
            SurfaceInputKind::Key {
                code,
                pressed: true,
            } => {
                let input = match code {
                    INPUT_KEY_TAB | INPUT_KEY_DOWN => SettingsSurfaceInput::FocusNext,
                    INPUT_KEY_UP => SettingsSurfaceInput::FocusPrevious,
                    INPUT_KEY_ENTER | INPUT_KEY_SPACE => SettingsSurfaceInput::Activate,
                    INPUT_KEY_ESCAPE => SettingsSurfaceInput::Cancel,
                    _ => return SettingsSurfaceAction::Ignored,
                };
                self.handle_focused_input(input)
            }
            SurfaceInputKind::Key { pressed: false, .. } => SettingsSurfaceAction::Ignored,
            SurfaceInputKind::PointerMotion { x, y } => {
                let action = self.panel.on_pointer_motion(x, y);
                self.apply_panel_action(action)
            }
            SurfaceInputKind::PointerButton {
                button: INPUT_BUTTON_PRIMARY,
                pressed: true,
                x,
                y,
            } => {
                let action = self.panel.on_primary_pointer_button(x, y);
                self.apply_panel_action(action)
            }
            SurfaceInputKind::PointerButton { .. } | SurfaceInputKind::PointerWheel { .. } => {
                SettingsSurfaceAction::Ignored
            }
        }
    }

    fn apply_panel_action(&mut self, action: SettingsAction) -> SettingsSurfaceAction {
        match action {
            SettingsAction::Ignored => SettingsSurfaceAction::Ignored,
            SettingsAction::Redraw => SettingsSurfaceAction::Redraw(self.preferences()),
            SettingsAction::Close => SettingsSurfaceAction::Close,
            SettingsAction::ChangePassword => SettingsSurfaceAction::PasswordChangeRequested,
            action @ (SettingsAction::Save(_)
            | SettingsAction::SaveProfileChoice(_)
            | SettingsAction::Reload) => {
                self.session.update(action, &mut self.panel);
                SettingsSurfaceAction::Redraw(self.preferences())
            }
        }
    }

    /// Copy the app's current Settings image into a fixed-size RGBA8 buffer.
    /// The Desktop's shared surface contract wraps this copied frame in its
    /// bounded begin/chunk/commit NIPC sequence.
    pub(crate) fn copy_rgba8_frame(&self, output: &mut [u8]) -> Result<(), SurfaceRenderError> {
        if output.len() != SETTINGS_SURFACE_RGBA8_BYTES {
            return Err(SurfaceRenderError::WrongBufferLength {
                expected: SETTINGS_SURFACE_RGBA8_BYTES,
                actual: output.len(),
            });
        }

        let mut pixels = vec![0_u32; SETTINGS_SURFACE_WIDTH * SETTINGS_SURFACE_HEIGHT];
        self.panel.render(&mut Painter::new(&mut pixels));
        for (pixel, rgba) in pixels
            .into_iter()
            .zip(output.chunks_exact_mut(core::mem::size_of::<u32>()))
        {
            rgba.copy_from_slice(&pixel.to_le_bytes());
        }
        Ok(())
    }
}

/// Settings app binding for a caller-supplied Desktop-owned surface stream.
/// The caller supplies the stream and route identifiers; this adapter does
/// not create, authenticate, or claim a production C3 channel, nor does it
/// create C1/C3 authority.
pub(crate) struct SettingsSurfaceClient<'a, P: PreferencesPersistence, S> {
    surface: SettingsSurface<'a, P>,
    client: SurfaceClient<S>,
    frame: Vec<u8>,
}

impl<'a, P: PreferencesPersistence, S: Read + Write> SettingsSurfaceClient<'a, P, S> {
    pub(crate) fn connect(
        runtime: SettingsRuntime<'a, P>,
        stream: S,
        config: SurfaceClientConfig,
    ) -> Result<Self, SettingsSurfaceAdapterError> {
        let client = SurfaceClient::new(stream, config);
        Self::connect_with_client(runtime, client)
    }

    fn connect_with_client(
        runtime: SettingsRuntime<'a, P>,
        mut client: SurfaceClient<S>,
    ) -> Result<Self, SettingsSurfaceAdapterError> {
        let ready = client.initialize()?;
        if ready.max_width < SETTINGS_SURFACE_WIDTH as u16
            || ready.max_height < SETTINGS_SURFACE_HEIGHT as u16
        {
            return Err(SettingsSurfaceAdapterError::Client(
                SurfaceClientError::Contract(SurfaceError::InvalidFrameSize),
            ));
        }
        Ok(Self {
            surface: SettingsSurface::open(runtime),
            client,
            frame: vec![0; SETTINGS_SURFACE_RGBA8_BYTES],
        })
    }

    /// Send one complete current Settings frame using C2's bounded NIPC client.
    pub(crate) fn present_frame(&mut self) -> Result<u64, SettingsSurfaceAdapterError> {
        self.surface.copy_rgba8_frame(&mut self.frame)?;
        Ok(self.client.present_frame(
            SETTINGS_SURFACE_WIDTH as u16,
            SETTINGS_SURFACE_HEIGHT as u16,
            &self.frame,
        )?)
    }

    /// Blocking receive over the pinned C2 client API. Return `None` when the
    /// peer closes the channel; protocol, route, and stale-generation errors
    /// propagate. This adapter does not establish Session/C3 revoke delivery.
    pub(crate) fn receive_input(
        &mut self,
    ) -> Result<Option<SettingsSurfaceAction>, SettingsSurfaceAdapterError> {
        let Some(event) = self.client.receive_input_event()? else {
            return Ok(None);
        };
        Ok(Some(self.surface.handle_surface_input(event)))
    }
}

#[cfg(unix)]
impl<'a, P: PreferencesPersistence> SettingsSurfaceClient<'a, P, UnixStream> {
    /// Bootstrap the product Settings app from its C3-inherited Desktop stream.
    /// The Desktop-assigned correlation ID is retained by the C2 client for
    /// the first frame and all following surface messages.
    pub(crate) fn connect_from_inherited(
        runtime: SettingsRuntime<'a, P>,
        stream: UnixStream,
        app_identifier: &[u8],
    ) -> Result<Self, SettingsSurfaceAdapterError> {
        let (client, _ready) = SurfaceClient::from_inherited_stream(stream, app_identifier)?;
        Self::connect_with_client(runtime, client)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_store::{
        preferences::{PreferencesError, ReadPreferences},
        runtime::PasswordResult,
    };
    use nagi_desktop_surface_contract::{
        decode_frame_message, FrameBegin, SurfaceFrameMessage, SurfaceReady,
        INPUT_EVENT_PAYLOAD_TYPE, MAX_SURFACE_HEIGHT, MAX_SURFACE_WIDTH,
        SURFACE_READY_PAYLOAD_TYPE,
    };
    use nagi_localization::Locale;
    use nagi_nipc_v1_stream_candidate::{read_frame, write_frame};
    use nagi_persistence_contract::Revision;
    use nagi_sdk::{
        app_contract::{
            CorrelationId, IpcEnvelope, MessageKind, OrderingMetadata, IPC_PROTOCOL_VERSION,
        },
        AppId,
    };
    use nagi_ui::ThemeMode;
    #[cfg(unix)]
    use std::os::unix::net::UnixStream;
    use std::{cell::RefCell, io, io::Cursor, rc::Rc};

    struct TestSurfaceStream {
        incoming: Cursor<Vec<u8>>,
        outgoing: Rc<RefCell<Vec<u8>>>,
    }

    impl Read for TestSurfaceStream {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            self.incoming.read(output)
        }
    }

    impl Write for TestSurfaceStream {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.outgoing.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn route_ids() -> (AppId, AppId, CorrelationId, SurfaceClientConfig) {
        let app_id = AppId::from_identifier(b"org.nagi.settings");
        let desktop_id = AppId::from_identifier(b"org.nagi.desktop");
        let correlation_id = CorrelationId([0x53; 16]);
        let config = SurfaceClientConfig {
            app_id,
            desktop_id,
            correlation_id,
        };
        (app_id, desktop_id, correlation_id, config)
    }

    fn append_desktop_event(
        incoming: &mut Vec<u8>,
        app_id: AppId,
        desktop_id: AppId,
        correlation_id: CorrelationId,
        payload_type: &'static str,
        payload: &[u8],
        sequence: u64,
    ) {
        let envelope = IpcEnvelope {
            protocol_version: IPC_PROTOCOL_VERSION,
            source: desktop_id,
            destination: Some(app_id),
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
        write_frame(incoming, &envelope).unwrap();
    }

    fn append_ready(
        incoming: &mut Vec<u8>,
        app_id: AppId,
        desktop_id: AppId,
        correlation_id: CorrelationId,
        ready: SurfaceReady,
    ) {
        let payload = ready.encode_payload().unwrap();
        append_desktop_event(
            incoming,
            app_id,
            desktop_id,
            correlation_id,
            SURFACE_READY_PAYLOAD_TYPE,
            &payload,
            1,
        );
    }

    fn append_input(
        incoming: &mut Vec<u8>,
        app_id: AppId,
        desktop_id: AppId,
        correlation_id: CorrelationId,
        surface_id: u64,
        surface_generation: u64,
        sequence: u64,
        kind: SurfaceInputKind,
    ) {
        let event = SurfaceInputEvent {
            surface_id,
            surface_generation,
            focus_generation: 1,
            sequence,
            kind,
        };
        let payload = event.encode_payload().unwrap();
        append_desktop_event(
            incoming,
            app_id,
            desktop_id,
            correlation_id,
            INPUT_EVENT_PAYLOAD_TYPE,
            &payload,
            sequence + 1,
        );
    }

    #[derive(Default)]
    struct Persisted {
        preferences: Option<Preferences>,
        writes: usize,
    }

    struct TestStore(Rc<RefCell<Persisted>>);

    impl PreferencesPersistence for TestStore {
        fn reload(&mut self) -> Result<ReadPreferences, PreferencesError> {
            Ok(match self.0.borrow().preferences {
                Some(preferences) => ReadPreferences::Restored {
                    preferences,
                    invalid_locale: false,
                    invalid_theme: false,
                },
                None => ReadPreferences::Missing,
            })
        }

        fn save(&mut self, preferences: Preferences) -> Result<Revision, PreferencesError> {
            let mut persisted = self.0.borrow_mut();
            persisted.writes += 1;
            persisted.preferences = Some(preferences);
            Ok(Revision::new(persisted.writes as u64).unwrap())
        }
    }

    fn open_store(
        state: Rc<RefCell<Persisted>>,
    ) -> impl FnMut() -> Result<TestStore, PreferencesError> {
        move || Ok(TestStore(state.clone()))
    }

    #[test]
    #[cfg(unix)]
    fn initial_frame_uses_desktop_assigned_correlation_id() {
        let (app_id, desktop_id, _, _) = route_ids();
        let ready = SurfaceReady {
            surface_id: 9,
            surface_generation: 4,
            max_width: MAX_SURFACE_WIDTH,
            max_height: MAX_SURFACE_HEIGHT,
        };
        let assigned_correlation_id = ready.correlation_id();
        let mut incoming = Vec::new();
        append_ready(
            &mut incoming,
            app_id,
            desktop_id,
            assigned_correlation_id,
            ready,
        );
        let (mut desktop_stream, app_stream) = UnixStream::pair().unwrap();
        desktop_stream.write_all(&incoming).unwrap();

        let persisted = Rc::new(RefCell::new(Persisted::default()));
        let mut open = open_store(persisted);
        let mut mirror = |_| Ok(());
        let mut change = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
        let runtime = SettingsRuntime {
            pre_login_locale: Locale::EnUs,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change,
        };
        let mut surface = SettingsSurfaceClient::connect_from_inherited(
            runtime,
            app_stream,
            b"org.nagi.settings",
        )
        .unwrap();
        let desktop_receiver = std::thread::spawn(move || {
            let mut first_correlation_id = None;
            loop {
                let wire = read_frame(&mut desktop_stream).unwrap().unwrap();
                let envelope = IpcEnvelope::decode(&wire).unwrap();
                if let Some(expected) = first_correlation_id {
                    assert_eq!(envelope.correlation_id, expected);
                } else {
                    first_correlation_id = Some(envelope.correlation_id);
                }
                let message = decode_frame_message(&envelope).unwrap();
                if matches!(&message, SurfaceFrameMessage::Commit(_)) {
                    break first_correlation_id.unwrap();
                }
            }
        });
        surface.present_frame().unwrap();
        assert_eq!(desktop_receiver.join().unwrap(), assigned_correlation_id);
    }

    thread_local! {
        static PASSWORD_CALLS: RefCell<usize> = const { RefCell::new(0) };
    }

    fn record_password_change(_: &[u8], _: &[u8]) -> PasswordResult {
        PASSWORD_CALLS.with(|calls| *calls.borrow_mut() += 1);
        PasswordResult::Changed
    }

    #[test]
    fn focused_settings_input_uses_semantic_commands_and_leaves_passwords_to_c1() {
        let persisted = Rc::new(RefCell::new(Persisted::default()));
        let mut open = open_store(persisted.clone());
        let mut mirror = |_| Ok(());
        PASSWORD_CALLS.with(|calls| *calls.borrow_mut() = 0);
        let mut change = record_password_change;
        let mut surface = SettingsSurface::open(SettingsRuntime {
            pre_login_locale: Locale::EnUs,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change,
        });

        for _ in 0..3 {
            assert_eq!(
                surface.handle_focused_input(SettingsSurfaceInput::FocusNext),
                SettingsSurfaceAction::Redraw(surface.preferences())
            );
        }
        assert_eq!(
            surface.handle_focused_input(SettingsSurfaceInput::Activate),
            SettingsSurfaceAction::Redraw(Preferences {
                locale: Locale::EnUs,
                theme: ThemeMode::Dark,
            })
        );
        assert_eq!(persisted.borrow().writes, 1);
        assert_eq!(
            surface.handle_focused_input(SettingsSurfaceInput::FocusNext),
            SettingsSurfaceAction::Redraw(surface.preferences())
        );
        assert_eq!(
            surface.handle_focused_input(SettingsSurfaceInput::Activate),
            SettingsSurfaceAction::PasswordChangeRequested
        );
        assert_eq!(PASSWORD_CALLS.with(|calls| *calls.borrow()), 0);
        assert_eq!(persisted.borrow().writes, 1);
    }

    #[test]
    fn copied_frame_has_fixed_rgba8_size_and_matches_the_native_settings_surface() {
        let persisted = Rc::new(RefCell::new(Persisted::default()));
        let mut open = open_store(persisted.clone());
        let mut mirror = |_| Ok(());
        let mut change = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
        let surface = SettingsSurface::open(SettingsRuntime {
            pre_login_locale: Locale::JaJp,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change,
        });

        let mut copied = vec![0_u8; SETTINGS_SURFACE_RGBA8_BYTES];
        assert_eq!(surface.copy_rgba8_frame(&mut copied), Ok(()));
        assert_eq!(
            copied.len(),
            SETTINGS_SURFACE_WIDTH * SETTINGS_SURFACE_HEIGHT * 4
        );
        assert!(copied.len() <= 256 * 1024);
        assert!(copied
            .chunks_exact(4)
            .any(|pixel| pixel.iter().any(|byte| *byte != 0)));

        let mut native_pixels = vec![0_u32; SETTINGS_SURFACE_WIDTH * SETTINGS_SURFACE_HEIGHT];
        surface.panel.render(&mut Painter::new(&mut native_pixels));
        for (pixel, copied_pixel) in native_pixels.into_iter().zip(copied.chunks_exact(4)) {
            let expected = pixel.to_le_bytes();
            assert_eq!(copied_pixel, expected.as_slice());
        }

        let mut short = vec![0_u8; SETTINGS_SURFACE_RGBA8_BYTES - 1];
        assert_eq!(
            surface.copy_rgba8_frame(&mut short),
            Err(SurfaceRenderError::WrongBufferLength {
                expected: SETTINGS_SURFACE_RGBA8_BYTES,
                actual: SETTINGS_SURFACE_RGBA8_BYTES - 1,
            })
        );

        assert_eq!(
            surface.preferences(),
            Preferences {
                locale: Locale::JaJp,
                theme: ThemeMode::Light,
            }
        );
    }

    #[test]
    fn shared_surface_client_presents_frames_and_routes_only_supported_settings_input() {
        let (app_id, desktop_id, correlation_id, config) = route_ids();
        let ready = SurfaceReady {
            surface_id: 71,
            surface_generation: 12,
            max_width: MAX_SURFACE_WIDTH,
            max_height: MAX_SURFACE_HEIGHT,
        };
        let mut incoming = Vec::new();
        append_ready(&mut incoming, app_id, desktop_id, correlation_id, ready);
        let input_events = [
            SurfaceInputKind::Key {
                code: INPUT_KEY_TAB,
                pressed: true,
            },
            SurfaceInputKind::Key {
                code: INPUT_KEY_ENTER,
                pressed: true,
            },
            SurfaceInputKind::PointerMotion { x: 20, y: 87 },
            SurfaceInputKind::PointerButton {
                button: INPUT_BUTTON_PRIMARY,
                pressed: true,
                x: 20,
                y: 87,
            },
            SurfaceInputKind::Key {
                code: INPUT_KEY_TAB,
                pressed: true,
            },
            SurfaceInputKind::Key {
                code: INPUT_KEY_ENTER,
                pressed: true,
            },
        ];
        for (index, kind) in input_events.into_iter().enumerate() {
            append_input(
                &mut incoming,
                app_id,
                desktop_id,
                correlation_id,
                ready.surface_id,
                ready.surface_generation,
                index as u64 + 1,
                kind,
            );
        }
        append_input(
            &mut incoming,
            app_id,
            desktop_id,
            correlation_id,
            ready.surface_id,
            ready.surface_generation + 1,
            7,
            SurfaceInputKind::Key {
                code: INPUT_KEY_ENTER,
                pressed: true,
            },
        );

        let persisted = Rc::new(RefCell::new(Persisted::default()));
        let mut open = open_store(persisted.clone());
        let mut mirror = |_| Ok(());
        PASSWORD_CALLS.with(|calls| *calls.borrow_mut() = 0);
        let mut change = record_password_change;
        let runtime = SettingsRuntime {
            pre_login_locale: Locale::EnUs,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change,
        };
        let outgoing = Rc::new(RefCell::new(Vec::new()));
        let stream = TestSurfaceStream {
            incoming: Cursor::new(incoming),
            outgoing: outgoing.clone(),
        };
        let mut surface = SettingsSurfaceClient::connect(runtime, stream, config).unwrap();

        assert_eq!(surface.present_frame().unwrap(), 1);
        assert!(matches!(
            surface.receive_input().unwrap(),
            Some(SettingsSurfaceAction::Redraw(_))
        ));
        assert_eq!(
            surface.receive_input().unwrap(),
            Some(SettingsSurfaceAction::Redraw(Preferences {
                locale: Locale::JaJp,
                theme: ThemeMode::Light,
            }))
        );
        assert!(matches!(
            surface.receive_input().unwrap(),
            Some(SettingsSurfaceAction::Redraw(_))
        ));
        assert_eq!(
            surface.receive_input().unwrap(),
            Some(SettingsSurfaceAction::Redraw(Preferences {
                locale: Locale::JaJp,
                theme: ThemeMode::Dark,
            }))
        );
        assert!(matches!(
            surface.receive_input().unwrap(),
            Some(SettingsSurfaceAction::Redraw(_))
        ));
        assert_eq!(
            surface.receive_input().unwrap(),
            Some(SettingsSurfaceAction::PasswordChangeRequested)
        );
        assert_eq!(persisted.borrow().writes, 2);
        assert_eq!(
            persisted.borrow().preferences,
            Some(Preferences {
                locale: Locale::JaJp,
                theme: ThemeMode::Dark,
            })
        );
        assert_eq!(PASSWORD_CALLS.with(|calls| *calls.borrow()), 0);
        assert!(matches!(
            surface.receive_input(),
            Err(SettingsSurfaceAdapterError::Client(
                SurfaceClientError::Contract(SurfaceError::StaleInputEvent)
            ))
        ));
        assert!(matches!(
            surface.receive_input(),
            Err(SettingsSurfaceAdapterError::Client(
                SurfaceClientError::ChannelPoisoned
            ))
        ));

        let mut output = Cursor::new(outgoing.borrow().clone());
        let begin_wire = read_frame(&mut output).unwrap().unwrap();
        let chunk_wire = read_frame(&mut output).unwrap().unwrap();
        let commit_wire = read_frame(&mut output).unwrap().unwrap();
        assert!(read_frame(&mut output).unwrap().is_none());
        let begin_envelope = IpcEnvelope::decode(&begin_wire).unwrap();
        let chunk_envelope = IpcEnvelope::decode(&chunk_wire).unwrap();
        let commit_envelope = IpcEnvelope::decode(&commit_wire).unwrap();
        assert_eq!(
            decode_frame_message(&begin_envelope),
            Ok(SurfaceFrameMessage::Begin(FrameBegin {
                surface_id: ready.surface_id,
                surface_generation: ready.surface_generation,
                frame_id: 1,
                width: SETTINGS_SURFACE_WIDTH as u16,
                height: SETTINGS_SURFACE_HEIGHT as u16,
            }))
        );
        let SurfaceFrameMessage::Chunk(chunk) = decode_frame_message(&chunk_envelope).unwrap()
        else {
            panic!("expected a copied Settings frame chunk");
        };
        assert_eq!(chunk.surface_id, ready.surface_id);
        assert_eq!(chunk.surface_generation, ready.surface_generation);
        assert_eq!(chunk.offset, 0);
        assert_eq!(chunk.pixels.len(), SETTINGS_SURFACE_RGBA8_BYTES);
        assert!(matches!(
            decode_frame_message(&commit_envelope),
            Ok(SurfaceFrameMessage::Commit(commit))
                if commit.surface_id == ready.surface_id
                    && commit.surface_generation == ready.surface_generation
                    && commit.frame_id == 1
        ));
    }

    #[test]
    fn closed_channel_stops_input_and_too_small_assignment_rejects_before_render() {
        let (app_id, desktop_id, correlation_id, config) = route_ids();
        let ready = SurfaceReady {
            surface_id: 9,
            surface_generation: 4,
            max_width: MAX_SURFACE_WIDTH,
            max_height: MAX_SURFACE_HEIGHT,
        };
        let mut incoming = Vec::new();
        append_ready(&mut incoming, app_id, desktop_id, correlation_id, ready);
        let persisted = Rc::new(RefCell::new(Persisted::default()));
        let mut open = open_store(persisted.clone());
        let mut mirror = |_| Ok(());
        let mut change = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
        let mut surface = SettingsSurfaceClient::connect(
            SettingsRuntime {
                pre_login_locale: Locale::EnUs,
                open: &mut open,
                mirror_locale: &mut mirror,
                change_password: &mut change,
            },
            TestSurfaceStream {
                incoming: Cursor::new(incoming),
                outgoing: Rc::new(RefCell::new(Vec::new())),
            },
            config,
        )
        .unwrap();
        assert_eq!(surface.receive_input().unwrap(), None);
        assert!(matches!(
            surface.receive_input(),
            Err(SettingsSurfaceAdapterError::Client(
                SurfaceClientError::ChannelPoisoned
            ))
        ));

        let (app_id, desktop_id, correlation_id, config) = route_ids();
        let undersized = SurfaceReady {
            surface_id: 10,
            surface_generation: 5,
            max_width: SETTINGS_SURFACE_WIDTH as u16 - 1,
            max_height: SETTINGS_SURFACE_HEIGHT as u16,
        };
        let mut incoming = Vec::new();
        append_ready(
            &mut incoming,
            app_id,
            desktop_id,
            correlation_id,
            undersized,
        );
        let outgoing = Rc::new(RefCell::new(Vec::new()));
        let mut open = open_store(persisted);
        let mut mirror = |_| Ok(());
        let mut change = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
        assert!(matches!(
            SettingsSurfaceClient::connect(
                SettingsRuntime {
                    pre_login_locale: Locale::EnUs,
                    open: &mut open,
                    mirror_locale: &mut mirror,
                    change_password: &mut change,
                },
                TestSurfaceStream {
                    incoming: Cursor::new(incoming),
                    outgoing: outgoing.clone(),
                },
                config,
            ),
            Err(SettingsSurfaceAdapterError::Client(
                SurfaceClientError::Contract(SurfaceError::InvalidFrameSize)
            ))
        ));
        assert!(outgoing.borrow().is_empty());
    }
}
