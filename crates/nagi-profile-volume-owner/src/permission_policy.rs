use crate::{
    AppStorageKind, ConditionalWriteOutcome, ProfileSnapshotStorage, ProfileVolumeNotesOwnerError,
    Revision, SnapshotStorage,
};
use nagi_capability::{
    AccessRequest, CapabilityRegistry, GrantId, GrantLifetime, GrantSource, InMemoryPolicyStore,
    PermissionEvaluator, UnixTimestamp,
};
use nagi_model::ObjectId;

/// An operation selected by the trusted Profile owner after authorization.
pub enum PermissionPolicyChange {
    Deny,
    Revoke(GrantId),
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
    /// Apply a denial or revoke an exact existing allow using the reserved
    /// policy object. The caller supplies an already-authorized request.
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
        self.with_active_snapshot(|key, storage| {
            restrict_snapshot(storage, key, registry, request, change, now)
        })
    }
}

fn restrict_snapshot<S: SnapshotStorage + ?Sized>(
    storage: &mut S,
    key: ObjectId,
    registry: CapabilityRegistry,
    request: &AccessRequest,
    change: PermissionPolicyChange,
    now: UnixTimestamp,
) -> PermissionPolicyOutcome {
    use PermissionPolicyOutcome::*;

    let (revision, store) = match storage.read(key) {
        Ok(Some(snapshot)) => match InMemoryPolicyStore::from_json(&snapshot.bytes) {
            Ok(store) => (Some(snapshot.revision), store),
            Err(_) => return Unavailable,
        },
        Ok(None) => (None, InMemoryPolicyStore::new()),
        Err(_) => return Unavailable,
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

    #[test]
    fn policy_restrictions_keep_the_snapshot_write_outcome() {
        let capability = CapabilityId::new("filesystem.read").unwrap();
        let request = AccessRequest::new(
            PrincipalId::new("app:example.notes").unwrap(),
            capability.clone(),
            CapabilityScope::Unscoped,
        );
        let registry = || {
            let mut registry = CapabilityRegistry::new();
            registry
                .register(CapabilityDefinition {
                    id: capability.clone(),
                    description: "Read selected filesystem resources".into(),
                })
                .unwrap();
            registry
        };
        let now = UnixTimestamp::from_unix_seconds(2);
        let mut evaluator = PermissionEvaluator::new(registry(), InMemoryPolicyStore::new());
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
                    registry(),
                    &request,
                    change,
                    now
                ),
                PermissionPolicyOutcome::Applied(next)
            );
            assert_eq!(provider.writes, 1);
            let store = InMemoryPolicyStore::from_json(&provider.snapshot.bytes).unwrap();
            let reopened = PermissionEvaluator::new(registry(), store);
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
                    registry(),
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
                registry(),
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
