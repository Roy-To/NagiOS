use std::collections::BTreeMap;

use nagi_sdk::app_contract::{
    CorrelationId, ErrorCode, ErrorEnvelope, IpcEnvelope, MessageKind, OrderingMetadata, RequestId,
    IPC_PROTOCOL_VERSION,
};
use nagi_sdk::{
    AppId, AppSessionId, Application, NodeId, PresentationClass, PresentationContext, SurfaceId,
    APPLICATION_OPEN_OPERATION, APPLICATION_SERVICE_NAME, APPLICATION_SERVICE_VERSION,
    APPLICATION_SURFACE_OPERATION,
};

const APPLICATION_V1_FIXTURE: &str = include_str!("../../fixtures/application-v1.contract");

fn application_v1_fixture() -> BTreeMap<&'static str, &'static str> {
    APPLICATION_V1_FIXTURE
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            line.split_once('=')
                .unwrap_or_else(|| panic!("malformed application@1 fixture line: {line}"))
        })
        .collect()
}

fn fixture_u64(fixture: &BTreeMap<&str, &str>, key: &str) -> u64 {
    let value = fixture
        .get(key)
        .unwrap_or_else(|| panic!("application@1 fixture is missing {key}"));
    value
        .strip_prefix("0x")
        .map_or_else(|| value.parse(), |hex| u64::from_str_radix(hex, 16))
        .unwrap_or_else(|error| panic!("invalid {key} in application@1 fixture: {error}"))
}

fn fixture_u16(fixture: &BTreeMap<&str, &str>, key: &str) -> u16 {
    u16::try_from(fixture_u64(fixture, key))
        .unwrap_or_else(|_| panic!("invalid {key} in application@1 fixture"))
}

fn fixture_bool(fixture: &BTreeMap<&str, &str>, key: &str) -> bool {
    match fixture
        .get(key)
        .unwrap_or_else(|| panic!("application@1 fixture is missing {key}"))
    {
        &"true" => true,
        &"false" => false,
        value => panic!("invalid {key} in application@1 fixture: {value}"),
    }
}

#[test]
fn application_v1_exposes_stable_service_and_operation_ids() {
    assert_eq!(APPLICATION_SERVICE_NAME, "application");
    assert_eq!(APPLICATION_SERVICE_VERSION, 1);
    assert_eq!(APPLICATION_OPEN_OPERATION, 1);
    assert_eq!(APPLICATION_SURFACE_OPERATION, 2);
}

#[test]
fn presentation_preserves_session_bits_and_context_across_classes() {
    // Same IDs and presentation settings as the public C client.
    let id = AppId(0x8123_4567_89ab_cdef);
    for session in [1, 0x8000_0000_0000_0001, u64::MAX] {
        let app = Application::new(id, AppSessionId(session));
        assert_eq!(app.app_id, id);
        assert_eq!(app.session_id, AppSessionId(session));
        for class in [
            PresentationClass::Compact,
            PresentationClass::Medium,
            PresentationClass::Expanded,
        ] {
            let context = PresentationContext {
                logical_width: 1280,
                logical_height: 720,
                dpi: 144,
                touch: true,
                keyboard: true,
                pointer: false,
                class,
            };
            let surface = app.presentation(context);
            assert_eq!(surface.surface_id, SurfaceId(session));
            assert_eq!(surface.node_id, NodeId(1));
            assert_eq!(surface.context, context);
        }
    }
}

#[test]
fn application_v1_fixture_roundtrips_through_generated_bindings() {
    let fixture = application_v1_fixture();
    assert_eq!(
        APPLICATION_SERVICE_NAME, fixture["service"],
        "generated service name must match the shared fixture"
    );
    assert_eq!(
        u64::from(APPLICATION_SERVICE_VERSION),
        fixture_u64(&fixture, "version")
    );
    assert_eq!(
        u64::from(APPLICATION_OPEN_OPERATION),
        fixture_u64(&fixture, "open_operation")
    );
    assert_eq!(
        u64::from(APPLICATION_SURFACE_OPERATION),
        fixture_u64(&fixture, "surface_operation")
    );

    let app_id = AppId(fixture_u64(&fixture, "app_id"));
    let session_id = AppSessionId(fixture_u64(&fixture, "session_id"));
    let class = match fixture["presentation_class"] {
        "compact" => PresentationClass::Compact,
        "medium" => PresentationClass::Medium,
        "expanded" => PresentationClass::Expanded,
        value => panic!("unknown presentation class in fixture: {value}"),
    };
    let context = PresentationContext {
        logical_width: fixture_u16(&fixture, "logical_width"),
        logical_height: fixture_u16(&fixture, "logical_height"),
        dpi: fixture_u16(&fixture, "dpi"),
        touch: fixture_bool(&fixture, "touch"),
        keyboard: fixture_bool(&fixture, "keyboard"),
        pointer: fixture_bool(&fixture, "pointer"),
        class,
    };
    let output = Application::new(app_id, session_id).presentation(context);

    assert_eq!(
        output.surface_id,
        SurfaceId(fixture_u64(&fixture, "surface_id"))
    );
    assert_eq!(output.node_id, NodeId(fixture_u64(&fixture, "node_id")));
    assert_eq!(output.context, context);
}

#[test]
fn external_application_preserves_a_localized_error_inside_the_ipc_frame() {
    let app = Application::new(AppId(0x8123_4567_89ab_cdef), AppSessionId(17));
    let correlation_id = CorrelationId([0x37; 16]);
    let error = ErrorEnvelope {
        correlation_id,
        code: ErrorCode::PermissionDenied,
        retryable: false,
        message_key: Some("errors.permission_denied"),
    };
    let mut payload = [0; 128];
    let payload_len = error.encode(&mut payload).unwrap();
    let expected_payload = [
        &[0x37; 16][..],
        &[12, 0, 0, 24, 0],
        b"errors.permission_denied",
    ]
    .concat();
    assert_eq!(&payload[..payload_len], expected_payload);

    let envelope = IpcEnvelope {
        protocol_version: IPC_PROTOCOL_VERSION,
        source: app.app_id,
        destination: Some(AppId(19)),
        kind: MessageKind::Error,
        correlation_id,
        request_id: Some(RequestId([0x51; 16])),
        ordering: OrderingMetadata {
            timestamp_micros: None,
            sequence: Some(3),
        },
        payload_type: "nagi.error@1",
        payload: &payload[..payload_len],
    };
    let mut wire = [0; 256];
    let wire_len = envelope.encode(&mut wire).unwrap();
    let decoded = IpcEnvelope::decode(&wire[..wire_len]).unwrap();
    assert_eq!(decoded, envelope);
    let decoded_error = ErrorEnvelope::decode(decoded.payload).unwrap();
    assert_eq!(decoded_error, error);
    assert_eq!(decoded_error.correlation_id, decoded.correlation_id);

    assert_eq!(&wire[..7], b"NIPC\x01\x00\x04");
    wire[4..6].copy_from_slice(&2_u16.to_le_bytes());
    assert_eq!(
        IpcEnvelope::decode(&wire[..wire_len]).unwrap_err().code,
        ErrorCode::IpcProtocolMismatch
    );
}
