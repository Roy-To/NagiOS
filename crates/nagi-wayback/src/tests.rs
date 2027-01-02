use std::cell::Cell;
use std::collections::BTreeMap;

use crate::*;

#[derive(Default)]
struct SnapshotMap(BTreeMap<SnapshotId, SnapshotManifest>);

impl SnapshotStore for SnapshotMap {
    fn get_manifest(&self, id: &SnapshotId) -> Result<Option<SnapshotManifest>, StoreError> {
        Ok(self.0.get(id).cloned())
    }
}

struct CountingSnapshotMap {
    store: SnapshotMap,
    reads: Cell<usize>,
}

impl SnapshotStore for CountingSnapshotMap {
    fn get_manifest(&self, id: &SnapshotId) -> Result<Option<SnapshotManifest>, StoreError> {
        self.reads.set(self.reads.get() + 1);
        self.store.get_manifest(id)
    }
}

struct MismatchedSnapshotStore {
    requested: SnapshotId,
    returned: SnapshotManifest,
}

impl SnapshotStore for MismatchedSnapshotStore {
    fn get_manifest(&self, id: &SnapshotId) -> Result<Option<SnapshotManifest>, StoreError> {
        if id == &self.requested {
            Ok(Some(self.returned.clone()))
        } else {
            Ok(None)
        }
    }
}

fn actor(kind: ActorKind) -> ActorMetadata {
    ActorMetadata {
        kind,
        principal: Some(PrincipalReference {
            namespace: "nagi.user".into(),
            id: "user-7".into(),
        }),
        app_id: Some("org.nagi.notes".into()),
        delegated_for: None,
        model_id: (kind == ActorKind::Ai).then(|| "standard-role".into()),
    }
}

fn target(id: &str) -> TargetReference {
    TargetReference {
        resource_type: "document".into(),
        external_id: id.into(),
        app_id: Some("org.nagi.notes".into()),
    }
}

fn entry(
    id: &str,
    timestamp_ms: i64,
    transaction_id: Option<&str>,
    reversibility: Reversibility,
) -> ActivityEntryDraft {
    ActivityEntryDraft {
        schema_version: SCHEMA_VERSION,
        id: EntryId::new(id).unwrap(),
        timestamp_ms,
        actor: actor(ActorKind::Application),
        app_id: Some("org.nagi.notes".into()),
        action_type: ActionType {
            namespace: "notes".into(),
            name: "block.update".into(),
        },
        target: target("note-42"),
        transaction_id: transaction_id.map(|value| TransactionId::new(value).unwrap()),
        provenance: Provenance {
            initiating_event: None,
            parent_entry_id: None,
            cause_entry_id: None,
            correlation_id: None,
        },
        summary: HumanSummary::Public("Updated a note title".into()),
        metadata: BTreeMap::new(),
        reversibility,
        snapshot_refs: Vec::new(),
        restore_point_refs: Vec::new(),
        payload: None,
    }
}

fn transaction(id: &str, started_at_ms: i64) -> TransactionDraft {
    TransactionDraft {
        schema_version: SCHEMA_VERSION,
        id: TransactionId::new(id).unwrap(),
        started_at_ms,
        actor: actor(ActorKind::User),
        summary: HumanSummary::Public("Edit a note".into()),
        atomicity: AtomicityExpectation::AtomicLocal,
    }
}

fn snapshot(id: &str, scope: ScopeReference, boundary: LedgerBoundary) -> SnapshotManifest {
    SnapshotManifest {
        schema_version: SCHEMA_VERSION,
        id: SnapshotId::new(id).unwrap(),
        scope,
        created_at_ms: 10,
        source_transaction: None,
        source_ledger_boundary: boundary,
        content_digest: "a".repeat(64),
        item_count: Some(1),
        byte_count: Some(128),
        backend_id: "test.snapshot-store".into(),
        compatibility_version: "state-v1".into(),
        parent_snapshot: None,
    }
}

fn scope_for_note() -> ScopeReference {
    ScopeReference {
        scope_type: "document".into(),
        external_id: "note-42".into(),
        app_id: Some("org.nagi.notes".into()),
    }
}

fn ledger() -> ActivityLedger<InMemoryLedgerStore> {
    ActivityLedger::new(InMemoryLedgerStore::default()).unwrap()
}

#[test]
fn entry_and_transaction_ids_are_stable_and_order_is_append_order() {
    let mut ledger = ledger();
    let transaction_id = ledger.start_transaction(transaction("tx-1", 100)).unwrap();
    ledger
        .append_entry(entry(
            "entry-1",
            101,
            Some("tx-1"),
            Reversibility::ExactReversible,
        ))
        .unwrap();
    ledger
        .append_entry(entry(
            "entry-2",
            102,
            Some("tx-1"),
            Reversibility::ExactReversible,
        ))
        .unwrap();
    ledger.commit_transaction(&transaction_id, 103).unwrap();

    let transaction = ledger.transaction(&transaction_id).unwrap().unwrap();
    assert_eq!(transaction.entry_ids[0].as_str(), "entry-1");
    assert_eq!(transaction.entry_ids[1].as_str(), "entry-2");
    assert_eq!(transaction.schema_version, SCHEMA_VERSION);
    let entries = ledger.query(&ActivityQuery::default()).unwrap();
    assert_eq!(entries[0].id.as_str(), "entry-1");
    assert_eq!(entries[1].id.as_str(), "entry-2");
    assert_eq!(entries[0].integrity.sequence, 2);
    assert_eq!(entries[1].integrity.sequence, 3);
}

#[test]
fn committed_aborted_and_partial_transactions_have_distinct_states() {
    let mut ledger = ledger();
    let committed = ledger
        .start_transaction(transaction("committed", 10))
        .unwrap();
    ledger
        .append_entry(entry(
            "commit-entry",
            11,
            Some("committed"),
            Reversibility::ExactReversible,
        ))
        .unwrap();
    ledger.commit_transaction(&committed, 12).unwrap();

    let aborted = ledger
        .start_transaction(transaction("aborted", 20))
        .unwrap();
    ledger
        .abort_transaction(
            &aborted,
            21,
            Some(HumanSummary::Public("Cancelled before any action".into())),
        )
        .unwrap();

    let partial = ledger
        .start_transaction(transaction("partial", 30))
        .unwrap();
    ledger
        .append_entry(entry(
            "partial-entry",
            31,
            Some("partial"),
            Reversibility::ExactReversible,
        ))
        .unwrap();
    ledger
        .mark_partial_failure(
            &partial,
            32,
            HumanSummary::Public("Second update failed".into()),
        )
        .unwrap();

    assert!(matches!(
        ledger.transaction(&committed).unwrap().unwrap().state,
        TransactionState::Committed { at_ms: 12 }
    ));
    assert!(matches!(
        ledger.transaction(&aborted).unwrap().unwrap().state,
        TransactionState::Aborted { at_ms: 21, .. }
    ));
    assert!(matches!(
        ledger.transaction(&partial).unwrap().unwrap().state,
        TransactionState::PartiallyApplied { at_ms: 32, .. }
    ));
    assert!(matches!(
        ledger.plan_transaction_restore(&partial, &InMemorySnapshotStore::default(), None),
        Ok(RestorePlan {
            executable: false,
            ..
        })
    ));
}

