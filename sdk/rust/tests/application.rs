use nagi_sdk::app_contract::{
    CorrelationId, ErrorCode, ErrorEnvelope, IpcEnvelope, MessageKind, OrderingMetadata, RequestId,
    IPC_PROTOCOL_VERSION,
};
use nagi_sdk::{
    AppId, AppSessionId, Application, NodeId, PresentationClass, PresentationContext, SurfaceId,
    APPLICATION_OPEN_OPERATION, APPLICATION_SERVICE_NAME, APPLICATION_SERVICE_VERSION,
    APPLICATION_SURFACE_OPERATION,
};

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
