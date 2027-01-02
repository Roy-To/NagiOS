use crate::{
    AppStorageKind, ConditionalWriteOutcome, ProfileSnapshotStorage, ProfileVolumeNotesOwnerError,
    Revision, SnapshotStorage,
};
use nagi_capability::{
    AccessRequest, CapabilityRegistry, Decision, EvaluationContext, GrantEffect, GrantId,
    GrantLifetime, GrantSource, InMemoryPolicyStore, PermissionEvaluator, PolicyStore,
    PolicyStoreError, UnixTimestamp,
};
use nagi_model::ObjectId;

/// An operation selected by the trusted Profile owner after authorization.
pub enum PermissionPolicyChange {
    Deny,
    Revoke(GrantId),
    /// Revoke the user's own denials of exactly this request. This loosens the
    /// policy, so the owner must have the user's confirmation for it. It adds
    /// no allow, and a denial from another source stays in force.
    LiftUserDenial,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermissionPolicyOutcome {
    Applied(Revision),
    Unchanged,
    Conflict,
    Unavailable,
    OutcomeUnknown,
}

impl ProfileSnapshotStorage {
    /// Apply a denial, revoke an exact existing allow, or lift the user's own
    /// exact denial using the reserved policy object. The caller supplies an already-authorized request.
    /// A visible snapshot after an unknown write does not establish durability.
    /// The caller must keep authorization fenced until it can establish safe
    /// readback; this adapter never retries an uncertain write.
    pub fn restrict_permission(
        &mut self,
        registry: CapabilityRegistry,
        request: &AccessRequest,
        change: PermissionPolicyChange,
        now: UnixTimestamp,
    ) -> Result<PermissionPolicyOutcome, ProfileVolumeNotesOwnerError> {
        self.bundle
            .validate_kind(AppStorageKind::PermissionPolicy)?;
        let key = self.bundle.object_id();
        self.bundle.with_active(|| {
            let current = match self.provider.read_confirmed(key) {
                Ok(snapshot) => snapshot,
                Err(_) => return PermissionPolicyOutcome::Unavailable,
            };
            apply_restriction(
                &mut self.provider,
                key,
                current,
                registry,
                request,
                change,
                now,
            )
        })
    }