#[test]
fn transaction_finish_cannot_precede_its_latest_entry_time() {
    let mut ledger = ledger();
    let id = ledger
        .start_transaction(transaction("tx-time", 10))
        .unwrap();
    for (name, time) in [("latest-time", 20), ("last-appended", 15)] {
        ledger
            .append_entry(entry(
                name,
                time,
                Some("tx-time"),
                Reversibility::ExactReversible,
            ))
            .unwrap();
    }
    let boundary = ledger.current_boundary().unwrap();
    let error = LedgerError::InvalidTransition("transaction finish time precedes its latest entry");
    assert_eq!(ledger.commit_transaction(&id, 19), Err(error.clone()));
    assert_eq!(
        ledger.mark_partial_failure(&id, 19, HumanSummary::Public("Update failed".into())),
        Err(error)
    );
    assert_eq!(ledger.current_boundary().unwrap(), boundary);
    assert_eq!(
        ledger.transaction(&id).unwrap().unwrap().state,
        TransactionState::Open
    );
    ledger.commit_transaction(&id, 20).unwrap();
    let reopened = ActivityLedger::from_json(&ledger.serialize().unwrap()).unwrap();
    assert_eq!(
        reopened.transaction(&id).unwrap().unwrap().state,
        TransactionState::Committed { at_ms: 20 }
    );
}

#[test]
fn aborted_transactions_cannot_claim_recorded_mutations() {
    let mut ledger = ledger();
    let id = ledger.start_transaction(transaction("abort-1", 1)).unwrap();
    ledger
        .append_entry(entry(
            "abort-entry",
            2,
            Some("abort-1"),
            Reversibility::ExactReversible,
        ))
        .unwrap();
    assert!(matches!(
        ledger.abort_transaction(&id, 3, None),
        Err(LedgerError::InvalidTransition(_))
    ));
    ledger
        .mark_partial_failure(
            &id,
            3,
            HumanSummary::Public("Action may have applied".into()),
        )
        .unwrap();
}

#[test]
fn provenance_and_structured_filters_find_actor_target_and_cause() {
    let mut ledger = ledger();
    let correlation = CorrelationId::new("corr-ai-1").unwrap();
    let user_id = ledger
        .append_entry(ActivityEntryDraft {
            actor: actor(ActorKind::User),
            transaction_id: None,
            reversibility: Reversibility::ExactReversible,
            summary: HumanSummary::Public("Rename a note".into()),
            ..entry("request-1", 100, None, Reversibility::ExactReversible)
        })
        .unwrap()
        .id;
    let ai_id = ledger
        .append_entry(ActivityEntryDraft {
            actor: actor(ActorKind::Ai),
            provenance: Provenance {
                initiating_event: Some("request/user-17".into()),
                parent_entry_id: Some(user_id.clone()),
                cause_entry_id: Some(user_id.clone()),
                correlation_id: Some(correlation.clone()),
            },
            summary: HumanSummary::Public("Prepared a rename action".into()),
            ..entry("ai-plan-1", 101, None, Reversibility::ExactReversible)
        })
        .unwrap()
        .id;
    ledger
        .append_entry(ActivityEntryDraft {
            actor: actor(ActorKind::Application),
            provenance: Provenance {
                initiating_event: Some("tool/notes.rename".into()),
                parent_entry_id: Some(ai_id.clone()),
                cause_entry_id: Some(user_id.clone()),
                correlation_id: Some(correlation.clone()),
            },
            summary: HumanSummary::Public("Renamed the note".into()),
            ..entry("tool-result-1", 102, None, Reversibility::ExactReversible)
        })
        .unwrap();

    let chain = ledger
        .query(&ActivityQuery {
            correlation_id: Some(correlation),
            ..ActivityQuery::default()
        })
        .unwrap();
    assert_eq!(chain.len(), 2);
    assert_eq!(chain[0].id, ai_id);
    assert_eq!(chain[1].provenance.cause_entry_id, Some(user_id.clone()));
    let by_cause = ledger
        .query(&ActivityQuery {
            causation_id: Some(user_id),
            ..ActivityQuery::default()
        })
        .unwrap();
    assert_eq!(by_cause.len(), 2);
    assert!(by_cause
        .iter()
        .all(|entry| entry.summary.public_text().is_some()));
}

#[test]
fn query_supports_time_actor_app_target_transaction_and_reversibility() {
    let mut ledger = ledger();
    let transaction_id = ledger
        .start_transaction(transaction("query-tx", 100))
        .unwrap();
    ledger
        .append_entry(entry(
            "query-entry",
            110,
            Some("query-tx"),
            Reversibility::SnapshotRequired { snapshot_id: None },
        ))
        .unwrap();

    let found = ledger
        .query(&ActivityQuery {
            time: Some(TimeRange {
                from_ms: Some(110),
                through_ms: Some(110),
            }),
            actor_kind: Some(ActorKind::Application),
            principal: Some(PrincipalReference {
                namespace: "nagi.user".into(),
                id: "user-7".into(),
            }),
            app_id: Some("org.nagi.notes".into()),
            target: Some(target("note-42")),
            action_type: Some(ActionType {
                namespace: "notes".into(),
                name: "block.update".into(),
            }),
            transaction_id: Some(transaction_id),
            reversibility: Some(ReversibilityClass::SnapshotRequired),
            ..ActivityQuery::default()
        })
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id.as_str(), "query-entry");
    assert!(matches!(
        ledger.query(&ActivityQuery {
            time: Some(TimeRange {
                from_ms: Some(20),
                through_ms: Some(10),
            }),
            ..ActivityQuery::default()
        }),
        Err(LedgerError::InvalidQuery(_))
    ));
}

