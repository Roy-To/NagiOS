use nagi_sdk::app_contract::{CorrelationId, Intent, IntentDeclaration};
use nagi_sdk::AppId;

pub const APP: &str = "com.example.hello-nagi";
pub const HELLO_INTENT: IntentDeclaration<'static> = IntentDeclaration {
    id: "hello.greet",
    version: 1,
    payload_type: "hello.greeting@1",
    route_id: None,
};

pub fn greeting(target: AppId) -> Intent<'static> {
    Intent {
        id: HELLO_INTENT.id,
        version: HELLO_INTENT.version,
        target_app: Some(target),
        source_app: AppId(2),
        correlation_id: CorrelationId([1; 16]),
        payload_type: HELLO_INTENT.payload_type,
        payload: b"hello",
        deep_link: None,
    }
}