    /// Use a confirmed decision under the same directory lock that serializes
    /// policy changes. An error must stop the protected operation. The caller
    /// holds the exact live Session and checks its other authorization
    /// requirements. The effect must not re-enter this provider or its owner.
    /// A selected one-shot grant cannot authorize an effect here, because
    /// this read-only gate cannot durably consume it.
    pub fn with_permission_decision<R>(
        &self,
        registry: CapabilityRegistry,
        request: &AccessRequest,
        context: &EvaluationContext,
        effect: impl FnOnce(Decision) -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError> {
        self.bundle
            .validate_kind(AppStorageKind::PermissionPolicy)?;
        self.bundle.with_active(|| {
            self.provider
                .with_confirmed_snapshot(self.bundle.object_id(), |snapshot| {
                    let (_, store) =
                        decode_policy(snapshot).ok_or(ProfileVolumeNotesOwnerError::Unavailable)?;
                    let evaluator = PermissionEvaluator::new(registry, store);
                    let decision = evaluator.explain(request, context);
                    if decision.is_allowed() {
                        let document = evaluator
                            .store()
                            .snapshot()
                            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
                        let selected = document
                            .grants()
                            .iter()
                            .find(|grant| Some(grant.id) == decision.grant_id())
                            .ok_or(ProfileVolumeNotesOwnerError::Unavailable)?;
                        if selected.lifetime == GrantLifetime::OneShot {
                            return Err(ProfileVolumeNotesOwnerError::Unavailable);
                        }
                    }
                    Ok(effect(decision))
                })
                .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?
        })?
    }
}

fn decode_policy(
    snapshot: Option<crate::Snapshot>,
) -> Option<(Option<Revision>, InMemoryPolicyStore)> {
    match snapshot {
        Some(snapshot) => InMemoryPolicyStore::from_json(&snapshot.bytes)
            .ok()
            .map(|store| (Some(snapshot.revision), store)),
        None => Some((None, InMemoryPolicyStore::new())),
    }
}

fn apply_restriction<S: SnapshotStorage + ?Sized>(
    storage: &mut S,
    key: ObjectId,
    snapshot: Option<crate::Snapshot>,
    registry: CapabilityRegistry,
    request: &AccessRequest,
    change: PermissionPolicyChange,
    now: UnixTimestamp,
) -> PermissionPolicyOutcome {
    use PermissionPolicyOutcome::*;

    let Some((revision, store)) = decode_policy(snapshot) else {
        return Unavailable;
    };
    let mut evaluator = PermissionEvaluator::new(registry, store);
    let result = match change {
        PermissionPolicyChange::Deny => evaluator
            .deny(
                request,
                GrantLifetime::Persistent,
                GrantSource::User,
                None,
                now,
                None,
            )
            .map(|_| true),
        PermissionPolicyChange::Revoke(id) => evaluator.revoke_exact_allow(request, id, now),
        PermissionPolicyChange::LiftUserDenial => lift_user_denial(&mut evaluator, request, now),
    };
    match result {
        Ok(true) => {}
        Ok(false) => return Unchanged,
        Err(_) => return Unavailable,
    }
    let Ok(encoded) = evaluator.into_store().to_json() else {
        return Unavailable;
    };
    match storage.compare_and_replace(key, revision, encoded.as_bytes()) {
        ConditionalWriteOutcome::Applied { revision } => Applied(revision),
        ConditionalWriteOutcome::Conflict { .. } => Conflict,
        ConditionalWriteOutcome::NotApplied { .. } => Unavailable,
        ConditionalWriteOutcome::OutcomeUnknown { .. } => OutcomeUnknown,
    }
}

/// Whether any denial was lifted. The caller publishes all of them at once.
fn lift_user_denial(
    evaluator: &mut PermissionEvaluator<InMemoryPolicyStore>,
    request: &AccessRequest,
    now: UnixTimestamp,
) -> Result<bool, PolicyStoreError> {
    let document = evaluator.store().snapshot()?;
    let mut lifted = false;
    for grant in document.grants().iter().filter(|grant| {
        grant.effect == GrantEffect::Deny
            && grant.source == GrantSource::User
            && grant.revoked_at.is_none()
            && grant.principal == request.principal
            && grant.capability == request.capability
            && grant.scope == request.scope
    }) {
        // The clock may have been set back since the denial was saved.
        lifted |= evaluator.revoke(grant.id, now.max(grant.granted_at))?;
    }
    Ok(lifted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Snapshot;
    use nagi_capability::{
        CapabilityDefinition, CapabilityId, CapabilityScope, DecisionReason, EvaluationContext,
        PrincipalId,
    };

    struct Provider {
        snapshot: Snapshot,
        outcome: ConditionalWriteOutcome<()>,
        writes: usize,
    }

    impl SnapshotStorage for Provider {
        type Error = ();

        fn read(&self, key: ObjectId) -> Result<Option<Snapshot>, Self::Error> {
            assert_eq!(key, ObjectId(42));
            Ok(Some(self.snapshot.clone()))
        }

        fn compare_and_replace(
            &mut self,
            key: ObjectId,
            expected: Option<Revision>,
            bytes: &[u8],
        ) -> ConditionalWriteOutcome<Self::Error> {
            assert_eq!(key, ObjectId(42));
            assert_eq!(expected, Some(self.snapshot.revision));
            self.writes += 1;
            if let ConditionalWriteOutcome::Applied { revision } = self.outcome {
                self.snapshot = Snapshot::new(revision, bytes.to_vec());
            }
            std::mem::replace(
                &mut self.outcome,
                ConditionalWriteOutcome::NotApplied { error: () },
            )
        }
    }

    fn restrict_snapshot(
        provider: &mut Provider,
        key: ObjectId,
        registry: CapabilityRegistry,
        request: &AccessRequest,
        change: PermissionPolicyChange,
        now: UnixTimestamp,
    ) -> PermissionPolicyOutcome {
        let snapshot = provider.read(key).unwrap();
        apply_restriction(provider, key, snapshot, registry, request, change, now)
    }

    fn permission_fixture() -> (AccessRequest, CapabilityRegistry, UnixTimestamp) {
        let capability = CapabilityId::new("filesystem.read").unwrap();
        let request = AccessRequest::new(
            PrincipalId::new("app:example.notes").unwrap(),
            capability.clone(),
            CapabilityScope::Unscoped,
        );
        let mut registry = CapabilityRegistry::new();
        registry
            .register(CapabilityDefinition {
                id: capability.clone(),
                description: "Read selected filesystem resources".into(),
            })
            .unwrap();
        (request, registry, UnixTimestamp::from_unix_seconds(2))
    }

    #[test]
    fn confirmed_policy_survives_reopen_and_stays_in_its_profile() {
        use crate::ProfileVolumeAppOwner;
        use std::fs::{self, File};
        use std::os::unix::fs::PermissionsExt;

        let path = std::env::temp_dir().join(format!("nagi-policy-owner-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let owner_for = |profile: &str| {
            let root = path.join(profile);
            fs::create_dir(&root).unwrap();
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
            ProfileVolumeAppOwner::verified_fixture_for(
                AppStorageKind::PermissionPolicy,
                "principal",
                profile,
                File::open(root).unwrap().into(),
                ObjectId(42),
            )
        };
        let mut selected = owner_for("selected");
        let other = owner_for("other");
        let open = |owner: &ProfileVolumeAppOwner| {
            ProfileSnapshotStorage::open_permission_policy(owner.issue_bundle().unwrap()).unwrap()
        };
        let (request, registry, now) = permission_fixture();
        let context = EvaluationContext::new(now, None);
        let reason = |storage: &ProfileSnapshotStorage| {
            storage.with_permission_decision(registry.clone(), &request, &context, |decision| {
                decision.reason()
            })
        };
        let mut first = open(&selected);
        assert_eq!(reason(&first), Ok(DecisionReason::NoGrant));
        assert_eq!(
            first.restrict_permission(
                registry.clone(),
                &request,
                PermissionPolicyChange::Deny,
                now
            ),
            Ok(PermissionPolicyOutcome::Applied(Revision::new(1).unwrap()))
        );
        drop(first);

        let reopened = open(&selected);
        assert_eq!(reason(&reopened), Ok(DecisionReason::ExplicitlyDenied));
        let mut other_policy = open(&other);
        assert_eq!(reason(&other_policy), Ok(DecisionReason::NoGrant));
        let mut policy = PermissionEvaluator::new(registry.clone(), InMemoryPolicyStore::new());
        let persistent = policy
            .grant(
                &request,
                GrantLifetime::Persistent,
                GrantSource::User,
                None,
                now,
                None,
            )
            .unwrap();
        policy
            .grant(
                &request,
                GrantLifetime::OneShot,
                GrantSource::User,
                None,
                now,
                None,
            )
            .unwrap();
        let fixture = policy.into_store().to_json().unwrap();
        assert!(matches!(
            other_policy.with_active_snapshot(|key, provider| {
                provider.compare_and_replace(key, None, fixture.as_bytes())
            }),
            Ok(ConditionalWriteOutcome::Applied { .. })
        ));
        assert_eq!(reason(&other_policy), Ok(DecisionReason::AuthorizedByGrant));
        assert_eq!(
            other_policy.restrict_permission(
                registry.clone(),
                &request,
                PermissionPolicyChange::Revoke(persistent),
                now,
            ),
            Ok(PermissionPolicyOutcome::Applied(Revision::new(2).unwrap()))
        );
        drop(other_policy);
        let other_policy = open(&other);
        assert_eq!(
            other_policy.with_permission_decision(registry.clone(), &request, &context, |_| {
                panic!("unconsumed one-shot grant reached the protected effect")
            }),
            Err::<(), _>(ProfileVolumeNotesOwnerError::Unavailable)
        );
        let policy = other_policy
            .provider
            .read_confirmed(ObjectId(42))
            .unwrap()
            .unwrap();
        let policy_revision = policy.revision;
        let (_, store) = decode_policy(Some(policy)).unwrap();
        let document = store.snapshot().unwrap();
        let revoked = document
            .grants()
            .iter()
            .find(|grant| grant.id == persistent)
            .unwrap();
        assert_eq!(revoked.revoked_at, Some(now));

        // A policy saved for an earlier Session remains readable, but cannot
        // authorize an operation in a new Session on the same Profile.
        use nagi_capability::SessionId;
        let old_session = SessionId::new("session_old").unwrap();
        let new_session = SessionId::new("session_new").unwrap();
        let mut session_policy =
            PermissionEvaluator::new(registry.clone(), InMemoryPolicyStore::new());
        session_policy
            .grant(
                &request,
                GrantLifetime::Session {
                    session_id: old_session.clone(),
                },
                GrantSource::User,
                None,
                now,
                None,
            )
            .unwrap();
        let bytes = session_policy.into_store().to_json().unwrap();
        let mut other_policy = other_policy;
        assert!(matches!(
            other_policy.with_active_snapshot(|key, provider| {
                provider.compare_and_replace(key, Some(policy_revision), bytes.as_bytes())
            }),
            Ok(ConditionalWriteOutcome::Applied { .. })
        ));
        drop(other_policy);
        let other_policy = open(&other);
        for (session, expected) in [
            (old_session, DecisionReason::AuthorizedByGrant),
            (new_session, DecisionReason::WrongSession),
        ] {
            assert_eq!(
                other_policy.with_permission_decision(
                    registry.clone(),
                    &request,
                    &EvaluationContext::new(now, Some(session)),
                    |decision| decision.reason(),
                ),
                Ok(expected)
            );
        }
        // A damaged policy is an error for the protected operation, and a
        // restriction does not replace it with a new document.
        let mut other_policy = other_policy;
        let revision = other_policy
            .provider
            .read_confirmed(ObjectId(42))
            .unwrap()
            .unwrap()
            .revision;
        assert!(matches!(
            other_policy.with_active_snapshot(|key, provider| {
                provider.compare_and_replace(key, Some(revision), b"{\"schema_version\":1")
            }),
            Ok(ConditionalWriteOutcome::Applied { .. })
        ));
        drop(other_policy);
        let mut other_policy = open(&other);
        assert_eq!(
            other_policy.restrict_permission(
                registry.clone(),
                &request,
                PermissionPolicyChange::Deny,
                now,
            ),
            Ok(PermissionPolicyOutcome::Unavailable)
        );
        assert_eq!(
            reason(&other_policy),
            Err(ProfileVolumeNotesOwnerError::Unavailable)
        );
        assert_eq!(reason(&reopened), Ok(DecisionReason::ExplicitlyDenied));
        selected.revoke().unwrap();
        assert_eq!(
            reason(&reopened),
            Err(ProfileVolumeNotesOwnerError::Revoked)
        );
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn lifting_a_denial_removes_only_the_users_own_exact_denial() {
        let (request, registry, now) = permission_fixture();
        let scoped = |scope| {
            AccessRequest::new(request.principal.clone(), request.capability.clone(), scope)
        };
        let folder = |path: &str| scoped(CapabilityScope::Filesystem { path: path.into() });
        let other_principal = AccessRequest::new(
            PrincipalId::new("app:example.other").unwrap(),
            request.capability.clone(),
            CapabilityScope::Unscoped,
        );
        let mut evaluator = PermissionEvaluator::new(registry.clone(), InMemoryPolicyStore::new());
        let mut deny = |request: &AccessRequest, source| {
            evaluator
                .deny(request, GrantLifetime::Persistent, source, None, now, None)
                .unwrap();
        };
        // Saved twice: one confirmation lifts both.
        deny(&request, GrantSource::User);
        deny(&request, GrantSource::User);
        deny(&other_principal, GrantSource::User);
        deny(&folder("/data"), GrantSource::User);
        deny(&folder("/data/system"), GrantSource::System);
        let next = |revision| Revision::new(revision).unwrap();
        let mut provider = Provider {
            snapshot: Snapshot::new(
                next(1),
                evaluator.into_store().to_json().unwrap().into_bytes(),
            ),
            outcome: ConditionalWriteOutcome::Applied { revision: next(2) },
            writes: 0,
        };
        let reason = |provider: &Provider, request: &AccessRequest| {
            let store = InMemoryPolicyStore::from_json(&provider.snapshot.bytes).unwrap();
            PermissionEvaluator::new(registry.clone(), store)
                .explain(request, &EvaluationContext::new(now, None))
                .reason()
        };
        let lift = |provider: &mut Provider, request: &AccessRequest| {
            restrict_snapshot(
                provider,
                ObjectId(42),
                registry.clone(),
                request,
                PermissionPolicyChange::LiftUserDenial,
                // Before the denials were saved.
                UnixTimestamp::from_unix_seconds(0),
            )
        };

        assert_eq!(
            reason(&provider, &request),
            DecisionReason::ExplicitlyDenied
        );
        assert_eq!(
            lift(&mut provider, &request),
            PermissionPolicyOutcome::Applied(next(2))
        );
        // Nothing is allowed by it, and nothing else was lifted.
        assert_eq!(reason(&provider, &request), DecisionReason::NoGrant);
        for kept in [&other_principal, &folder("/data"), &folder("/data/system")] {
            assert_eq!(reason(&provider, kept), DecisionReason::ExplicitlyDenied);
        }

        // Neither a denial that covers the request from a parent, nor one that
        // the user did not save, is lifted. A repeated request writes nothing.
        for kept in [&request, &folder("/data/system"), &folder("/data/child")] {
            assert_eq!(
                lift(&mut provider, kept),
                PermissionPolicyOutcome::Unchanged
            );
        }
        assert_eq!(provider.writes, 1);
    }

    #[test]
    fn policy_restrictions_keep_the_snapshot_write_outcome() {
        let (request, registry, now) = permission_fixture();
        let mut evaluator = PermissionEvaluator::new(registry.clone(), InMemoryPolicyStore::new());
        let allow = evaluator
            .grant(
                &request,
                GrantLifetime::Persistent,
                GrantSource::User,
                None,
                now,
                None,
            )
            .unwrap();
        let original = evaluator.into_store().to_json().unwrap().into_bytes();
        let initial = Revision::new(1).unwrap();
        let next = Revision::new(2).unwrap();

        for (change, reason) in [
            (
                PermissionPolicyChange::Deny,
                DecisionReason::ExplicitlyDenied,
            ),
            (
                PermissionPolicyChange::Revoke(allow),
                DecisionReason::Revoked,
            ),
        ] {
            let mut provider = Provider {
                snapshot: Snapshot::new(initial, original.clone()),
                outcome: ConditionalWriteOutcome::Applied { revision: next },
                writes: 0,
            };
            assert_eq!(
                restrict_snapshot(
                    &mut provider,
                    ObjectId(42),
                    registry.clone(),
                    &request,
                    change,
                    now
                ),
                PermissionPolicyOutcome::Applied(next)
            );
            assert_eq!(provider.writes, 1);
            let store = InMemoryPolicyStore::from_json(&provider.snapshot.bytes).unwrap();
            let reopened = PermissionEvaluator::new(registry.clone(), store);
            assert_eq!(
                reopened
                    .explain(&request, &EvaluationContext::new(now, None))
                    .reason(),
                reason
            );
        }

        for (write, expected) in [
            (
                ConditionalWriteOutcome::Conflict {
                    current_revision: Some(next),
                },
                PermissionPolicyOutcome::Conflict,
            ),
            (
                ConditionalWriteOutcome::NotApplied { error: () },
                PermissionPolicyOutcome::Unavailable,
            ),
            (
                ConditionalWriteOutcome::OutcomeUnknown { error: () },
                PermissionPolicyOutcome::OutcomeUnknown,
            ),
        ] {
            let mut provider = Provider {
                snapshot: Snapshot::new(initial, original.clone()),
                outcome: write,
                writes: 0,
            };
            assert_eq!(
                restrict_snapshot(
                    &mut provider,
                    ObjectId(42),
                    registry.clone(),
                    &request,
                    PermissionPolicyChange::Revoke(allow),
                    now
                ),
                expected
            );
            assert_eq!(provider.writes, 1);
            assert_eq!(provider.snapshot.bytes, original);
        }

        let mut provider = Provider {
            snapshot: Snapshot::new(initial, b"invalid policy".to_vec()),
            outcome: ConditionalWriteOutcome::Applied { revision: next },
            writes: 0,
        };
        assert_eq!(
            restrict_snapshot(
                &mut provider,
                ObjectId(42),
                registry.clone(),
                &request,
                PermissionPolicyChange::Deny,
                now
            ),
            PermissionPolicyOutcome::Unavailable
        );
        assert_eq!(provider.writes, 0);
        assert_eq!(provider.snapshot.bytes, b"invalid policy");
    }
}