#[test]
fn sensitive_metadata_cannot_store_raw_values_and_payload_state_is_explicit() {
    let mut unsafe_entry = entry(
        "private-1",
        1,
        None,
        Reversibility::Unknown {
            reason: "not assessed".into(),
        },
    );
    unsafe_entry.metadata.insert(
        "clipboard.text".into(),
        MetadataField {
            sensitivity: FieldSensitivity::Secret,
            disposition: FieldDisposition::Recorded,
            value: Some(MetadataValue::Text("secret body".into())),
            reason: None,
        },
    );
    assert!(unsafe_entry.validate().is_err());
    let mut ledger = ledger();
    let empty = ledger.serialize().unwrap();
    assert!(ledger.append_entry(unsafe_entry).is_err());
    assert_eq!(ledger.serialize().unwrap(), empty);

    let mut safe_entry = entry(
        "private-2",
        1,
        None,
        Reversibility::Unknown {
            reason: "not assessed".into(),
        },
    );
    safe_entry.metadata.insert(
        "clipboard.text".into(),
        MetadataField {
            sensitivity: FieldSensitivity::Secret,
            disposition: FieldDisposition::Redacted,
            value: None,
            reason: Some("secret fields are omitted".into()),
        },
    );
    safe_entry.payload = Some(PayloadMetadata {
        availability: PayloadAvailability::Unavailable,
        snapshot_id: None,
        reason: Some("no authorized snapshot reference".into()),
    });
    safe_entry.metadata.insert(
        "document.body".into(),
        MetadataField {
            sensitivity: FieldSensitivity::Sensitive,
            disposition: FieldDisposition::Omitted,
            value: None,
            reason: None,
        },
    );
    safe_entry.summary = HumanSummary::Public("Restored a note revision".into());
    safe_entry.action_type.name = "revision.restore".into();
    safe_entry.validate().unwrap();
    ledger.append_entry(safe_entry).unwrap();
    let serialized = String::from_utf8(ledger.serialize().unwrap()).unwrap();
    assert!(!serialized.contains("secret body"));
    assert!(serialized.contains("redacted"));
    assert!(serialized.contains("unavailable"));
    let reopened = ActivityLedger::from_json(serialized.as_bytes()).unwrap();
    let entries = reopened
        .query(&ActivityQuery {
            target: Some(target("note-42")),
            ..ActivityQuery::default()
        })
        .unwrap();
    assert_eq!(entries.len(), 1);
    let restored = &entries[0];
    assert_eq!(restored.action_type.name, "revision.restore");
    assert_eq!(
        restored.metadata["clipboard.text"].disposition,
        FieldDisposition::Redacted
    );
    assert_eq!(
        restored.metadata["document.body"].disposition,
        FieldDisposition::Omitted
    );
    assert!(restored
        .metadata
        .values()
        .all(|field| field.value.is_none()));
    assert_eq!(
        restored.payload.as_ref().unwrap().availability,
        PayloadAvailability::Unavailable
    );
    assert_eq!(reopened.serialize().unwrap(), serialized.as_bytes());
}

#[test]
fn snapshot_store_validates_manifest_digest_and_parent_link() {
    let mut snapshots = InMemorySnapshotStore::default();
    let parent = snapshot(
        "snap-parent",
        scope_for_note(),
        LedgerBoundary {
            sequence: 0,
            record_hash: None,
        },
    );
    snapshots.insert(parent.clone()).unwrap();
    let child = SnapshotManifest {
        id: SnapshotId::new("snap-child").unwrap(),
        parent_snapshot: Some(parent.id),
        ..parent
    };
    snapshots.insert(child).unwrap();
    assert_eq!(snapshots.len(), 2);

    let invalid = SnapshotManifest {
        id: SnapshotId::new("snap-invalid").unwrap(),
        content_digest: "not-a-digest".into(),
        parent_snapshot: None,
        ..snapshot(
            "snap-template",
            scope_for_note(),
            LedgerBoundary {
                sequence: 0,
                record_hash: None,
            },
        )
    };
    assert!(matches!(
        snapshots.insert(invalid),
        Err(StoreError::InvalidSnapshot(_))
    ));
}

#[test]
fn missing_or_incompatible_snapshot_never_produces_an_executable_plan() {
    let mut ledger = ledger();
    let transaction_id = ledger
        .start_transaction(transaction("snapshot-tx", 1))
        .unwrap();
    let snapshot_boundary = ledger.current_boundary().unwrap();
    let snapshot_id = SnapshotId::new("snapshot-missing").unwrap();
    let mut draft = entry(
        "snapshot-entry",
        2,
        Some("snapshot-tx"),
        Reversibility::SnapshotRequired {
            snapshot_id: Some(snapshot_id.clone()),
        },
    );
    draft.snapshot_refs.push(snapshot_id.clone());
    ledger.append_entry(draft).unwrap();
    ledger.commit_transaction(&transaction_id, 3).unwrap();

    let missing = ledger
        .plan_transaction_restore(
            &transaction_id,
            &InMemorySnapshotStore::default(),
            Some("state-v1"),
        )
        .unwrap();
    assert!(!missing.executable);
    assert!(missing.blockers.contains(&PlanBlocker::MissingSnapshot {
        snapshot_id: snapshot_id.clone()
    }));

    let mut snapshots = InMemorySnapshotStore::default();
    snapshots
        .insert(snapshot(
            "snapshot-missing",
            scope_for_note(),
            snapshot_boundary,
        ))
        .unwrap();
    let mismatch = ledger
        .plan_transaction_restore(&transaction_id, &snapshots, Some("state-v2"))
        .unwrap();
    assert!(!mismatch.executable);
    assert!(mismatch
        .blockers
        .iter()
        .any(|reason| matches!(reason, PlanBlocker::CompatibilityMismatch { .. })));
}

#[test]
fn snapshot_store_returning_a_different_manifest_id_is_rejected() {
    let mut ledger = ledger();
    let transaction_id = ledger
        .start_transaction(transaction("mismatched-snapshot-tx", 1))
        .unwrap();
    let requested_id = SnapshotId::new("requested-snapshot").unwrap();
    let returned_id = SnapshotId::new("different-snapshot").unwrap();
    let boundary = ledger.current_boundary().unwrap();
    let mut draft = entry(
        "mismatched-snapshot-entry",
        2,
        Some("mismatched-snapshot-tx"),
        Reversibility::SnapshotRequired {
            snapshot_id: Some(requested_id.clone()),
        },
    );
    draft.snapshot_refs.push(requested_id.clone());
    ledger.append_entry(draft).unwrap();
    ledger.commit_transaction(&transaction_id, 3).unwrap();

    let snapshots = MismatchedSnapshotStore {
        requested: requested_id.clone(),
        returned: snapshot("different-snapshot", scope_for_note(), boundary),
    };
    let plan = ledger
        .plan_transaction_restore(&transaction_id, &snapshots, Some("state-v1"))
        .unwrap();

    assert!(!plan.executable);
    assert!(plan.steps.is_empty());
    assert!(plan.blockers.iter().any(|blocker| matches!(
        blocker,
        PlanBlocker::InvalidSnapshotManifest { snapshot_id, reason }
            if snapshot_id == &requested_id && reason.contains("does not match requested id")
    )));
    assert!(!plan.required_snapshots.contains(&returned_id));
}

