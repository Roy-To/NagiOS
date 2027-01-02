//! Semantic Undo is planned and executed separately from the Activity ledger.

use crate::activity::RevisionId;
use crate::activity::{
    ActionKind, ActivityDraft, ActivityError, ActivityEvent, ActivitySink, Actor, CausalParent,
    EventId, EventResult, FailureCode, Provenance, Reversibility, TransactionId, UndoDescriptor,
};
use crate::{ActivityContext, ObjectId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UndoPlanId(pub u64);

#[derive(Debug, Eq, PartialEq)]
pub struct UndoPlan {
    id: UndoPlanId,
    source_event: EventId,
    transaction: Option<TransactionId>,
    correlation: Option<crate::activity::CorrelationId>,
    context: ActivityContext,
    object: ObjectId,
    descriptor: UndoDescriptor,
    conditional: bool,
}

impl UndoPlan {
    pub const fn id(&self) -> UndoPlanId {
        self.id
    }

    pub const fn source_event(&self) -> EventId {
        self.source_event
    }

    pub const fn transaction(&self) -> Option<TransactionId> {
        self.transaction
    }

    pub const fn object(&self) -> ObjectId {
        self.object
    }

    pub const fn descriptor(&self) -> UndoDescriptor {
        self.descriptor
    }

    pub const fn is_conditional(&self) -> bool {
        self.conditional
    }

    pub fn confirm(self, preconditions_checked: bool) -> Result<ConfirmedUndoPlan, UndoError> {
        if self.conditional && !preconditions_checked {
            return Err(UndoError::PreconditionsNotChecked);
        }
        Ok(ConfirmedUndoPlan { plan: self })
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct ConfirmedUndoPlan {
    plan: UndoPlan,
}

impl ConfirmedUndoPlan {
    pub const fn plan(&self) -> &UndoPlan {
        &self.plan
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UndoError {
    NotReversible,
    SourceActionDidNotSucceed,
    RequiresSingleObject,
    PreconditionsNotChecked,
    Capacity,
    Activity(ActivityError),
}

pub fn plan_undo(event: &ActivityEvent, id: UndoPlanId) -> Result<UndoPlan, UndoError> {
    let (descriptor, conditional) = match event.reversibility() {
        Reversibility::Reversible(descriptor) => (descriptor, false),
        Reversibility::ConditionallyReversible(descriptor) => (descriptor, true),
        Reversibility::Irreversible | Reversibility::Unknown => {
            return Err(UndoError::NotReversible)
        }
    };
    if event.result() != EventResult::Succeeded {
        return Err(UndoError::SourceActionDidNotSucceed);
    }
    let mut targets = event.targets();
    let object = targets.next().ok_or(UndoError::RequiresSingleObject)?;
    if targets.next().is_some() {
        return Err(UndoError::RequiresSingleObject);
    }
    Ok(UndoPlan {
        id,
        source_event: event.id(),
        transaction: event.transaction_id(),
        correlation: event.correlation_id(),
        context: event.context(),
        object,
        descriptor,
        conditional,
    })
}

pub trait UndoPolicy {
    fn authorize(&self, actor: Actor, plan: &UndoPlan) -> Result<(), FailureCode>;
}

pub trait UndoBackend {
    fn current_revision(&self, object: ObjectId) -> Option<RevisionId>;

    /// Must compare the expected revision again at mutation time to protect
    /// against a state change between precondition lookup and execution.
    fn apply_inverse(
        &mut self,
        object: ObjectId,
        descriptor: UndoDescriptor,
    ) -> Result<(), FailureCode>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UndoOutcome {
    event_id: EventId,
    result: EventResult,
}

impl UndoOutcome {
    pub const fn event_id(self) -> EventId {
        self.event_id
    }

    pub const fn result(self) -> EventResult {
        self.result
    }
}

/// Execute only a separately confirmed plan. Policy and stale-state checks run
/// before mutation; every completed or denied attempt appends a result event.
pub fn execute_undo(
    confirmation: ConfirmedUndoPlan,
    actor: Actor,
    provenance: Provenance,
    occurred_at: crate::activity::Timestamp,
    policy: &dyn UndoPolicy,
    backend: &mut dyn UndoBackend,
    activity: &mut dyn ActivitySink,
) -> Result<UndoOutcome, UndoError> {
    let plan = confirmation.plan;
    if !activity.can_append() {
        return Err(UndoError::Capacity);
    }
    ActivityDraft::new(occurred_at, actor, plan.context, ActionKind::UndoApplied)
        .with_provenance(provenance)
        .with_target(plan.object)
        .map_err(UndoError::Activity)?
        .with_result(EventResult::Pending)
        .validate()
        .map_err(UndoError::Activity)?;
    let result = match policy.authorize(actor, &plan) {
        Err(failure) => EventResult::Failed(failure),
        Ok(()) => match backend.current_revision(plan.object) {
            None => EventResult::Failed(FailureCode::MissingObject),
            Some(current) if current != plan.descriptor.expected_current() => {
                EventResult::Failed(FailureCode::StaleState)
            }
            Some(_) => match backend.apply_inverse(plan.object, plan.descriptor) {
                Ok(()) => EventResult::Succeeded,
                Err(failure) => EventResult::Failed(failure),
            },
        },
    };
    let action = if result == EventResult::Succeeded {
        ActionKind::UndoApplied
    } else {
        ActionKind::OperationFailed
    };
    let mut event = ActivityDraft::new(occurred_at, actor, plan.context, action)
        .with_provenance(provenance)
        .with_target(plan.object)
        .map_err(UndoError::Activity)?
        .with_parent(CausalParent(plan.source_event))
        .with_result(result);
    if let Some(transaction) = plan.transaction {
        event = event.with_transaction(transaction);
    }
    if let Some(correlation) = plan.correlation {
        event = event.with_correlation(correlation);
    }
    let event = event.validate_for_append().map_err(UndoError::Activity)?;
    let event_id = activity.append(event).map_err(UndoError::Activity)?;
    Ok(UndoOutcome { event_id, result })
}

#[cfg(any(test, feature = "sandbox"))]
pub mod sandbox {
    use super::*;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct SandboxRevision {
        object: ObjectId,
        revision: RevisionId,
    }

    /// Small, deterministic backend for exercising Undo semantics off-target.
    pub struct InMemoryUndoSandbox {
        revisions: [Option<SandboxRevision>; 16],
        fail_next: Option<FailureCode>,
    }

    impl InMemoryUndoSandbox {
        pub const fn new() -> Self {
            Self {
                revisions: [None; 16],
                fail_next: None,
            }
        }

        pub fn insert(
            &mut self,
            object: ObjectId,
            revision: RevisionId,
        ) -> Result<(), FailureCode> {
            if let Some(slot) = self
                .revisions
                .iter_mut()
                .find(|slot| slot.is_some_and(|entry| entry.object == object))
            {
                *slot = Some(SandboxRevision { object, revision });
                return Ok(());
            }
            let slot = self
                .revisions
                .iter_mut()
                .find(|slot| slot.is_none())
                .ok_or(FailureCode::Capacity)?;
            *slot = Some(SandboxRevision { object, revision });
            Ok(())
        }

        pub fn fail_next(&mut self, failure: FailureCode) {
            self.fail_next = Some(failure);
        }
    }

    impl Default for InMemoryUndoSandbox {
        fn default() -> Self {
            Self::new()
        }
    }

    impl UndoBackend for InMemoryUndoSandbox {
        fn current_revision(&self, object: ObjectId) -> Option<RevisionId> {
            self.revisions
                .iter()
                .filter_map(|entry| *entry)
                .find(|entry| entry.object == object)
                .map(|entry| entry.revision)
        }

        fn apply_inverse(
            &mut self,
            object: ObjectId,
            descriptor: UndoDescriptor,
        ) -> Result<(), FailureCode> {
            if let Some(failure) = self.fail_next.take() {
                return Err(failure);
            }
            let entry = self
                .revisions
                .iter_mut()
                .filter_map(|entry| entry.as_mut())
                .find(|entry| entry.object == object)
                .ok_or(FailureCode::MissingObject)?;
            if entry.revision != descriptor.expected_current() {
                return Err(FailureCode::StaleState);
            }
            entry.revision = descriptor.target_revision();
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::activity::{
            ActionKind, ActivityLedger, ActivityQuery, ActorId, ActorKind, CorrelationId,
            EventResult, Reversibility, Timestamp,
        };
        use crate::{ActivityContext, AppId, AppSessionId, NodeId, WorkspaceId};

        const CONTEXT: ActivityContext = ActivityContext {
            app_id: AppId(1),
            app_session_id: AppSessionId(2),
            node_id: NodeId(3),
            surface_id: None,
            workspace_id: Some(WorkspaceId(4)),
        };
        const USER: Actor = Actor::new(ActorId(1), ActorKind::User);
        const DIRECT: Provenance = Provenance::Direct {
            originating_intent: None,
        };

        struct Allow;
        impl UndoPolicy for Allow {
            fn authorize(&self, _actor: Actor, _plan: &UndoPlan) -> Result<(), FailureCode> {
                Ok(())
            }
        }

        fn time(seconds: i64) -> Timestamp {
            Timestamp::new(seconds, 0).unwrap()
        }

        #[test]
        fn confirmed_conditional_undo_forwards_each_declared_inverse_exactly_once() {
            use crate::activity::InverseKind;

            // A revision-only sandbox cannot distinguish a move from a deletion.
            struct Recorder(Option<(ObjectId, UndoDescriptor)>);
            impl UndoBackend for Recorder {
                fn current_revision(&self, object: ObjectId) -> Option<RevisionId> {
                    assert_eq!(object, ObjectId(7));
                    Some(RevisionId(17))
                }

                fn apply_inverse(
                    &mut self,
                    object: ObjectId,
                    descriptor: UndoDescriptor,
                ) -> Result<(), FailureCode> {
                    assert!(self.0.is_none());
                    assert_eq!(
                        self.current_revision(object),
                        Some(descriptor.expected_current())
                    );
                    self.0 = Some((object, descriptor));
                    Ok(())
                }
            }

            let mut activity = ActivityLedger::new();
            for (action, inverse) in [
                (ActionKind::ObjectCreated, InverseKind::RemoveCreatedObject),
                (
                    ActionKind::ObjectChanged,
                    InverseKind::RestoreObjectRevision,
                ),
                (ActionKind::ObjectMoved, InverseKind::MoveToPreviousLocation),
                (ActionKind::ObjectDeleted, InverseKind::RestoreDeletedObject),
            ] {
                // The target is deliberately not the previous revision number.
                let descriptor = UndoDescriptor::new(inverse, RevisionId(17), RevisionId(4));
                let source = activity
                    .append(
                        ActivityDraft::new(time(1), USER, CONTEXT, action)
                            .with_target(ObjectId(7))
                            .unwrap()
                            .with_result(EventResult::Succeeded)
                            .with_reversibility(Reversibility::ConditionallyReversible(descriptor)),
                    )
                    .unwrap();
                let plan = plan_undo(activity.get(source).unwrap(), UndoPlanId(1)).unwrap();
                assert!(plan.is_conditional());
                let mut backend = Recorder(None);
                let outcome = execute_undo(
                    plan.confirm(true).unwrap(),
                    USER,
                    DIRECT,
                    time(2),
                    &Allow,
                    &mut backend,
                    &mut activity,
                )
                .unwrap();
                assert_eq!(outcome.result(), EventResult::Succeeded);
                assert_eq!(backend.0, Some((ObjectId(7), descriptor)), "{action:?}");
                let event = activity.get(outcome.event_id()).unwrap();
                assert_eq!(event.causal_parent(), Some(CausalParent(source)));
                assert_eq!(event.transaction_id(), None);
                assert_eq!(event.correlation_id(), None);
            }
        }

        fn reversible_event(activity: &mut ActivityLedger, current: u64) -> EventId {
            activity
                .append(
                    ActivityDraft::new(time(1), USER, CONTEXT, ActionKind::ObjectChanged)
                        .with_result(EventResult::Succeeded)
                        .with_target(ObjectId(7))
                        .unwrap()
                        .with_transaction(TransactionId(9))
                        .with_correlation(CorrelationId(10))
                        .with_reversibility(Reversibility::Reversible(UndoDescriptor::new(
                            crate::activity::InverseKind::RestoreObjectRevision,
                            RevisionId(current),
                            RevisionId(current - 1),
                        ))),
                )
                .unwrap()
        }

        #[test]
        fn undo_requires_a_recordable_attempt_before_changing_any_revision() {
            use crate::activity::{AuthorityRef, IntentId};

            struct UnexpectedPolicy;
            impl UndoPolicy for UnexpectedPolicy {
                fn authorize(&self, _: Actor, _: &UndoPlan) -> Result<(), FailureCode> {
                    panic!("an unrecordable attempt reached authorization")
                }
            }

            let mut activity = ActivityLedger::new();
            let earlier = reversible_event(&mut activity, 2);
            let latest = reversible_event(&mut activity, 3);
            while activity.remaining_capacity() > 1 {
                activity
                    .append(
                        ActivityDraft::new(time(1), USER, CONTEXT, ActionKind::ObjectAccessed)
                            .with_result(EventResult::Succeeded),
                    )
                    .unwrap();
            }
            let mut sandbox = InMemoryUndoSandbox::new();
            let object = ObjectId(7);
            sandbox.insert(object, RevisionId(3)).unwrap();
            let agent = Actor::new(ActorId(2), ActorKind::Agent);
            let delegated = Provenance::Delegated {
                requested_by: USER,
                originating_intent: IntentId(1),
                delegated_authority: AuthorityRef(1),
            };
            let mut attempt = |source, id, provenance, policy: &dyn UndoPolicy| {
                let plan = plan_undo(activity.get(source).unwrap(), UndoPlanId(id)).unwrap();
                let result = execute_undo(
                    plan.confirm(true).unwrap(),
                    agent,
                    provenance,
                    time(id as i64 + 1),
                    policy,
                    &mut sandbox,
                    &mut activity,
                );
                (
                    result,
                    activity.remaining_capacity(),
                    sandbox.current_revision(object),
                )
            };

            // A missing delegation must not consume the only free entry.
            let (result, free, revision) = attempt(latest, 1, DIRECT, &UnexpectedPolicy);
            assert_eq!(
                result,
                Err(UndoError::Activity(
                    ActivityError::MissingDelegationProvenance
                ))
            );
            assert_eq!((free, revision), (1, Some(RevisionId(3))));

            let (result, free, revision) = attempt(latest, 2, delegated, &Allow);
            let outcome = result.unwrap();
            assert_eq!(outcome.result(), EventResult::Succeeded);
            assert_eq!((free, revision), (0, Some(RevisionId(2))));

            // Revision 2 now matches the earlier plan, but there is no audit slot.
            let (result, free, revision) = attempt(earlier, 3, delegated, &UnexpectedPolicy);
            assert_eq!(result, Err(UndoError::Capacity));
            assert_eq!((free, revision), (0, Some(RevisionId(2))));

            let last = activity.get(outcome.event_id()).unwrap();
            assert_eq!(last.actor(), agent);
            assert_eq!(last.provenance(), delegated);
            assert_eq!(last.causal_parent(), Some(CausalParent(latest)));
        }

        #[test]
        fn undo_success_applies_inverse_and_records_causal_transaction_activity() {
            let mut activity = ActivityLedger::new();
            let mut sandbox = InMemoryUndoSandbox::new();
            let (source, result) = apply_undo(&mut activity, &mut sandbox, UndoPlanId(1));
            assert_eq!(sandbox.current_revision(ObjectId(7)), Some(RevisionId(1)));
            let event = activity.get(result.event_id()).unwrap();
            assert_eq!(event.action(), ActionKind::UndoApplied);
            assert_eq!(event.causal_parent(), Some(CausalParent(source)));
            assert_eq!(event.transaction_id(), Some(TransactionId(9)));
            assert_eq!(event.correlation_id(), Some(CorrelationId(10)));
        }

        fn apply_undo(
            activity: &mut ActivityLedger,
            sandbox: &mut InMemoryUndoSandbox,
            id: UndoPlanId,
        ) -> (EventId, UndoOutcome) {
            let source = reversible_event(activity, 2);
            let plan = plan_undo(activity.get(source).unwrap(), id).unwrap();
            sandbox.insert(ObjectId(7), RevisionId(2)).unwrap();
            let result = execute_undo(
                plan.confirm(true).unwrap(),
                USER,
                DIRECT,
                time(2),
                &Allow,
                sandbox,
                activity,
            )
            .unwrap();
            assert_eq!(result.result(), EventResult::Succeeded);
            (source, result)
        }

        #[test]
        fn automation_mid_run_failure_limits_undo_to_reversible_successes_in_this_transaction() {
            let mut activity = ActivityLedger::new();
            let mut sandbox = InMemoryUndoSandbox::new();
            let automation = Actor::new(ActorId(8), ActorKind::Automation);
            let run = TransactionId(21);
            let reversible = Reversibility::Reversible(UndoDescriptor::new(
                crate::activity::InverseKind::RestoreObjectRevision,
                RevisionId(2),
                RevisionId(1),
            ));
            // The same automation also completed an unrelated transaction.
            // No Activity was emitted for the skipped tail.
            let edit = ObjectId(1);
            let published = ObjectId(2);
            let failed = ObjectId(3);
            let skipped = ObjectId(4);
            let unrelated = ObjectId(5);
            for object in [edit, published, failed, skipped, unrelated] {
                sandbox.insert(object, RevisionId(2)).unwrap();
            }
            let mut record = |seconds, transaction, object, result, reversibility| {
                activity
                    .append(
                        ActivityDraft::new(
                            time(seconds),
                            automation,
                            CONTEXT,
                            ActionKind::ObjectChanged,
                        )
                        .with_transaction(transaction)
                        .with_target(object)
                        .unwrap()
                        .with_result(result)
                        .with_reversibility(reversibility),
                    )
                    .unwrap()
            };
            let source = record(1, run, edit, EventResult::Succeeded, reversible);
            record(
                2,
                TransactionId(22),
                unrelated,
                EventResult::Succeeded,
                reversible,
            );
            record(
                3,
                run,
                published,
                EventResult::Succeeded,
                Reversibility::Irreversible,
            );
            record(
                4,
                run,
                failed,
                EventResult::Failed(FailureCode::BackendFailure),
                reversible,
            );

            // A run failure grants no blanket undo. Plan from the recorded
            // actions and explicitly confirm the eligible inverse.
            let mut plans = activity
                .query(ActivityQuery::default().transaction(run))
                .map(|event| plan_undo(event, UndoPlanId(event.id().get())));
            let plan = plans.next().unwrap().unwrap();
            assert_eq!(plan.source_event(), source);
            assert_eq!(plan.object(), edit);
            assert_eq!(plans.next(), Some(Err(UndoError::NotReversible)));
            assert_eq!(
                plans.next(),
                Some(Err(UndoError::SourceActionDidNotSucceed))
            );
            assert_eq!(plans.next(), None);
            let outcome = execute_undo(
                plan.confirm(true).unwrap(),
                USER,
                DIRECT,
                time(5),
                &Allow,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(outcome.result(), EventResult::Succeeded);
            assert_eq!(sandbox.current_revision(edit), Some(RevisionId(1)));
            for untouched in [published, failed, skipped, unrelated] {
                assert_eq!(sandbox.current_revision(untouched), Some(RevisionId(2)));
            }
            let inverse = activity.get(outcome.event_id()).unwrap();
            assert_eq!(inverse.transaction_id(), Some(run));
            assert_eq!(inverse.causal_parent(), Some(CausalParent(source)));
        }

        #[test]
        fn undo_stale_state_fails_without_mutation_and_is_recorded_as_failure() {
            let mut activity = ActivityLedger::new();
            let source = reversible_event(&mut activity, 2);
            let plan = plan_undo(activity.get(source).unwrap(), UndoPlanId(2)).unwrap();
            let mut sandbox = InMemoryUndoSandbox::new();
            sandbox.insert(ObjectId(7), RevisionId(3)).unwrap();
            let result = execute_undo(
                plan.confirm(true).unwrap(),
                USER,
                DIRECT,
                time(3),
                &Allow,
                &mut sandbox,
                &mut activity,
            )
            .unwrap();
            assert_eq!(
                result.result(),
                EventResult::Failed(FailureCode::StaleState)
            );
            assert_eq!(sandbox.current_revision(ObjectId(7)), Some(RevisionId(3)));
            assert_eq!(
                activity.get(result.event_id()).unwrap().action(),
                ActionKind::OperationFailed
            );
        }

        #[test]
        fn undo_rechecks_the_revision_if_an_edit_lands_after_preflight() {
            struct ConcurrentEdit {
                sandbox: InMemoryUndoSandbox,
                preflight: core::cell::Cell<Option<ObjectId>>,
            }

            impl UndoBackend for ConcurrentEdit {
                fn current_revision(&self, object: ObjectId) -> Option<RevisionId> {
                    self.preflight.set(Some(object));
                    self.sandbox.current_revision(object)
                }

                fn apply_inverse(
                    &mut self,
                    object: ObjectId,
                    descriptor: UndoDescriptor,
                ) -> Result<(), FailureCode> {
                    // Preflight saw revision 2. Interleave the other edit here
                    // and let the sandbox perform the actual mutation check.
                    assert_eq!(self.preflight.get(), Some(object));
                    assert_eq!(self.sandbox.current_revision(object), Some(RevisionId(2)));
                    self.sandbox.insert(object, RevisionId(3))?;
                    self.sandbox.apply_inverse(object, descriptor)
                }
            }

            let mut activity = ActivityLedger::new();
            let source = reversible_event(&mut activity, 2);
            let plan = plan_undo(activity.get(source).unwrap(), UndoPlanId(7)).unwrap();
            let object = plan.object();
            let mut backend = ConcurrentEdit {
                sandbox: InMemoryUndoSandbox::new(),
                preflight: core::cell::Cell::new(None),
            };
            backend.sandbox.insert(object, RevisionId(2)).unwrap();
            let result = execute_undo(
                plan.confirm(true).unwrap(),
                USER,
                DIRECT,
                time(2),
                &Allow,
                &mut backend,
                &mut activity,
            )
            .unwrap();

            assert_eq!(
                result.result(),
                EventResult::Failed(FailureCode::StaleState)
            );
            assert_eq!(
                backend.sandbox.current_revision(object),
                Some(RevisionId(3))
            );
            assert_eq!(activity.len(), 2);
            let failure = activity.get(result.event_id()).unwrap();
            assert_eq!(failure.action(), ActionKind::OperationFailed);
            assert_eq!(failure.result(), result.result());
            assert_eq!(failure.causal_parent(), Some(CausalParent(source)));
            assert_eq!(failure.transaction_id(), Some(TransactionId(9)));
            assert_eq!(failure.correlation_id(), Some(CorrelationId(10)));
            assert!(failure.targets().eq([object]));
        }

        #[test]
        fn irreversible_unknown_failed_and_conditional_actions_do_not_offer_unsafe_undo() {
            let mut activity = ActivityLedger::new();
            let irreversible = activity
                .append(
                    ActivityDraft::new(time(1), USER, CONTEXT, ActionKind::ObjectDeleted)
                        .with_reversibility(Reversibility::Irreversible),
                )
                .unwrap();
            assert_eq!(
                plan_undo(activity.get(irreversible).unwrap(), UndoPlanId(3)),
                Err(UndoError::NotReversible)
            );
            let descriptor = UndoDescriptor::new(
                crate::activity::InverseKind::RestoreObjectRevision,
                RevisionId(2),
                RevisionId(1),
            );
            let failed = activity
                .append(
                    ActivityDraft::new(time(2), USER, CONTEXT, ActionKind::OperationFailed)
                        .with_result(EventResult::Failed(FailureCode::BackendFailure))
                        .with_reversibility(Reversibility::Reversible(descriptor)),
                )
                .unwrap();
            assert_eq!(
                plan_undo(activity.get(failed).unwrap(), UndoPlanId(4)),
                Err(UndoError::SourceActionDidNotSucceed)
            );
            // Keep a valid single target so only the source result and reversibility vary.
            let change = |result, reversibility| {
                ActivityDraft::new(time(3), USER, CONTEXT, ActionKind::ObjectChanged)
                    .with_result(result)
                    .with_target(ObjectId(7))
                    .unwrap()
                    .with_reversibility(reversibility)
            };
            for kind in [Reversibility::Unknown, Reversibility::Irreversible] {
                let source = activity
                    .append(change(EventResult::Succeeded, kind))
                    .unwrap();
                assert_eq!(
                    plan_undo(activity.get(source).unwrap(), UndoPlanId(5)),
                    Err(UndoError::NotReversible),
                    "{kind:?}"
                );
            }
            let conditional_kind = Reversibility::ConditionallyReversible(descriptor);
            for kind in [Reversibility::Reversible(descriptor), conditional_kind] {
                for result in [
                    EventResult::Pending,
                    EventResult::Partial {
                        succeeded: 1,
                        failed: 1,
                    },
                    EventResult::Failed(FailureCode::BackendFailure),
                ] {
                    let source = activity.append(change(result, kind)).unwrap();
                    assert_eq!(
                        plan_undo(activity.get(source).unwrap(), UndoPlanId(5)),
                        Err(UndoError::SourceActionDidNotSucceed),
                        "{kind:?} / {result:?}"
                    );
                }
            }
            let conditional = activity
                .append(change(EventResult::Succeeded, conditional_kind))
                .unwrap();
            let plan = plan_undo(activity.get(conditional).unwrap(), UndoPlanId(5)).unwrap();
            assert!(plan.is_conditional());
            assert_eq!(plan.confirm(false), Err(UndoError::PreconditionsNotChecked));
            let plan = plan_undo(activity.get(conditional).unwrap(), UndoPlanId(6)).unwrap();
            assert!(plan.confirm(true).is_ok());
        }

        #[test]
        fn undo_retries_record_each_attempt_and_apply_the_inverse_only_once() {
            use ActionKind::{OperationFailed, UndoApplied};
            use EventResult::{Failed, Succeeded};
            use FailureCode::{BackendFailure, MissingObject, PermissionDenied, StaleState};

            struct Deny;
            impl UndoPolicy for Deny {
                fn authorize(&self, _: Actor, _: &UndoPlan) -> Result<(), FailureCode> {
                    Err(PermissionDenied)
                }
            }

            let mut activity = ActivityLedger::new();
            let source = reversible_event(&mut activity, 2);
            let mut sandbox = InMemoryUndoSandbox::new();
            // Preflight failures must leave this fault for the first actual write.
            sandbox.fail_next(BackendFailure);
            let object = ObjectId(7);
            let mut attempt =
                |sandbox: &mut InMemoryUndoSandbox, policy: &dyn UndoPolicy, expected, action| {
                    let before = activity.len();
                    let plan = plan_undo(activity.get(source).unwrap(), UndoPlanId(before as u64))
                        .unwrap();
                    let at = time(before as i64 + 1);
                    let outcome = execute_undo(
                        plan.confirm(true).unwrap(),
                        USER,
                        DIRECT,
                        at,
                        policy,
                        sandbox,
                        &mut activity,
                    )
                    .unwrap();
                    assert_eq!(outcome.result(), expected);
                    assert_eq!(activity.len(), before + 1);
                    let event = activity.get(outcome.event_id()).unwrap();
                    assert_eq!(event.occurred_at(), at);
                    assert_eq!(event.action(), action);
                    assert_eq!(event.result(), expected);
                    assert_eq!(event.causal_parent(), Some(CausalParent(source)));
                    assert_eq!(event.transaction_id(), Some(TransactionId(9)));
                    assert_eq!(event.correlation_id(), Some(CorrelationId(10)));
                    assert!(event.targets().eq([object]));
                };

            attempt(
                &mut sandbox,
                &Deny,
                Failed(PermissionDenied),
                OperationFailed,
            );
            attempt(&mut sandbox, &Allow, Failed(MissingObject), OperationFailed);
            assert_eq!(sandbox.current_revision(object), None);
            sandbox.insert(object, RevisionId(2)).unwrap();
            attempt(
                &mut sandbox,
                &Allow,
                Failed(BackendFailure),
                OperationFailed,
            );
            assert_eq!(sandbox.current_revision(object), Some(RevisionId(2)));
            attempt(&mut sandbox, &Allow, Succeeded, UndoApplied);
            assert_eq!(sandbox.current_revision(object), Some(RevisionId(1)));
            attempt(&mut sandbox, &Allow, Failed(StaleState), OperationFailed);
            assert_eq!(sandbox.current_revision(object), Some(RevisionId(1)));
        }

        #[test]
        fn undo_query_can_find_original_and_inverse_in_one_transaction() {
            let mut activity = ActivityLedger::new();
            // A different transaction shares the same correlation ID and timestamp.
            activity
                .append(
                    ActivityDraft::new(time(1), USER, CONTEXT, ActionKind::ObjectChanged)
                        .with_transaction(TransactionId(8))
                        .with_correlation(CorrelationId(10)),
                )
                .unwrap();
            let mut sandbox = InMemoryUndoSandbox::new();
            let (source, result) = apply_undo(&mut activity, &mut sandbox, UndoPlanId(6));
            assert!(activity
                .query(ActivityQuery::default().transaction(TransactionId(9)))
                .map(ActivityEvent::id)
                .eq([source, result.event_id()]));
        }

        #[test]
        fn undo_requires_one_distinct_target_and_never_uses_a_source_as_the_target() {
            let descriptor = UndoDescriptor::new(
                crate::activity::InverseKind::RestoreObjectRevision,
                RevisionId(2),
                RevisionId(1),
            );
            let source = ObjectId(3);
            let target = ObjectId(7);
            for reversibility in [
                Reversibility::Reversible(descriptor),
                Reversibility::ConditionallyReversible(descriptor),
            ] {
                let mut activity = ActivityLedger::new();
                let draft = ActivityDraft::new(time(1), USER, CONTEXT, ActionKind::ObjectChanged)
                    .with_result(EventResult::Succeeded)
                    .with_reversibility(reversibility)
                    .with_source(source)
                    .unwrap();
                let single = draft.with_target(target).unwrap();
                let multiple = single.with_target(ObjectId(8)).unwrap();
                for invalid in [draft, multiple] {
                    let event = activity.append(invalid).unwrap();
                    assert_eq!(
                        plan_undo(activity.get(event).unwrap(), UndoPlanId(event.get())),
                        Err(UndoError::RequiresSingleObject)
                    );
                }

                // Repeating the same target still describes one object. Give the
                // source the same revision so a wrong target would also pass preflight.
                let event = activity
                    .append(single.with_target(target).unwrap())
                    .unwrap();
                let plan =
                    plan_undo(activity.get(event).unwrap(), UndoPlanId(event.get())).unwrap();
                assert_eq!(plan.object(), target);
                let mut sandbox = InMemoryUndoSandbox::new();
                for object in [source, target] {
                    sandbox.insert(object, RevisionId(2)).unwrap();
                }
                let outcome = execute_undo(
                    plan.confirm(true).unwrap(),
                    USER,
                    DIRECT,
                    time(2),
                    &Allow,
                    &mut sandbox,
                    &mut activity,
                )
                .unwrap();
                assert_eq!(outcome.result(), EventResult::Succeeded);
                assert_eq!(sandbox.current_revision(source), Some(RevisionId(2)));
                assert_eq!(sandbox.current_revision(target), Some(RevisionId(1)));
                assert!(activity
                    .get(outcome.event_id())
                    .unwrap()
                    .targets()
                    .eq([target]));
            }
        }
    }
}
