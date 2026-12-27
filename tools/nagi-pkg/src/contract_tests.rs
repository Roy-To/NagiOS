use crate::app_manifest::load_manifest;
use nagi_sdk::app_contract::{
    invoke_graceful_shutdown, resolve_capabilities, restore_state, validate_intent, AppError,
    AppIdentity, AppOrigin, AppRegistry, AppStateBackend, AppStateNamespace, AppStateVersion,
    CapabilityDecision, CapabilityRequest, CapabilityResolver, CorrelationId, DeepLink, ErrorCode,
    ErrorEnvelope, GracefulShutdownHook, Intent, IntentDeclaration, IpcEnvelope, LifecycleEvent,
    LifecycleEventKind, LifecycleMachine, LifecycleState, MessageKind, OrderingMetadata, RequestId,
    RestoreKind, ResumeTarget, StateLoad, StateMigrator, IPC_PROTOCOL_VERSION,
};
use nagi_sdk::{AppId, AppSessionId, NodeId};
use std::path::PathBuf;

use nagi_package::{build_xapp, PackageView, MAX_PACKAGE_BYTES, SIGNATURE_BYTES};

#[test]
fn displayed_paths_escape_terminal_controls_and_keep_ordinary_unicode() {
    let path = PathBuf::from("out/日本語\\folder\nPASS\r\t\u{1b}[2J\u{2028}tail");

    let displayed = super::display_path(&path);

    assert_eq!(
        displayed,
        "out/日本語\\folder\\nPASS\\r\\t\\u{1b}[2J\\u{2028}tail"
    );
    assert!(!displayed
        .chars()
        .any(|character| character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')));
}

struct GrantAllDeclared;

impl CapabilityResolver for GrantAllDeclared {
    fn resolve(
        &mut self,
        _app_id: AppId,
        requested: &[CapabilityRequest<'_>],
    ) -> Result<CapabilityDecision, AppError> {
        assert!(!requested.is_empty());
        Ok(CapabilityDecision::Resolved)
    }
}

#[derive(Default)]
struct TestState {
    version: Option<AppStateVersion>,
    bytes: Vec<u8>,
}

impl AppStateBackend for TestState {
    fn load(
        &mut self,
        _namespace: AppStateNamespace,
        output: &mut [u8],
    ) -> Result<StateLoad, AppError> {
        let Some(version) = self.version else {
            return Ok(StateLoad::Missing);
        };
        if self.bytes.len() > output.len() {
            return Err(AppError::new(ErrorCode::BufferTooSmall));
        }
        output[..self.bytes.len()].copy_from_slice(&self.bytes);
        Ok(StateLoad::Loaded {
            version,
            length: self.bytes.len(),
        })
    }

    fn save(
        &mut self,
        _namespace: AppStateNamespace,
        version: AppStateVersion,
        bytes: &[u8],
    ) -> Result<(), AppError> {
        self.bytes = bytes.to_vec();
        self.version = Some(version);
        Ok(())
    }

    fn reset(&mut self, _namespace: AppStateNamespace) -> Result<(), AppError> {
        self.bytes.clear();
        self.version = None;
        Ok(())
    }
}

struct NoMigration;

impl StateMigrator for NoMigration {
    fn migrate(
        &self,
        _namespace: AppStateNamespace,
        _from: AppStateVersion,
        _to: AppStateVersion,
        _source: &[u8],
        _destination: &mut [u8],
    ) -> Result<usize, AppError> {
        Err(AppError::new(ErrorCode::StateMigrationFailed))
    }
}

fn event(kind: LifecycleEventKind) -> LifecycleEvent {
    LifecycleEvent {
        kind,
        session_id: AppSessionId(12),
        node_id: Some(NodeId(4)),
        sequence: None,
    }
}

#[test]
fn public_contract_runs_manifest_to_intent_state_and_shutdown_flow() {
    let notes = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../sdk/rust/fixtures/manifests/notes.json");
    let manifest = load_manifest(&notes).expect("notes contract manifest");

    let mut registry_slots = [None; 4];
    let mut registry = AppRegistry::new(&mut registry_slots);
    let identity = AppIdentity::new(
        &manifest.identifier,
        &manifest.version,
        manifest.origin,
        manifest.publisher_id.as_deref(),
    )
    .expect("validated app identity");
    registry
        .register(identity)
        .expect("fixture app registration");
    assert_eq!(registry.lookup(manifest.app_id), Some(identity));
    assert_eq!(registry.len(), 1);

    let capabilities = [CapabilityRequest {
        id: "storage.read",
        purpose_key: Some("notes.read_purpose"),
    }];
    let decision = resolve_capabilities(&mut GrantAllDeclared, manifest.app_id, &capabilities)
        .expect("external resolver decision");
    assert_eq!(decision, CapabilityDecision::Resolved);

    let mut lifecycle = LifecycleMachine::new();
    assert_eq!(lifecycle.state(), LifecycleState::Registered);
    lifecycle
        .apply(event(LifecycleEventKind::LaunchRequested))
        .unwrap();
    lifecycle
        .apply(event(LifecycleEventKind::CapabilitiesResolved(decision)))
        .unwrap();
    lifecycle.apply(event(LifecycleEventKind::Ready)).unwrap();
    lifecycle
        .apply(event(LifecycleEventKind::Activate))
        .unwrap();
    assert_eq!(lifecycle.state(), LifecycleState::Foreground);

    let declaration = IntentDeclaration {
        id: "notes.open-note",
        version: 1,
        payload_type: "nagi.note-reference@1",
        route_id: Some("open-note"),
    };
    let intent = Intent {
        id: declaration.id,
        version: declaration.version,
        target_app: Some(manifest.app_id),
        source_app: AppId::from_identifier(b"com.nagi.sdk-fixture.activity"),
        correlation_id: CorrelationId([3; 16]),
        payload_type: declaration.payload_type,
        payload: b"opaque-note-object-id",
        deep_link: Some(DeepLink::parse("nagi://com.nagi.sdk-fixture.notes/open-note").unwrap()),
    };
    validate_intent(&intent, &manifest.identifier, &[declaration]).unwrap();

    let namespace = AppStateNamespace {
        app_id: manifest.app_id,
        session_id: Some(AppSessionId(12)),
    };
    let mut state = TestState::default();
    let mut scratch = [0_u8; 128];
    let mut restored = [0_u8; 128];
    let missing = restore_state(
        &mut state,
        &NoMigration,
        namespace,
        AppStateVersion(2),
        AppStateVersion(1),
        &mut scratch,
        &mut restored,
    )
    .unwrap();
    assert_eq!(missing.kind, RestoreKind::Missing);
    state
        .save(namespace, AppStateVersion(2), b"last-open-note")
        .unwrap();
    lifecycle
        .apply(event(LifecycleEventKind::Suspended {
            checkpoint: Some(8),
        }))
        .unwrap();
    lifecycle
        .apply(event(LifecycleEventKind::Resumed {
            target: ResumeTarget::Foreground,
            checkpoint: Some(8),
        }))
        .unwrap();
    let restored_state = restore_state(
        &mut state,
        &NoMigration,
        namespace,
        AppStateVersion(2),
        AppStateVersion(1),
        &mut scratch,
        &mut restored,
    )
    .unwrap();
    assert_eq!(restored_state.kind, RestoreKind::Restored);
    assert_eq!(&restored[..restored_state.length], b"last-open-note");
    lifecycle
        .apply(event(LifecycleEventKind::TerminationRequested))
        .unwrap();
    struct ShutdownHook(bool);
    impl GracefulShutdownHook for ShutdownHook {
        fn on_termination_requested(&mut self, shutdown: LifecycleEvent) -> Result<(), AppError> {
            assert_eq!(shutdown.session_id, AppSessionId(12));
            self.0 = true;
            Ok(())
        }
    }
    let mut shutdown_hook = ShutdownHook(false);
    invoke_graceful_shutdown(
        &mut shutdown_hook,
        event(LifecycleEventKind::TerminationRequested),
    )
    .unwrap();
    assert!(shutdown_hook.0);
    lifecycle
        .apply(event(LifecycleEventKind::ShutdownHookCompleted))
        .unwrap();
    lifecycle
        .apply(event(LifecycleEventKind::Terminated))
        .unwrap();
    assert_eq!(lifecycle.state(), LifecycleState::Terminated);
}

#[test]
fn first_party_identity_has_no_undeclared_intent_or_capability_path() {
    let notes = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../sdk/rust/fixtures/manifests/notes.json");
    let first_party = load_manifest(&notes).expect("first-party notes contract manifest");
    assert_eq!(first_party.origin, AppOrigin::FirstParty);

    let third_party = AppIdentity::new(
        "com.example.notes",
        "0.1.0",
        AppOrigin::ThirdParty,
        Some("com.example"),
    )
    .expect("synthetic third-party identity");
    assert_ne!(third_party.app_id(), first_party.app_id);

    let declaration = IntentDeclaration {
        id: "notes.open-note",
        version: 1,
        payload_type: "nagi.note-reference@1",
        route_id: Some("open-note"),
    };
    let undeclared_secret_intent = Intent {
        id: "notes.internal-admin",
        version: 1,
        target_app: Some(first_party.app_id),
        source_app: third_party.app_id(),
        correlation_id: CorrelationId([8; 16]),
        payload_type: "nagi.note-reference@1",
        payload: b"not a declared route",
        deep_link: Some(
            DeepLink::parse("nagi://com.nagi.sdk-fixture.notes/internal-admin").unwrap(),
        ),
    };
    assert_eq!(
        validate_intent(
            &undeclared_secret_intent,
            &first_party.identifier,
            &[declaration]
        ),
        Err(AppError::new(ErrorCode::UnsupportedIntent))
    );

    struct DenyEveryIdentity;
    impl CapabilityResolver for DenyEveryIdentity {
        fn resolve(
            &mut self,
            _app_id: AppId,
            requested: &[CapabilityRequest<'_>],
        ) -> Result<CapabilityDecision, AppError> {
            assert!(!requested.is_empty());
            Ok(CapabilityDecision::Denied)
        }
    }

    let request = [CapabilityRequest {
        id: "storage.write",
        purpose_key: Some("notes.write_purpose"),
    }];
    for app_id in [first_party.app_id, third_party.app_id()] {
        assert_eq!(
            resolve_capabilities(&mut DenyEveryIdentity, app_id, &request),
            Err(AppError::new(ErrorCode::PermissionDenied))
        );
    }
}

#[test]
fn public_ipc_error_and_denial_contracts_are_usable_by_a_host_adapter() {
    let envelope = IpcEnvelope {
        protocol_version: IPC_PROTOCOL_VERSION,
        source: AppId(21),
        destination: Some(AppId(22)),
        kind: MessageKind::Request,
        correlation_id: CorrelationId([9; 16]),
        request_id: Some(RequestId([7; 16])),
        ordering: OrderingMetadata {
            timestamp_micros: Some(100),
            sequence: Some(4),
        },
        payload_type: "nagi.resource-reference@1",
        payload: b"object-id",
    };
    let mut wire = [0; 256];
    let length = envelope.encode(&mut wire).unwrap();
    assert_eq!(IpcEnvelope::decode(&wire[..length]).unwrap(), envelope);

    let error = ErrorEnvelope {
        correlation_id: envelope.correlation_id,
        code: ErrorCode::PermissionDenied,
        retryable: false,
        message_key: Some("errors.permission_denied"),
    };
    let mut error_wire = [0; 128];
    let length = error.encode(&mut error_wire).unwrap();
    assert_eq!(ErrorEnvelope::decode(&error_wire[..length]).unwrap(), error);

    struct Reject;
    impl CapabilityResolver for Reject {
        fn resolve(
            &mut self,
            _app_id: AppId,
            _requested: &[CapabilityRequest<'_>],
        ) -> Result<CapabilityDecision, AppError> {
            Ok(CapabilityDecision::Denied)
        }
    }
    assert_eq!(
        resolve_capabilities(
            &mut Reject,
            AppId(22),
            &[CapabilityRequest {
                id: "storage.write",
                purpose_key: None,
            }]
        ),
        Err(AppError::new(ErrorCode::PermissionDenied))
    );
}

#[test]
#[ignore = "requires the current Settings and Calendar ELF artifacts"]
fn current_settings_and_calendar_elfs_fit_xapp_v1_under_the_shared_limit() {
    use super::read_bounded_file;

    let products = [
        (
            "Settings",
            "NAGI_SETTINGS_ELF",
            b"id=org.nagi.settings\nname=Settings\nversion=1.0.0\nentry=settings.elf\n".as_slice(),
            78usize,
            b"Nagi OS first-party component\n".as_slice(),
            436_072usize,
            436_268usize,
        ),
        (
            "Calendar",
            "NAGI_CALENDAR_ELF",
            b"id=org.nagi.calendar\nname=Calendar\nversion=1.0.0\nentry=calendar.elf\n".as_slice(),
            94usize,
            b"".as_slice(),
            401_208usize,
            401_390usize,
        ),
    ];

    for (name, variable, manifest_source, manifest_length, license, elf_length, package_length) in
        products
    {
        let path = std::env::var_os(variable)
            .unwrap_or_else(|| panic!("{variable} must point to the current product ELF"));
        let executable = read_bounded_file(&PathBuf::from(path), MAX_PACKAGE_BYTES)
            .unwrap_or_else(|error| panic!("read bounded {name} ELF: {error}"));
        assert_eq!(executable.len(), elf_length, "{name} ELF length");
        assert!(executable.starts_with(b"\x7fELF"), "{name} must be ELF");

        let mut manifest = manifest_source.to_vec();
        assert!(manifest.len() <= manifest_length);
        manifest.resize(manifest_length, b'\n');
        let mut package = vec![0; MAX_PACKAGE_BYTES];
        let placeholder_signature = [0; SIGNATURE_BYTES];
        let length = build_xapp(
            &manifest,
            &executable,
            b"",
            b"",
            license,
            &placeholder_signature,
            &mut package,
        )
        .unwrap_or_else(|error| panic!("build in-memory {name} XAPP layout: {error:?}"));
        assert_eq!(length, package_length, "{name} XAPP length");
        assert!(length <= MAX_PACKAGE_BYTES, "{name} exceeds XAPP v1 limit");
        let parsed = PackageView::parse(&package[..length])
            .unwrap_or_else(|error| panic!("parse {name} XAPP layout: {error:?}"));
        assert_eq!(parsed.executable().len(), elf_length);
        assert_eq!(parsed.signature().len(), SIGNATURE_BYTES);
    }
}