#[test]
fn snapshot_parent_dependencies_are_resolved_in_base_before_child_order() {
    let mut ledger = ledger();
    let transaction_id = ledger
        .start_transaction(transaction("snapshot-parent-tx", 1))
        .unwrap();
    let boundary = ledger.current_boundary().unwrap();
    let mut snapshots = InMemorySnapshotStore::default();
    let parent = snapshot("a-parent", scope_for_note(), boundary.clone());
    snapshots.insert(parent.clone()).unwrap();
    let child_id = SnapshotId::new("b-child").unwrap();
    snapshots
        .insert(SnapshotManifest {
            id: child_id.clone(),
            parent_snapshot: Some(parent.id.clone()),
            ..snapshot("b-child", scope_for_note(), boundary)
        })
        .unwrap();

    let mut draft = entry(
        "snapshot-parent-entry",
        2,
        Some("snapshot-parent-tx"),
        Reversibility::SnapshotRequired {
            snapshot_id: Some(child_id.clone()),
        },
    );
    draft.snapshot_refs.push(child_id);
    ledger.append_entry(draft).unwrap();
    ledger.commit_transaction(&transaction_id, 3).unwrap();

    let plan = ledger
        .plan_transaction_restore(&transaction_id, &snapshots, Some("state-v1"))
        .unwrap();
    assert!(plan.executable);
    assert_eq!(plan.required_snapshots.len(), 2);
    assert_eq!(plan.steps.len(), 2);
    assert!(matches!(
        &plan.steps[0],
        RestoreStep::SnapshotRestore { snapshot_id, .. } if snapshot_id.as_str() == "a-parent"
    ));
    assert!(matches!(
        &plan.steps[1],
        RestoreStep::SnapshotRestore { snapshot_id, .. } if snapshot_id.as_str() == "b-child"
    ));
}

