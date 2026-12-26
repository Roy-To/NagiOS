use nagi_capability::{
    bind_declaration, AccessRequest, CapabilityDefinition, CapabilityEnforcer, CapabilityId,
    CapabilityRegistry, CapabilityScope, DecisionReason, EvaluationContext, GrantLifetime,
    GrantSource, InMemoryPolicyStore, PermissionEvaluator, PrincipalId, SessionId, UnixTimestamp,
};

#[test]
fn manifest_to_grant_check_revoke_flow_and_principal_isolation() {
    let manifest = br#"{
      "schema_version": 1,
      "requested_capabilities": [{
        "capability": "filesystem.read",
        "scope": {"kind": "filesystem", "path": "/Documents"},
        "purpose": "Open a user-selected document"
      }]
    }"#;
    let declaration = nagi_capability::CapabilityDeclaration::parse_json(manifest)
        .expect("manifest declaration validation");
    let app = PrincipalId::new("app:com.example.notes").expect("app ID");
    let requests = bind_declaration(&declaration, &app).expect("bind trusted package identity");
    let request = AccessRequest::new(
        requests[0].principal.clone(),
        requests[0].capability.clone(),
        requests[0].scope.clone(),
    );

    let mut registry = CapabilityRegistry::new();
    registry
        .register(CapabilityDefinition {
            id: request.capability.clone(),
            description: "Read a filesystem resource".into(),
        })
        .expect("register capability");
    let mut evaluator = PermissionEvaluator::new(registry, InMemoryPolicyStore::new());
    let other_app_access = AccessRequest::new(
        PrincipalId::new("app:com.example.reader").expect("other app ID"),
        request.capability.clone(),
        request.scope.clone(),
    );
    let context = EvaluationContext::new(UnixTimestamp::from_unix_seconds(100), None);

    assert_eq!(
        evaluator.check(&request, &context).reason(),
        DecisionReason::NoGrant
    );
    let grant_id = evaluator
        .grant(
            &request,
            GrantLifetime::Persistent,
            GrantSource::User,
            Some("User approved this app's document access".into()),
            UnixTimestamp::from_unix_seconds(90),
            None,
        )
        .expect("explicit user grant");
    assert!(evaluator.authorize(&request, &context).is_allowed());
    assert_eq!(
        evaluator.check(&other_app_access, &context).reason(),
        DecisionReason::NoGrant
    );
    assert!(evaluator
        .revoke(grant_id, UnixTimestamp::from_unix_seconds(101))
        .expect("revoke"));
    assert_eq!(
        evaluator.check(&request, &context).reason(),
        DecisionReason::Revoked
    );
}

#[test]
fn persisted_policy_round_trip_preserves_versioned_grants() {
    let capability = CapabilityId::new("network.client").expect("capability");
    let mut registry = CapabilityRegistry::new();
    registry
        .register(CapabilityDefinition {
            id: capability.clone(),
            description: "Connect to a declared network origin".into(),
        })
        .expect("register");
    let mut evaluator = PermissionEvaluator::new(registry, InMemoryPolicyStore::new());
    let request = AccessRequest::new(
        PrincipalId::new("service:sync").expect("principal"),
        capability,
        CapabilityScope::NetworkOrigin {
            origin: "https://sync.example".into(),
        },
    );
    evaluator
        .grant(
            &request,
            GrantLifetime::Persistent,
            GrantSource::User,
            None,
            UnixTimestamp::from_unix_seconds(10),
            None,
        )
        .expect("grant");
    let serialized = evaluator.store().to_json().expect("serialize");
    let restored = InMemoryPolicyStore::from_json(serialized.as_bytes()).expect("restore");
    assert_eq!(restored.to_json().expect("serialize"), serialized);
}

