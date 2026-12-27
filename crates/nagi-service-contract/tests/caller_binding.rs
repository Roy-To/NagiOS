use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use nagi_service_contract::{
    AuthorizationContext, AuthorizationDecision, AuthorizationPolicy, CallContext,
    CancellationToken, CapabilityId, ContractVersion, InProcessReferenceTransport, OperationId,
    PrincipalId, ProviderFuture, RequestEnvelope, RequestId, ServiceClient, ServiceDescriptor,
    ServiceId, ServiceOperation, ServiceProvider, ServiceRegistry,
};

struct NoopWaker;

impl Wake for NoopWaker {
    fn wake(self: Arc<Self>) {}
}

#[derive(Default)]
struct RecordingPolicy {
    callers: Mutex<Vec<PrincipalId>>,
}

impl AuthorizationPolicy for RecordingPolicy {
    fn authorize(&self, context: &AuthorizationContext) -> AuthorizationDecision {
        self.callers.lock().unwrap().push(context.caller().clone());
        AuthorizationDecision::Allow
    }
}

struct CallerEchoProvider {
    descriptor: ServiceDescriptor,
    callers: Mutex<Vec<PrincipalId>>,
}

impl CallerEchoProvider {
    fn new() -> Self {
        let descriptor = ServiceDescriptor::new(
            ServiceId::new("org.nagi.fixture").unwrap(),
            [ContractVersion::new(1, 0).unwrap()],
            [ServiceOperation::new(
                OperationId::new("read").unwrap(),
                Some(CapabilityId::new("fixture.read").unwrap()),
            )],
        )
        .unwrap();
        Self {
            descriptor,
            callers: Mutex::new(Vec::new()),
        }
    }
}

impl ServiceProvider for CallerEchoProvider {
    fn descriptor(&self) -> &ServiceDescriptor {
        &self.descriptor
    }

    fn handle<'a>(&'a self, _request: RequestEnvelope, context: CallContext) -> ProviderFuture<'a> {
        let caller = context.caller().clone();
        self.callers.lock().unwrap().push(caller.clone());
        Box::pin(async move { Ok(caller.as_str().as_bytes().to_vec()) })
    }
}

#[test]
fn reference_transport_delivers_each_clients_authenticated_principal() {
    let registry = Arc::new(ServiceRegistry::new());
    let provider = Arc::new(CallerEchoProvider::new());
    registry.register(provider.clone()).unwrap();
    let policy = Arc::new(RecordingPolicy::default());
    let principals = [
        PrincipalId::new("app:fixture-one").unwrap(),
        PrincipalId::new("app:fixture-two").unwrap(),
    ];

    for (request_id, principal) in (1..).zip(&principals) {
        let transport =
            InProcessReferenceTransport::new(registry.clone(), policy.clone(), principal.clone());
        let client = ServiceClient::new(Arc::new(transport));
        let request = RequestEnvelope::new(
            RequestId::new(request_id).unwrap(),
            None,
            None,
            ServiceId::new("org.nagi.fixture").unwrap(),
            ContractVersion::new(1, 0).unwrap(),
            OperationId::new("read").unwrap(),
            b"same fixture payload".to_vec(),
        )
        .unwrap();
        let mut call = client.call(request, CancellationToken::new());
        let waker = Waker::from(Arc::new(NoopWaker));
        let mut context = Context::from_waker(&waker);
        let Poll::Ready(response) = call.as_mut().poll(&mut context) else {
            panic!("reference transport did not complete synchronously");
        };

        assert_eq!(response.result().unwrap(), principal.as_str().as_bytes());
    }

    assert_eq!(policy.callers.lock().unwrap().as_slice(), principals);
    assert_eq!(provider.callers.lock().unwrap().as_slice(), principals);
}