#[test]
fn deep_snapshot_parent_chain_is_resolved_without_recursive_stack_growth() {
    const CHAIN_LENGTH: usize = 4096;

    let mut ledger = ledger();
    let transaction_id = ledger
        .start_transaction(transaction("deep-snapshot-chain-tx", 1))
        .unwrap();
    let boundary = ledger.current_boundary().unwrap();
    let scope = scope_for_note();
    let mut snapshots = SnapshotMap::default();
    let mut parent_snapshot = None;
    let mut first_id = None;
    let mut last_id = None;

    for index in 0..CHAIN_LENGTH {
        let id = SnapshotId::new(format!("deep-snapshot-{index:05}")).unwrap();
        let manifest = SnapshotManifest {
            parent_snapshot,
            ..snapshot(id.as_str(), scope.clone(), boundary.clone())
        };
        if first_id.is_none() {
            first_id = Some(id.clone());
        }
        parent_snapshot = Some(id.clone());
        last_id = Some(id.clone());
        snapshots.0.insert(id, manifest);
    }

    let target_snapshot = last_id.unwrap();
    let mut draft = entry(
        "deep-snapshot-chain-entry",
        2,
        Some("deep-snapshot-chain-tx"),
        Reversibility::SnapshotRequired {
            snapshot_id: Some(target_snapshot.clone()),
        },
    );
    draft.snapshot_refs.push(target_snapshot.clone());
    ledger.append_entry(draft).unwrap();
    ledger.commit_transaction(&transaction_id, 3).unwrap();

    std::thread::Builder::new()
        .name("deep-snapshot-chain".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let plan = ledger
                .plan_transaction_restore(&transaction_id, &snapshots, Some("state-v1"))
                .unwrap();
            assert!(plan.executable);
            assert!(plan.blockers.is_empty());
            assert_eq!(plan.required_snapshots.len(), CHAIN_LENGTH);
            assert_eq!(plan.steps.len(), CHAIN_LENGTH);
            assert!(matches!(
                &plan.steps[0],
                RestoreStep::SnapshotRestore { snapshot_id, .. }
                    if Some(snapshot_id) == first_id.as_ref()
            ));
            assert!(matches!(
                plan.steps.last(),
                Some(RestoreStep::SnapshotRestore { snapshot_id, .. })
                    if snapshot_id == &target_snapshot
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn snapshot_parent_must_match_the_child_document_scope() {
    let mut ledger = ledger();
    let transaction_id = ledger
        .start_transaction(transaction("parent-scope-tx", 1))
        .unwrap();
    let boundary = ledger.current_boundary().unwrap();
    let scope = scope_for_note();
    let parent = snapshot("scope-parent", scope.clone(), boundary.clone());
    let child = SnapshotManifest {
        parent_snapshot: Some(parent.id.clone()),
        ..snapshot("scope-child", scope, boundary)
    };
    let mut draft = entry(
        "parent-scope-entry",
        2,
        Some("parent-scope-tx"),
        Reversibility::SnapshotRequired {
            snapshot_id: Some(child.id.clone()),
        },
    );
    draft.snapshot_refs.push(child.id.clone());
    ledger.append_entry(draft).unwrap();
    ledger.commit_transaction(&transaction_id, 3).unwrap();

    let wrong_parent = SnapshotManifest {
        scope: ScopeReference {
            external_id: "other-note".into(),
            ..parent.scope.clone()
        },
        ..parent.clone()
    };
    let snapshots = SnapshotMap(BTreeMap::from([
        (parent.id.clone(), wrong_parent),
        (child.id.clone(), child.clone()),
    ]));
    let rejected = ledger
        .plan_transaction_restore(&transaction_id, &snapshots, Some("state-v1"))
        .unwrap();
    assert!(!rejected.executable);
    assert!(rejected.steps.is_empty());
    assert_eq!(
        rejected.blockers,
        vec![PlanBlocker::SnapshotScopeMismatch {
            snapshot_id: parent.id.clone(),
        }]
    );

    let snapshots = SnapshotMap(BTreeMap::from([
        (parent.id.clone(), parent.clone()),
        (child.id.clone(), child.clone()),
    ]));
    let accepted = ledger
        .plan_transaction_restore(&transaction_id, &snapshots, Some("state-v1"))
        .unwrap();
    assert!(accepted.executable);
    assert!(accepted.blockers.is_empty());
    assert_eq!(
        accepted.steps,
        vec![
            RestoreStep::SnapshotRestore {
                snapshot_id: parent.id,
                scope: parent.scope,
            },
            RestoreStep::SnapshotRestore {
                snapshot_id: child.id,
                scope: child.scope,
            },
        ]
    );
}

#[test]
fn shared_snapshot_must_predate_each_action() {
    struct CountingSnapshots {
        store: InMemorySnapshotStore,
        reads: Cell<usize>,
    }

    impl SnapshotStore for CountingSnapshots {
        fn get_manifest(&self, id: &SnapshotId) -> Result<Option<SnapshotManifest>, StoreError> {
            self.reads.set(self.reads.get() + 1);
            self.store.get_manifest(id)
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum LateBoundary {
        None,
        Snapshot,
        Parent,
        Grandparent,
    }

    for late_boundary in [
        LateBoundary::None,
        LateBoundary::Snapshot,
        LateBoundary::Parent,
        LateBoundary::Grandparent,
    ] {
        let mut ledger = ledger();
        let transaction_id = ledger
            .start_transaction(transaction("shared-snapshot-tx", 1))
            .unwrap();
        let before_actions = ledger.current_boundary().unwrap();
        let snapshot_id = SnapshotId::new("shared-snapshot").unwrap();
        let action = |id, timestamp_ms| {
            let mut draft = entry(
                id,
                timestamp_ms,
                Some(transaction_id.as_str()),
                Reversibility::SnapshotRequired {
                    snapshot_id: Some(snapshot_id.clone()),
                },
            );
            draft.snapshot_refs.push(snapshot_id.clone());
            draft
        };
        let earlier = ledger.append_entry(action("earlier-action", 2)).unwrap();
        let between_actions = ledger.current_boundary().unwrap();
        ledger.append_entry(action("later-action", 3)).unwrap();
        ledger.commit_transaction(&transaction_id, 4).unwrap();

        let mut snapshots = InMemorySnapshotStore::default();
        let mut manifest = snapshot(
            snapshot_id.as_str(),
            scope_for_note(),
            if late_boundary == LateBoundary::Snapshot {
                between_actions.clone()
            } else {
                before_actions.clone()
            },
        );
        let mut expected_steps = Vec::new();
        let mut expected_snapshots = Vec::new();
        let mut too_late = (late_boundary == LateBoundary::Snapshot).then(|| snapshot_id.clone());
        if matches!(
            late_boundary,
            LateBoundary::Parent | LateBoundary::Grandparent
        ) {
            let mut parent = snapshot(
                "parent-snapshot",
                scope_for_note(),
                if late_boundary == LateBoundary::Parent {
                    between_actions.clone()
                } else {
                    before_actions
                },
            );
            if late_boundary == LateBoundary::Grandparent {
                let grandparent =
                    snapshot("grandparent-snapshot", scope_for_note(), between_actions);
                parent.parent_snapshot = Some(grandparent.id.clone());
                expected_steps.push(RestoreStep::SnapshotRestore {
                    snapshot_id: grandparent.id.clone(),
                    scope: grandparent.scope.clone(),
                });
                expected_snapshots.push(grandparent.id.clone());
                too_late = Some(grandparent.id.clone());
                snapshots.insert(grandparent).unwrap();
            } else {
                too_late = Some(parent.id.clone());
            }
            manifest.parent_snapshot = Some(parent.id.clone());
            expected_steps.push(RestoreStep::SnapshotRestore {
                snapshot_id: parent.id.clone(),
                scope: parent.scope.clone(),
            });
            expected_snapshots.push(parent.id.clone());
            snapshots.insert(parent).unwrap();
        }
        expected_steps.push(RestoreStep::SnapshotRestore {
            snapshot_id: snapshot_id.clone(),
            scope: scope_for_note(),
        });
        expected_snapshots.push(snapshot_id);
        snapshots.insert(manifest).unwrap();
        let snapshots = CountingSnapshots {
            store: snapshots,
            reads: Cell::new(0),
        };
        let plan = ledger
            .plan_transaction_restore(&transaction_id, &snapshots, Some("state-v1"))
            .unwrap();
        let expected_blockers: Vec<_> = too_late
            .map(|snapshot_id| PlanBlocker::SnapshotNotBeforeAction {
                snapshot_id,
                entry_id: earlier.id,
            })
            .into_iter()
            .collect();
        assert_eq!(plan.blockers, expected_blockers);
        assert_eq!(plan.executable, expected_blockers.is_empty());
        assert_eq!(plan.required_snapshots, expected_snapshots);
        assert_eq!(plan.steps, expected_steps);
        assert_eq!(snapshots.reads.get(), expected_snapshots.len());
    }
}

#[test]
fn shared_snapshot_scope_is_checked_for_each_action_in_both_orders() {
    let snapshot_scope = scope_for_note();
    let mut other_scope = snapshot_scope.clone();
    other_scope.external_id = "note-99".into();

    for (case, entry_scopes, expected_executable, expected_reads) in [
        ("same-document", ["note-42", "note-42"], true, 1),
        ("matching-action-first", ["note-99", "note-42"], false, 1),
        ("mismatching-action-first", ["note-42", "note-99"], false, 2),
    ] {
        let mut ledger = ledger();
        let transaction_id = ledger.start_transaction(transaction(case, 1)).unwrap();
        let boundary = ledger.current_boundary().unwrap();
        let snapshot_id = SnapshotId::new(format!("shared-{case}")).unwrap();
        for (index, external_id) in entry_scopes.into_iter().enumerate() {
            let mut draft = entry(
                &format!("{case}-{index}"),
                2 + index as i64,
                Some(case),
                Reversibility::SnapshotRequired {
                    snapshot_id: Some(snapshot_id.clone()),
                },
            );
            draft.target.external_id = external_id.into();
            draft.snapshot_refs.push(snapshot_id.clone());
            ledger.append_entry(draft).unwrap();
        }
        ledger.commit_transaction(&transaction_id, 4).unwrap();

        let store = SnapshotMap(BTreeMap::from([(
            snapshot_id.clone(),
            snapshot(snapshot_id.as_str(), snapshot_scope.clone(), boundary),
        )]));
        let snapshots = CountingSnapshotMap {
            store,
            reads: Cell::new(0),
        };
        let plan = ledger
            .plan_transaction_restore(&transaction_id, &snapshots, Some("state-v1"))
            .unwrap();
        let expected_blockers = if expected_executable {
            Vec::new()
        } else {
            vec![PlanBlocker::SnapshotScopeMismatch {
                snapshot_id: snapshot_id.clone(),
            }]
        };

        assert_eq!(plan.executable, expected_executable, "{case}");
        assert_eq!(plan.blockers, expected_blockers, "{case}");
        assert_eq!(
            plan.steps,
            vec![RestoreStep::SnapshotRestore {
                snapshot_id: snapshot_id.clone(),
                scope: snapshot_scope.clone(),
            }],
            "{case}"
        );
        assert_eq!(snapshots.reads.get(), expected_reads, "{case}");
    }
}

#[test]
fn cached_parent_snapshot_scope_is_rechecked_without_reread() {
    let mut ledger = ledger();
    let transaction_id = ledger
        .start_transaction(transaction("shared-parent-scope-tx", 1))
        .unwrap();
    let boundary = ledger.current_boundary().unwrap();
    let parent_scope = scope_for_note();
    let mut other_scope = parent_scope.clone();
    other_scope.external_id = "note-99".into();
    let parent = snapshot("shared-parent", parent_scope.clone(), boundary.clone());
    let mut matching_child = snapshot("matching-child", parent_scope.clone(), boundary.clone());
    matching_child.parent_snapshot = Some(parent.id.clone());
    let mut mismatching_child = snapshot("mismatching-child", other_scope, boundary);
    mismatching_child.parent_snapshot = Some(parent.id.clone());

    for (entry_id, timestamp, external_id, child) in [
        ("other-document-action", 2, "note-99", &mismatching_child),
        ("matching-document-action", 3, "note-42", &matching_child),
    ] {
        let mut draft = entry(
            entry_id,
            timestamp,
            Some("shared-parent-scope-tx"),
            Reversibility::SnapshotRequired {
                snapshot_id: Some(child.id.clone()),
            },
        );
        draft.target.external_id = external_id.into();
        draft.snapshot_refs.push(child.id.clone());
        ledger.append_entry(draft).unwrap();
    }
    ledger.commit_transaction(&transaction_id, 4).unwrap();

    let store = SnapshotMap(BTreeMap::from([
        (parent.id.clone(), parent.clone()),
        (matching_child.id.clone(), matching_child.clone()),
        (mismatching_child.id.clone(), mismatching_child),
    ]));
    let snapshots = CountingSnapshotMap {
        store,
        reads: Cell::new(0),
    };
    let plan = ledger
        .plan_transaction_restore(&transaction_id, &snapshots, Some("state-v1"))
        .unwrap();

    assert!(!plan.executable);
    assert_eq!(
        plan.blockers,
        vec![PlanBlocker::SnapshotScopeMismatch {
            snapshot_id: parent.id.clone(),
        }]
    );
    assert_eq!(
        plan.steps,
        vec![
            RestoreStep::SnapshotRestore {
                snapshot_id: parent.id.clone(),
                scope: parent.scope.clone(),
            },
            RestoreStep::SnapshotRestore {
                snapshot_id: matching_child.id.clone(),
                scope: matching_child.scope.clone(),
            },
        ]
    );
    assert_eq!(snapshots.reads.get(), 3);
}

#[test]
fn sibling_snapshots_share_one_parent_step_in_transaction_preview() {
    let mut ledger = ledger();
    let transaction_id = ledger
        .start_transaction(transaction("sibling-snapshots-tx", 1))
        .unwrap();
    let boundary = ledger.current_boundary().unwrap();
    let scope = scope_for_note();
    let parent = snapshot("z-base", scope.clone(), boundary.clone());
    let earlier = SnapshotManifest {
        parent_snapshot: Some(parent.id.clone()),
        ..snapshot("a-first", scope.clone(), boundary.clone())
    };
    let later = SnapshotManifest {
        parent_snapshot: Some(parent.id.clone()),
        ..snapshot("b-second", scope.clone(), boundary)
    };
    for (entry_id, timestamp, manifest) in
        [("first-action", 2, &earlier), ("second-action", 3, &later)]
    {
        let mut draft = entry(
            entry_id,
            timestamp,
            Some(transaction_id.as_str()),
            Reversibility::SnapshotRequired {
                snapshot_id: Some(manifest.id.clone()),
            },
        );
        draft.snapshot_refs.push(manifest.id.clone());
        ledger.append_entry(draft).unwrap();
    }
    ledger.commit_transaction(&transaction_id, 4).unwrap();

    let required = vec![earlier.id.clone(), later.id.clone(), parent.id.clone()];
    let expected = [&parent, &later, &earlier].map(|manifest| RestoreStep::SnapshotRestore {
        snapshot_id: manifest.id.clone(),
        scope: scope.clone(),
    });
    let mut snapshots = InMemorySnapshotStore::default();
    for manifest in [parent, earlier, later] {
        snapshots.insert(manifest).unwrap();
    }
    let plan = ledger
        .plan_transaction_restore(&transaction_id, &snapshots, Some("state-v1"))
        .unwrap();
    assert!(plan.executable);
    assert!(plan.blockers.is_empty());
    assert_eq!(plan.required_snapshots, required);
    assert_eq!(plan.steps, expected);
}

#[test]
fn missing_or_cyclic_snapshot_dependencies_are_non_executable() {
    let mut ledger = ledger();
    let transaction_id = ledger
        .start_transaction(transaction("snapshot-cycle-tx", 1))
        .unwrap();
    let boundary = ledger.current_boundary().unwrap();
    let first_id = SnapshotId::new("cycle-first").unwrap();
    let second_id = SnapshotId::new("cycle-second").unwrap();
    let mut snapshots = SnapshotMap::default();
    snapshots.0.insert(
        first_id.clone(),
        SnapshotManifest {
            parent_snapshot: Some(second_id.clone()),
            ..snapshot("cycle-first", scope_for_note(), boundary.clone())
        },
    );
    snapshots.0.insert(
        second_id.clone(),
        SnapshotManifest {
            parent_snapshot: Some(first_id.clone()),
            ..snapshot("cycle-second", scope_for_note(), boundary)
        },
    );
    let mut draft = entry(
        "snapshot-cycle-entry",
        2,
        Some("snapshot-cycle-tx"),
        Reversibility::SnapshotRequired {
            snapshot_id: Some(first_id.clone()),
        },
    );
    draft.snapshot_refs.push(first_id);
    ledger.append_entry(draft).unwrap();
    ledger.commit_transaction(&transaction_id, 3).unwrap();

    let plan = ledger
        .plan_transaction_restore(&transaction_id, &snapshots, Some("state-v1"))
        .unwrap();
    assert!(!plan.executable);
    assert!(plan
        .blockers
        .iter()
        .any(|blocker| matches!(blocker, PlanBlocker::SnapshotDependencyCycle { .. })));
}

#[test]
fn transaction_reversibility_distinguishes_exact_compensation_and_irreversible() {
    let mut ledger = ledger();
    let id = ledger.start_transaction(transaction("classes", 1)).unwrap();
    for (entry_id, classification) in [
        ("exact", Reversibility::ExactReversible),
        (
            "compensate",
            Reversibility::CompensationRequired {
                contract_id: "mail.send-reversal-v1".into(),
            },
        ),
        (
            "irreversible",
            Reversibility::Irreversible {
                reason: "external recipient already received message".into(),
            },
        ),
    ] {
        ledger
            .append_entry(entry(entry_id, 2, Some("classes"), classification))
            .unwrap();
    }
    ledger.commit_transaction(&id, 3).unwrap();
    let plan = ledger
        .plan_transaction_restore(&id, &InMemorySnapshotStore::default(), None)
        .unwrap();
    assert!(!plan.executable);
    assert!(plan.steps.iter().any(|step| matches!(
        step,
        RestoreStep::ExactUndo { entry_id } if entry_id.as_str() == "exact"
    )));
    assert!(plan.steps.iter().any(|step| matches!(
        step,
        RestoreStep::Compensation { entry_id, contract_id }
            if entry_id.as_str() == "compensate" && contract_id == "mail.send-reversal-v1"
    )));
    assert!(plan.blockers.iter().any(|blocker| matches!(
        blocker,
        PlanBlocker::IrreversibleAction { entry_id, .. }
            if entry_id.as_str() == "irreversible"
    )));
}

#[test]
fn restore_point_rejects_missing_scopes_and_unmatched_ledger_boundary() {
    let mut ledger = ledger();
    let mut invalid = RestorePointDraft {
        schema_version: SCHEMA_VERSION,
        id: RestorePointId::new("bad-point").unwrap(),
        timestamp_ms: 10,
        label: HumanSummary::Public("Before edits".into()),
        snapshot_ids: vec![SnapshotId::new("snap-1").unwrap()],
        ledger_boundary: LedgerBoundary {
            sequence: 7,
            record_hash: Some("b".repeat(64)),
        },
        scopes: vec![scope_for_note()],
        compatibility_version: "state-v1".into(),
        source_transaction: None,
    };
    assert!(matches!(
        ledger.record_restore_point(invalid.clone()),
        Err(LedgerError::InvalidTransition(_))
    ));
    invalid.ledger_boundary = LedgerBoundary {
        sequence: 0,
        record_hash: None,
    };
    assert!(ledger.record_restore_point(invalid).is_ok());
}

#[test]
fn restore_point_preview_preserves_snapshot_backend_failure_until_retry() {
    struct RecoveringSnapshotStore {
        manifest: SnapshotManifest,
        calls: Cell<usize>,
    }

    impl SnapshotStore for RecoveringSnapshotStore {
        fn get_manifest(&self, id: &SnapshotId) -> Result<Option<SnapshotManifest>, StoreError> {
            assert_eq!(id, &self.manifest.id);
            self.calls.set(self.calls.get() + 1);
            if self.calls.get() == 1 {
                return Err(StoreError::CheckpointMismatch);
            }
            Ok(Some(self.manifest.clone()))
        }
    }

    let mut ledger = ledger();
    let boundary = ledger.current_boundary().unwrap();
    let scope = scope_for_note();
    let manifest = snapshot("snap-recovering", scope.clone(), boundary.clone());
    let snapshot_id = manifest.id.clone();
    let snapshots = RecoveringSnapshotStore {
        manifest,
        calls: Cell::new(0),
    };
    let point_id = RestorePointId::new("recovering-point").unwrap();
    ledger
        .record_restore_point(RestorePointDraft {
            schema_version: SCHEMA_VERSION,
            id: point_id.clone(),
            timestamp_ms: 10,
            label: HumanSummary::Public("Before edits".into()),
            snapshot_ids: vec![snapshot_id.clone()],
            ledger_boundary: boundary,
            scopes: vec![scope],
            compatibility_version: "state-v1".into(),
            source_transaction: None,
        })
        .unwrap();

    let first = ledger
        .plan_restore_point(&point_id, &snapshots, None)
        .unwrap();
    assert!(!first.executable);
    assert!(first.steps.is_empty());
    assert_eq!(first.required_snapshots, vec![snapshot_id.clone()]);
    assert!(first
        .blockers
        .contains(&PlanBlocker::SnapshotBackendUnavailable { snapshot_id }));
    assert_eq!(snapshots.calls.get(), 1);

    let retry = ledger
        .plan_restore_point(&point_id, &snapshots, None)
        .unwrap();
    assert!(retry.executable);
    assert!(retry.blockers.is_empty());
    assert_eq!(retry.steps.len(), 1);
    assert_eq!(snapshots.calls.get(), 2);
}

#[test]
fn restore_point_plan_reverses_exact_changes_outside_snapshotted_scopes() {
    let mut ledger = ledger();
    let source_transaction = ledger
        .start_transaction(transaction("point-source", 1))
        .unwrap();
    ledger.commit_transaction(&source_transaction, 2).unwrap();
    let boundary = ledger.current_boundary().unwrap();
    let covered_scope = scope_for_note();
    let snapshot_id = SnapshotId::new("point-base-snapshot").unwrap();
    let mut snapshots = InMemorySnapshotStore::default();
    snapshots
        .insert(snapshot(
            snapshot_id.as_str(),
            covered_scope.clone(),
            boundary.clone(),
        ))
        .unwrap();
    let point_id = RestorePointId::new("point-base").unwrap();
    ledger
        .record_restore_point(RestorePointDraft {
            schema_version: SCHEMA_VERSION,
            id: point_id.clone(),
            timestamp_ms: 3,
            label: HumanSummary::Public("Before an unrelated note was created".into()),
            snapshot_ids: vec![snapshot_id],
            ledger_boundary: boundary,
            scopes: vec![covered_scope],
            compatibility_version: "state-v1".into(),
            source_transaction: Some(source_transaction),
        })
        .unwrap();
    let mut later_action = entry(
        "point-later-action",
        4,
        None,
        Reversibility::ExactReversible,
    );
    later_action.target.external_id = "note-created-later".into();
    ledger.append_entry(later_action).unwrap();

    let plan = ledger
        .plan_restore_point(&point_id, &snapshots, Some("state-v1"))
        .unwrap();
    assert!(plan.executable);
    assert!(plan.steps.iter().any(|step| matches!(
        step,
        RestoreStep::ExactUndo { entry_id } if entry_id.as_str() == "point-later-action"
    )));
    assert!(plan
        .affected_scopes
        .iter()
        .any(|scope| { scope.external_id == "note-created-later" }));
}

#[test]
fn restore_point_plan_blocks_uncaptured_scope_and_uncommitted_transaction() {
    let mut ledger = ledger();
    let source_transaction = ledger
        .start_transaction(transaction("point-source-unsafe", 1))
        .unwrap();
    ledger.commit_transaction(&source_transaction, 2).unwrap();
    let boundary = ledger.current_boundary().unwrap();
    let covered_scope = scope_for_note();
    let snapshot_id = SnapshotId::new("point-unsafe-snapshot").unwrap();
    let mut snapshots = InMemorySnapshotStore::default();
    snapshots
        .insert(snapshot(
            snapshot_id.as_str(),
            covered_scope.clone(),
            boundary.clone(),
        ))
        .unwrap();
    let point_id = RestorePointId::new("point-unsafe").unwrap();
    ledger
        .record_restore_point(RestorePointDraft {
            schema_version: SCHEMA_VERSION,
            id: point_id.clone(),
            timestamp_ms: 3,
            label: HumanSummary::Public("Before an external action".into()),
            snapshot_ids: vec![snapshot_id],
            ledger_boundary: boundary,
            scopes: vec![covered_scope],
            compatibility_version: "state-v1".into(),
            source_transaction: Some(source_transaction),
        })
        .unwrap();
    let transaction_id = ledger
        .start_transaction(transaction("point-uncommitted", 4))
        .unwrap();
    let mut later_action = entry(
        "point-later-unsafe-action",
        5,
        Some("point-uncommitted"),
        Reversibility::SnapshotRequired { snapshot_id: None },
    );
    later_action.target.external_id = "uncaptured-resource".into();
    ledger.append_entry(later_action).unwrap();

    let plan = ledger
        .plan_restore_point(&point_id, &snapshots, Some("state-v1"))
        .unwrap();
    assert!(!plan.executable);
    assert!(plan.blockers.iter().any(|blocker| matches!(
        blocker,
        PlanBlocker::RestorePointScopeNotCaptured { entry_id, .. }
            if entry_id.as_str() == "point-later-unsafe-action"
    )));
    assert!(plan.blockers.iter().any(|blocker| matches!(
        blocker,
        PlanBlocker::TransactionNotCommitted { transaction_id: id }
            if id == &transaction_id
    )));
}

#[test]
fn serialization_roundtrip_and_unknown_versions_are_checked() {
    let mut ledger = ledger();
    ledger
        .append_entry(entry(
            "roundtrip-entry",
            42,
            None,
            Reversibility::ExactReversible,
        ))
        .unwrap();
    let bytes = ledger.serialize().unwrap();
    let decoded = ActivityLedger::from_json(&bytes).unwrap();
    assert_eq!(decoded.document().unwrap(), ledger.document().unwrap());

    let mut document = ledger.document().unwrap();
    document.schema_version = SCHEMA_VERSION + 1;
    let unknown = serde_json::to_vec(&document).unwrap();
    assert!(matches!(
        ActivityLedger::from_json(&unknown),
        Err(LedgerError::UnsupportedVersion {
            kind: "ledger document",
            ..
        })
    ));

    let mut entry_version = ledger.document().unwrap();
    if let LedgerPayload::ActivityEntry(entry) = &mut entry_version.records[0].payload {
        entry.schema_version = SCHEMA_VERSION + 1;
    }
    let entry_version = serde_json::to_vec(&entry_version).unwrap();
    assert!(ActivityLedger::from_json(&entry_version).is_err());

    let mut plan = RestorePlan {
        schema_version: SCHEMA_VERSION + 1,
        target: RestoreTarget::Transaction(TransactionId::new("future-tx").unwrap()),
        steps: Vec::new(),
        required_snapshots: Vec::new(),
        blockers: vec![PlanBlocker::NoRestorableActions],
        affected_scopes: Vec::new(),
        executable: false,
        execution_boundary: ExecutionBoundary::PlanOnlyFutureAuthorizedExecutorRequired,
    };
    assert!(plan.validate_version().is_err());
    plan.schema_version = SCHEMA_VERSION;
    let encoded = serde_json::to_vec(&plan).unwrap();
    let decoded: RestorePlan = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(decoded.schema_version, SCHEMA_VERSION);
}

#[test]
fn malformed_deserialized_identifiers_and_query_filters_are_rejected() {
    assert!(serde_json::from_str::<EntryId>("\"\"").is_err());

    let mut draft = entry("valid-entry", 10, None, Reversibility::ExactReversible);
    draft.id = EntryId(String::new());
    assert!(draft.validate().is_err());

    let mut draft = entry("valid-entry-2", 10, None, Reversibility::ExactReversible);
    draft.provenance.correlation_id = Some(CorrelationId("\n".into()));
    assert!(draft.validate().is_err());

    let ledger = ledger();
    let result = ledger.query(&ActivityQuery {
        transaction_id: Some(TransactionId(String::new())),
        ..ActivityQuery::default()
    });
    assert!(matches!(result, Err(LedgerError::Validation(_))));
}

#[test]
fn integrity_detects_record_edit_reorder_and_checkpoint_truncation() {
    let mut ledger = ledger();
    ledger
        .append_entry(entry(
            "integrity-1",
            1,
            None,
            Reversibility::ExactReversible,
        ))
        .unwrap();
    ledger
        .append_entry(entry(
            "integrity-2",
            2,
            None,
            Reversibility::ExactReversible,
        ))
        .unwrap();
    let original = ledger.document().unwrap();

    let mut edited = original.clone();
    if let LedgerPayload::ActivityEntry(entry) = &mut edited.records[0].payload {
        entry.summary = HumanSummary::Public("altered after append".into());
    }
    let bytes = serde_json::to_vec(&edited).unwrap();
    assert!(matches!(
        ActivityLedger::from_json(&bytes),
        Err(LedgerError::IntegrityMismatch { sequence: 1 })
    ));

    let mut reordered = original.clone();
    reordered.records.swap(0, 1);
    let bytes = serde_json::to_vec(&reordered).unwrap();
    assert!(ActivityLedger::from_json(&bytes).is_err());

    let mut truncated = original;
    truncated.records.pop();
    let bytes = serde_json::to_vec(&truncated).unwrap();
    assert!(matches!(
        ActivityLedger::from_json(&bytes),
        Err(LedgerError::CheckpointMismatch)
    ));
}

#[test]
fn append_order_is_stable_and_newest_first_is_an_explicit_query_choice() {
    let mut ledger = ledger();
    for (id, time) in [("first", 20), ("second", 10)] {
        ledger
            .append_entry(entry(
                id,
                time,
                None,
                Reversibility::Unknown {
                    reason: "not assessed".into(),
                },
            ))
            .unwrap();
    }
    let oldest = ledger.query(&ActivityQuery::default()).unwrap();
    let newest = ledger
        .query(&ActivityQuery {
            newest_first: true,
            ..ActivityQuery::default()
        })
        .unwrap();
    assert_eq!(oldest[0].id.as_str(), "first");
    assert_eq!(newest[0].id.as_str(), "second");
}

#[test]
fn recent_undo_candidates_are_newest_committed_first_and_keep_blockers() {
    let mut ledger = ledger();
    for (transaction_id, entry_id, reverse) in [
        ("old", "old-entry", Reversibility::ExactReversible),
        (
            "new",
            "new-entry",
            Reversibility::Unknown {
                reason: "provider does not report rollback support".into(),
            },
        ),
    ] {
        ledger
            .start_transaction(transaction(transaction_id, 1))
            .unwrap();
        ledger
            .append_entry(entry(entry_id, 2, Some(transaction_id), reverse))
            .unwrap();
        ledger
            .commit_transaction(&TransactionId::new(transaction_id).unwrap(), 3)
            .unwrap();
    }
    let candidates = ledger
        .undo_candidates(10, &InMemorySnapshotStore::default(), None)
        .unwrap();
    assert_eq!(candidates[0].transaction.id.as_str(), "new");
    assert!(!candidates[0].plan.executable);
    assert!(candidates[0]
        .plan
        .blockers
        .iter()
        .any(|blocker| matches!(blocker, PlanBlocker::UnknownReversibility { .. })));
    assert!(candidates[1].plan.executable);
}

#[test]
fn external_principal_references_remain_data_only() {
    let reference = PrincipalReference {
        namespace: "capability.identity".into(),
        id: "principal:42".into(),
    };
    let mut actor = actor(ActorKind::Ai);
    actor.principal = Some(reference.clone());
    actor.delegated_for = Some(PrincipalReference {
        namespace: "nagi.user".into(),
        id: "user-7".into(),
    });
    actor.validate().unwrap();
    let serialized = serde_json::to_string(&actor).unwrap();
    assert!(serialized.contains("capability.identity"));
    assert!(serialized.contains("principal:42"));
    assert!(!serialized.contains("authority"));
}