/// ADR-0012: clipboard.read and clipboard.write are independent, unscoped,
/// and default-deny until a trusted host registers and grants them.
#[test]
fn clipboard_read_and_write_are_independent_default_deny_permissions() {
    let read = CapabilityId::new("clipboard.read").expect("clipboard.read");
    let write = CapabilityId::new("clipboard.write").expect("clipboard.write");
    let reader = PrincipalId::new("app:com.example.reader").expect("reader");
    let writer = PrincipalId::new("app:com.example.writer").expect("writer");
    let request = |principal: &PrincipalId, capability: &CapabilityId| {
        AccessRequest::new(
            principal.clone(),
            capability.clone(),
            CapabilityScope::Unscoped,
        )
    };
    let context = EvaluationContext::new(UnixTimestamp::from_unix_seconds(100), None);

    let mut unregistered =
        PermissionEvaluator::new(CapabilityRegistry::new(), InMemoryPolicyStore::new());
    assert_eq!(
        unregistered
            .check(&request(&writer, &write), &context)
            .reason(),
        DecisionReason::UnknownCapability
    );

    let mut registry = CapabilityRegistry::new();
    for (id, description) in [
        (&read, "Read clipboard formats and content"),
        (&write, "Replace or clear clipboard content"),
    ] {
        registry
            .register(CapabilityDefinition {
                id: id.clone(),
                description: description.into(),
            })
            .expect("register clipboard permission");
    }
    let mut evaluator = PermissionEvaluator::new(registry, InMemoryPolicyStore::new());
    for principal in [&reader, &writer] {
        for capability in [&read, &write] {
            assert_eq!(
                evaluator
                    .check(&request(principal, capability), &context)
                    .reason(),
                DecisionReason::NoGrant
            );
        }
    }

    for (principal, capability) in [(&reader, &read), (&writer, &write)] {
        evaluator
            .grant(
                &request(principal, capability),
                GrantLifetime::Persistent,
                GrantSource::User,
                None,
                UnixTimestamp::from_unix_seconds(90),
                None,
            )
            .expect("grant clipboard permission");
    }
    assert!(evaluator
        .authorize(&request(&reader, &read), &context)
        .is_allowed());
    assert!(evaluator
        .authorize(&request(&writer, &write), &context)
        .is_allowed());
    // Neither permission implies the other.
    assert_eq!(
        evaluator
            .check(&request(&reader, &write), &context)
            .reason(),
        DecisionReason::NoGrant
    );
    assert_eq!(
        evaluator.check(&request(&writer, &read), &context).reason(),
        DecisionReason::NoGrant
    );
    // There is no separate clear permission; it is part of clipboard.write.
    let clear = CapabilityId::new("clipboard.clear").expect("syntactically valid");
    assert_eq!(
        evaluator
            .check(&request(&writer, &clear), &context)
            .reason(),
        DecisionReason::UnknownCapability
    );
}

#[test]
fn restored_session_grant_remains_bound_to_the_principal_session_and_scope() {
    let capability = CapabilityId::new("filesystem.read").unwrap();
    let mut registry = CapabilityRegistry::new();
    registry
        .register(CapabilityDefinition {
            id: capability.clone(),
            description: "Read a selected directory".into(),
        })
        .unwrap();
    let mut evaluator = PermissionEvaluator::new(registry.clone(), InMemoryPolicyStore::new());
    let principal = PrincipalId::new("app:com.example.notes").unwrap();
    let session = SessionId::new("session:one").unwrap();
    let access = |principal: PrincipalId, path: &str| {
        AccessRequest::new(
            principal,
            capability.clone(),
            CapabilityScope::Filesystem { path: path.into() },
        )
    };
    evaluator
        .grant(
            &access(principal.clone(), "/Documents/Shared"),
            GrantLifetime::Session {
                session_id: session.clone(),
            },
            GrantSource::User,
            None,
            UnixTimestamp::from_unix_seconds(1),
            None,
        )
        .unwrap();
    let serialized = evaluator.store().to_json().unwrap();
    let store = InMemoryPolicyStore::from_json(serialized.as_bytes()).unwrap();
    let mut evaluator = PermissionEvaluator::new(registry, store);
    let context = EvaluationContext::new(UnixTimestamp::from_unix_seconds(2), Some(session));
    let narrower = access(principal.clone(), "/Documents/Shared/note.txt");
    assert!(evaluator.check(&narrower, &context).is_allowed());
    assert_eq!(
        evaluator
            .check(&access(principal, "/Documents"), &context)
            .reason(),
        DecisionReason::ScopeMismatch
    );
    let different_session = EvaluationContext::new(
        UnixTimestamp::from_unix_seconds(2),
        Some(SessionId::new("session:two").unwrap()),
    );
    assert_eq!(
        evaluator.check(&narrower, &different_session).reason(),
        DecisionReason::WrongSession
    );
    let different_principal = access(
        PrincipalId::new("app:com.example.viewer").unwrap(),
        "/Documents/Shared/note.txt",
    );
    assert_eq!(
        evaluator.check(&different_principal, &context).reason(),
        DecisionReason::NoGrant
    );
}
