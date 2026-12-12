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
    for session in [1, 0x8000_0000_0000_0001] {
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
