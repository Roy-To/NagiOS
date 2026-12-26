use nagi_sdk::app_contract::IntentDeclaration;

pub const APP: &str = "com.example.hello-nagi";
pub const HELLO_INTENT: IntentDeclaration<'static> = IntentDeclaration {
    id: "hello.greet",
    version: 1,
    payload_type: "hello.greeting@1",
    route_id: None,
};
