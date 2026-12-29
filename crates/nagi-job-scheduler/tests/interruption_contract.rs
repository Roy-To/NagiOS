//! Independent public-API orchestration tests. Every provider and authority is fake.
use nagi_job_scheduler::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

struct FakeAuthority;
impl JobAuthorization for FakeAuthority {
    fn owner_for(&self, caller: &CallerRef) -> Result<JobOwner, AuthorizationError> {
        Ok(JobOwner::from_authenticated_adapter(
            caller.principal().clone(),
            None,
        ))
    }
    fn authorize_user(
        &self,
        caller: &CallerRef,
        owner: &JobOwner,
        _: JobAction,
        _: Option<&JobId>,
    ) -> Result<(), AuthorizationError> {
        if caller.principal() == owner.principal() {
            Ok(())
        } else {
            Err(AuthorizationError::denied())
        }
    }
    fn authorize_priority(
        &self,
        _: &CallerRef,
        _: &JobOwner,
        _: &HandlerRef,
        priority: JobPriority,
    ) -> Result<(), AuthorizationError> {
        if priority == JobPriority::Normal {
            Ok(())
        } else {
            Err(AuthorizationError::denied())
        }
    }
    fn authorize_handler(
        &self,
        _: &JobOwner,
        handler: &HandlerRef,
    ) -> Result<(), AuthorizationError> {
        if handler == &reference() {
            Ok(())
        } else {
            Err(AuthorizationError::denied())
        }
    }
}
fn reference() -> HandlerRef {
    HandlerRef::new(
        OpaqueRef::new("fake").unwrap(),
        OpaqueRef::new("gated").unwrap(),
        1,
    )
    .unwrap()
}
struct FakeProvider {
    started: mpsc::Sender<CancellationToken>,
    outcomes: Mutex<VecDeque<mpsc::Receiver<HandlerOutcome>>>,
}
impl JobHandler for FakeProvider {
    fn handler_ref(&self) -> HandlerRef {
        reference()
    }
    fn recovery_policy(&self, _: &JobRecord) -> RecoveryPolicy {
        RecoveryPolicy::Idempotent
    }
    fn execute(&self, context: &mut HandlerContext) -> HandlerOutcome {
        let outcome = self
            .outcomes
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected execution");
        self.started
            .send(context.cancellation_token().child_token())
            .unwrap();
        outcome.recv().unwrap()
    }
}
struct Harness {
    scheduler: Arc<Scheduler>,
    clock: Arc<ManualClock>,
    events: Arc<BoundedJobEventRecorder>,
    caller: CallerRef,
    id: JobId,
    started: mpsc::Receiver<CancellationToken>,
    releases: Vec<mpsc::Sender<HandlerOutcome>>,
}
impl Harness {
    fn new() -> Self {
        Self::with_authority(Arc::new(FakeAuthority))
    }
    fn with_authority(authority: Arc<dyn JobAuthorization>) -> Self {
        Self::with_authority_and_constraints(authority, JobConstraints::default())
    }
    fn with_constraints(constraints: JobConstraints) -> Self {
        Self::with_authority_and_constraints(Arc::new(FakeAuthority), constraints)
    }
    fn with_authority_and_constraints(
        authority: Arc<dyn JobAuthorization>,
        constraints: JobConstraints,
    ) -> Self {
        let clock = Arc::new(ManualClock::default());
        let events = Arc::new(BoundedJobEventRecorder::new(64));
        let providers = Arc::new(JobProviderRegistry::new());
        let (started_tx, started) = mpsc::channel();
        let (first_tx, first) = mpsc::channel();
        let (second_tx, second) = mpsc::channel();
        providers
            .register(Arc::new(FakeProvider {
                started: started_tx,
                outcomes: Mutex::new(VecDeque::from([first, second])),
            }))
            .unwrap();
        let scheduler = Arc::new(
            Scheduler::new(
                Arc::new(InMemoryJobStore::new()),
                clock.clone(),
                authority,
                events.clone(),
                providers,
                SchedulerConfig::default(),
            )
            .unwrap(),
        );
        let caller =
            CallerRef::from_authenticated_adapter(PrincipalRef::new("fake.owner").unwrap(), None);
        let retry = RetryPolicy::new(
            3,
            DurationMillis(10),
            DurationMillis(20),
            2000,
            [JobFailureCode::Transient],
            RetryTerminalAction::Failed,
        )
        .unwrap();
        let id = scheduler
            .enqueue(
                &caller,
                JobRequest::new(reference())
                    .with_retry_policy(retry)
                    .with_constraints(constraints),
            )
            .unwrap()
            .record
            .id()
            .clone();
        Self {
            scheduler,
            clock,
            events,
            caller,
            id,
            started,
            releases: vec![first_tx, second_tx],
        }
    }
    fn spawn(&self) -> thread::JoinHandle<Result<DispatchResult, SchedulerError>> {
        let scheduler = self.scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    }
    fn record(&self) -> JobRecord {
        self.scheduler.inspect(&self.caller, &self.id).unwrap()
    }
    fn cancel(&self) -> JobRecord {
        self.scheduler.cancel(&self.caller, &self.id).unwrap()
    }
}

#[test]
fn stale_results_cannot_complete_a_recovered_queued_record() {
    for outcome in [
        HandlerOutcome::Succeeded,
        HandlerOutcome::Failed(JobFailureCode::Transient),
    ] {
        let h = Harness::new();
        let old = h.spawn();
        h.started.recv().unwrap();
        h.scheduler.recover_startup().unwrap();
        let before = h.record();
        let events = h.events.snapshot();
        assert_eq!(before.state(), &JobState::Queued);
        h.releases[0].send(outcome).unwrap();
        let result = old.join().unwrap();
        assert_eq!(h.record(), before);
        assert_eq!(h.events.snapshot(), events);
        assert!(
            matches!(result, Ok(DispatchResult::Superseded { attempt: 1, .. })),
            "an obsolete attempt must be reported as superseded"
        );
    }
}

#[test]
fn cancellation_recovery_supersedes_late_unknown_without_reexecution() {
    let h = Harness::new();
    let old = h.spawn();
    h.started.recv().unwrap();
    h.cancel();

    let recovered = h.scheduler.recover_startup().unwrap();
    assert_eq!(h.record().state(), &JobState::Cancelled);
    assert_eq!(recovered.len(), 1);
    h.releases[0]
        .send(HandlerOutcome::OutcomeUnknown(JobFailureCode::Transient))
        .unwrap();

    assert!(matches!(
        old.join().unwrap().unwrap(),
        DispatchResult::Superseded { attempt: 1, .. }
    ));
    assert_eq!(h.record().state(), &JobState::Cancelled);
    assert!(matches!(
        h.started.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    assert!(!h
        .events
        .snapshot()
        .iter()
        .any(|event| event.code() == JobEventCode::RecoveryRequired));
    assert_eq!(h.scheduler.dispatch_one().unwrap(), DispatchResult::Idle);
    assert!(matches!(
        h.started.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
}

#[test]
fn deadline_recovery_supersedes_late_unknown_without_reexecution() {
    let h = Harness::with_constraints(JobConstraints::default().with_deadline(TimestampMillis(1)));
    let old = h.spawn();
    h.started.recv().unwrap();
    h.clock.set(TimestampMillis(1)).unwrap();

    let recovered = h.scheduler.recover_startup().unwrap();
    assert_eq!(h.record().state(), &JobState::TimedOut);
    assert_eq!(recovered.len(), 1);
    h.releases[0]
        .send(HandlerOutcome::OutcomeUnknown(JobFailureCode::Transient))
        .unwrap();

    assert!(matches!(
        old.join().unwrap().unwrap(),
        DispatchResult::Superseded { attempt: 1, .. }
    ));
    assert_eq!(h.record().state(), &JobState::TimedOut);
    assert!(matches!(
        h.started.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    assert!(!h
        .events
        .snapshot()
        .iter()
        .any(|event| event.code() == JobEventCode::RecoveryRequired));
    assert_eq!(h.scheduler.dispatch_one().unwrap(), DispatchResult::Idle);
    assert!(matches!(
        h.started.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
}

#[test]
fn stale_results_preserve_new_attempt_and_its_cancellation_control() {
    for outcome in [
        HandlerOutcome::Succeeded,
        HandlerOutcome::Failed(JobFailureCode::Transient),
    ] {
        let h = Harness::new();
        let old = h.spawn();
        h.started.recv().unwrap();
        h.scheduler.recover_startup().unwrap();
        let current = h.spawn();
        let token = h.started.recv().unwrap();
        let before = h.record();
        let events = h.events.snapshot();
        assert_eq!(before.attempt_count(), 2);
        h.releases[0].send(outcome).unwrap();
        let old_result = old.join().unwrap();
        let after = h.record();
        let after_events = h.events.snapshot();
        let cancelled = h.cancel();
        let reason = token.reason();
        // Release and join before assertions so a regression cannot strand a worker.
        h.releases[1].send(HandlerOutcome::Cancelled).unwrap();
        let result = current.join().unwrap();
        assert_eq!(after, before);
        assert_eq!(after_events, events);
        assert_eq!(
            old_result,
            Ok(DispatchResult::Superseded {
                record: Box::new(before.clone()),
                attempt: 1
            })
        );
        assert_eq!(cancelled.state(), &JobState::CancelRequested);
        assert_eq!(reason, Some(CancellationReason::Requested));
        assert!(result.is_ok());
        assert_eq!(h.record().state(), &JobState::Cancelled);
    }
}

#[test]
fn late_duplicate_result_cannot_rewrite_new_attempt_terminal_record() {
    for outcome in [
        HandlerOutcome::Succeeded,
        HandlerOutcome::Failed(JobFailureCode::Transient),
    ] {
        let h = Harness::new();
        let old = h.spawn();
        h.started.recv().unwrap();
        h.scheduler.recover_startup().unwrap();
        let current = h.spawn();
        h.started.recv().unwrap();
        h.releases[1].send(HandlerOutcome::Succeeded).unwrap();
        current.join().unwrap().unwrap();
        let before = h.record();
        let events = h.events.snapshot();
        h.releases[0].send(outcome).unwrap();
        let result = old.join().unwrap();
        assert_eq!(h.record(), before);
        assert_eq!(h.events.snapshot(), events);
        assert!(
            matches!(result, Ok(DispatchResult::Superseded { attempt: 1, .. })),
            "a stale attempt must be distinguishable after a newer attempt succeeds"
        );
        assert_eq!(h.cancel(), h.record());
    }
}

#[test]
fn repeated_cancel_during_backoff_prevents_retry_even_at_due_time() {
    let h = Harness::new();
    let worker = h.spawn();
    h.started.recv().unwrap();
    h.releases[0]
        .send(HandlerOutcome::Failed(JobFailureCode::Transient))
        .unwrap();
    worker.join().unwrap().unwrap();
    assert_eq!(h.record().state(), &JobState::RetryWait);
    let cancelled = h.cancel();
    let events = h.events.snapshot();
    assert_eq!(h.cancel(), cancelled);
    h.clock.advance(DurationMillis(10));
    assert_eq!(h.scheduler.dispatch_one().unwrap(), DispatchResult::Idle);
    h.clock.advance(DurationMillis(100));
    assert_eq!(h.scheduler.dispatch_one().unwrap(), DispatchResult::Idle);
    assert_eq!(h.record(), cancelled);
    assert_eq!(h.record().attempt_count(), 1);
    assert_eq!(h.events.snapshot(), events);
    assert!(h.started.try_recv().is_err());
}

#[test]
fn cooperative_cancel_preserves_success_without_claiming_rollback() {
    let h = Harness::new();
    let worker = h.spawn();
    let token = h.started.recv().unwrap();
    let requested = h.cancel();
    assert_eq!(h.cancel(), requested);
    assert_eq!(token.reason(), Some(CancellationReason::Requested));
    h.releases[0].send(HandlerOutcome::Succeeded).unwrap();
    worker.join().unwrap().unwrap();
    let completed = h.record();
    assert_eq!(completed.state(), &JobState::Succeeded);
    assert_eq!(h.cancel(), completed);
    assert_eq!(h.scheduler.dispatch_one().unwrap(), DispatchResult::Idle);
}

// Only the first handler authorization is suspended; recovery and replacement
// authorization remain independent, explicit fake decisions.
struct DeferredDenialAuthority {
    calls: AtomicUsize,
    waiting: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}
impl JobAuthorization for DeferredDenialAuthority {
    fn owner_for(&self, caller: &CallerRef) -> Result<JobOwner, AuthorizationError> {
        FakeAuthority.owner_for(caller)
    }
    fn authorize_user(
        &self,
        caller: &CallerRef,
        owner: &JobOwner,
        action: JobAction,
        id: Option<&JobId>,
    ) -> Result<(), AuthorizationError> {
        FakeAuthority.authorize_user(caller, owner, action, id)
    }
    fn authorize_priority(
        &self,
        caller: &CallerRef,
        owner: &JobOwner,
        handler: &HandlerRef,
        priority: JobPriority,
    ) -> Result<(), AuthorizationError> {
        FakeAuthority.authorize_priority(caller, owner, handler, priority)
    }
    fn authorize_handler(
        &self,
        owner: &JobOwner,
        handler: &HandlerRef,
    ) -> Result<(), AuthorizationError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            self.waiting.send(()).unwrap();
            self.release.lock().unwrap().recv().unwrap();
            Err(AuthorizationError::denied())
        } else {
            FakeAuthority.authorize_handler(owner, handler)
        }
    }
}

#[test]
fn stale_authorization_denial_preserves_record_events_and_new_cancel_control() {
    let (waiting_tx, waiting) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let h = Harness::with_authority(Arc::new(DeferredDenialAuthority {
        calls: AtomicUsize::new(0),
        waiting: waiting_tx,
        release: Mutex::new(release_rx),
    }));
    let old = h.spawn();
    waiting.recv().unwrap();
    h.scheduler.recover_startup().unwrap();
    let current = h.spawn();
    let token = h.started.recv().unwrap();
    let before = h.record();
    let events = h.events.snapshot();
    assert_eq!(before.attempt_count(), 2);
    assert_eq!(before.state(), &JobState::Running);
    release.send(()).unwrap();
    let old_result = old.join().unwrap();
    let after = h.record();
    let after_events = h.events.snapshot();
    let cancelled = h.cancel();
    let reason = token.reason();
    // First authorization never called the provider, so replacement uses slot 0.
    h.releases[0].send(HandlerOutcome::Cancelled).unwrap();
    let result = current.join().unwrap();
    assert_eq!(after, before);
    assert_eq!(after_events, events);
    assert_eq!(
        old_result,
        Ok(DispatchResult::Superseded {
            record: Box::new(before.clone()),
            attempt: 1
        })
    );
    assert_eq!(cancelled.state(), &JobState::CancelRequested);
    assert_eq!(reason, Some(CancellationReason::Requested));
    assert!(result.is_ok());
    assert_eq!(h.record().state(), &JobState::Cancelled);
    assert!(h.started.try_recv().is_err());
}

#[derive(Clone, Copy)]
enum ContextCommand {
    Publish,
    Finish,
}
struct ContextProbe {
    started: mpsc::Sender<CancellationToken>,
    commands: Mutex<VecDeque<mpsc::Receiver<ContextCommand>>>,
    results: mpsc::Sender<(Result<(), ProgressError>, Result<(), ProgressError>)>,
}
impl JobHandler for ContextProbe {
    fn handler_ref(&self) -> HandlerRef {
        reference()
    }
    fn recovery_policy(&self, _: &JobRecord) -> RecoveryPolicy {
        RecoveryPolicy::Idempotent
    }
    fn execute(&self, context: &mut HandlerContext) -> HandlerOutcome {
        let commands = self.commands.lock().unwrap().pop_front().unwrap();
        self.started
            .send(context.cancellation_token().child_token())
            .unwrap();
        while let ContextCommand::Publish = commands.recv().unwrap() {
            let summary =
                ProgressSummary::new(ProgressCode::new("fake-progress").unwrap(), 1, Some(2))
                    .unwrap();
            let progress = context.report_progress(summary);
            let checkpoint =
                context.publish_checkpoint(CheckpointRef::new("fake-checkpoint").unwrap());
            self.results.send((progress, checkpoint)).unwrap();
        }
        HandlerOutcome::Succeeded
    }
}

// Covers recovery before replacement, during replacement, and after replacement
// completion. All provider calls are in-memory, controlled by channels.
#[test]
fn stale_context_updates_do_not_mutate_records_events_or_replacement_rate_budget() {
    for replacement_phase in 0..3 {
        let clock = Arc::new(ManualClock::default());
        let events = Arc::new(BoundedJobEventRecorder::new(64));
        let registry = Arc::new(JobProviderRegistry::new());
        let (started_tx, started) = mpsc::channel();
        let (old_tx, old_commands) = mpsc::channel();
        let (new_tx, new_commands) = mpsc::channel();
        let (results_tx, results) = mpsc::channel();
        registry
            .register(Arc::new(ContextProbe {
                started: started_tx,
                commands: Mutex::new(VecDeque::from([old_commands, new_commands])),
                results: results_tx,
            }))
            .unwrap();
        let scheduler = Arc::new(
            Scheduler::new(
                Arc::new(InMemoryJobStore::new()),
                clock,
                Arc::new(FakeAuthority),
                events.clone(),
                registry,
                SchedulerConfig::default(),
            )
            .unwrap(),
        );
        let caller =
            CallerRef::from_authenticated_adapter(PrincipalRef::new("fake.owner").unwrap(), None);
        let id = scheduler
            .enqueue(&caller, JobRequest::new(reference()))
            .unwrap()
            .record
            .id()
            .clone();
        let old_scheduler = scheduler.clone();
        let old = thread::spawn(move || old_scheduler.dispatch_one());
        started.recv().unwrap();
        scheduler.recover_startup().unwrap();
        let mut current = None;
        let mut current_token = None;
        if replacement_phase > 0 {
            let new_scheduler = scheduler.clone();
            current = Some(thread::spawn(move || new_scheduler.dispatch_one()));
            current_token = Some(started.recv().unwrap());
        }
        if replacement_phase == 2 {
            new_tx.send(ContextCommand::Finish).unwrap();
            current.take().unwrap().join().unwrap().unwrap();
        }
        let before = scheduler.inspect(&caller, &id).unwrap();
        let before_events = events.snapshot();
        old_tx.send(ContextCommand::Publish).unwrap();
        let stale = results.recv().unwrap();
        let after = scheduler.inspect(&caller, &id).unwrap();
        let after_events = events.snapshot();
        let mut fresh = None;
        let mut cancel_reason = None;
        if replacement_phase == 1 {
            new_tx.send(ContextCommand::Publish).unwrap();
            fresh = Some(results.recv().unwrap());
            scheduler.cancel(&caller, &id).unwrap();
            cancel_reason = current_token.as_ref().unwrap().reason();
            new_tx.send(ContextCommand::Finish).unwrap();
            current.take().unwrap().join().unwrap().unwrap();
        }
        old_tx.send(ContextCommand::Finish).unwrap();
        let old_result = old.join().unwrap();
        // Drain workers before checking negatives, including on unfixed code.
        assert_eq!(
            stale,
            (
                Err(ProgressError::StoreUnavailable),
                Err(ProgressError::StoreUnavailable)
            )
        );
        assert_eq!(after, before);
        assert_eq!(after_events, before_events);
        assert!(old_result.is_ok());
        if replacement_phase == 1 {
            assert_eq!(fresh, Some((Ok(()), Ok(()))));
            assert_eq!(cancel_reason, Some(CancellationReason::Requested));
            let record = scheduler.inspect(&caller, &id).unwrap();
            assert!(record.progress().is_some());
            assert_eq!(
                record.checkpoint_ref(),
                Some(&CheckpointRef::new("fake-checkpoint").unwrap())
            );
        }
    }
}

// Public-API stale callback and recovery interleaving regressions.
enum CallbackCommand {
    Progress,
    Checkpoint,
    Finish,
    FinishCancelled(mpsc::Sender<bool>),
    FinishPaused,
    FinishTransient,
    ObservePause,
}
struct CallbackHandle {
    command: mpsc::Sender<CallbackCommand>,
    result: mpsc::Receiver<Result<(), ProgressError>>,
    pause_state: mpsc::Receiver<bool>,
    token: CancellationToken,
}
struct CallbackProvider {
    started: mpsc::Sender<CallbackHandle>,
    recovery: RecoveryPolicy,
    verified_checkpoint: Option<CheckpointRef>,
}
impl JobHandler for CallbackProvider {
    fn supports_pause(&self) -> bool {
        true
    }
    fn handler_ref(&self) -> HandlerRef {
        reference()
    }
    fn recovery_policy(&self, _: &JobRecord) -> RecoveryPolicy {
        self.recovery
    }
    fn verify_checkpoint(&self, checkpoint: &CheckpointRef) -> bool {
        self.verified_checkpoint.as_ref() == Some(checkpoint)
    }
    fn execute(&self, context: &mut HandlerContext) -> HandlerOutcome {
        let (command, commands) = mpsc::channel();
        let (result, results) = mpsc::channel();
        let (pause_tx, pause_state) = mpsc::channel();
        let token = context.cancellation_token().child_token();
        self.started
            .send(CallbackHandle {
                command,
                result: results,
                pause_state,
                token,
            })
            .unwrap();
        loop {
            match commands.recv().unwrap() {
                CallbackCommand::Progress => result
                    .send(
                        context.report_progress(
                            ProgressSummary::new(
                                ProgressCode::new("old.progress").unwrap(),
                                1,
                                Some(2),
                            )
                            .unwrap(),
                        ),
                    )
                    .unwrap(),
                CallbackCommand::Checkpoint => result
                    .send(context.publish_checkpoint(CheckpointRef::new("old.checkpoint").unwrap()))
                    .unwrap(),
                CallbackCommand::Finish => return HandlerOutcome::Succeeded,
                CallbackCommand::FinishCancelled(observed) => {
                    observed.send(context.is_cancelled()).unwrap();
                    return HandlerOutcome::Cancelled;
                }
                CallbackCommand::FinishPaused => return HandlerOutcome::Paused(None),
                CallbackCommand::FinishTransient => {
                    return HandlerOutcome::Failed(JobFailureCode::Transient)
                }
                CallbackCommand::ObservePause => pause_tx.send(context.pause_requested()).unwrap(),
            }
        }
    }
}
fn retryable_request() -> JobRequest {
    let retry = RetryPolicy::new(
        3,
        DurationMillis(10),
        DurationMillis(20),
        2000,
        [JobFailureCode::Transient],
        RetryTerminalAction::Failed,
    )
    .unwrap();
    JobRequest::new(reference()).with_retry_policy(retry)
}

fn callback_harness_with_config(
    store: Arc<dyn JobStore>,
    recovery: RecoveryPolicy,
    verified_checkpoint: Option<CheckpointRef>,
    request: JobRequest,
) -> (
    Arc<Scheduler>,
    Arc<BoundedJobEventRecorder>,
    CallerRef,
    JobId,
    mpsc::Receiver<CallbackHandle>,
    Arc<ManualClock>,
) {
    callback_harness_with_authority(
        store,
        recovery,
        verified_checkpoint,
        request,
        Arc::new(FakeAuthority),
        None,
    )
}

fn callback_harness_with_authority(
    store: Arc<dyn JobStore>,
    recovery: RecoveryPolicy,
    verified_checkpoint: Option<CheckpointRef>,
    request: JobRequest,
    authority: Arc<dyn JobAuthorization>,
    profile: Option<OwnerProfileRef>,
) -> (
    Arc<Scheduler>,
    Arc<BoundedJobEventRecorder>,
    CallerRef,
    JobId,
    mpsc::Receiver<CallbackHandle>,
    Arc<ManualClock>,
) {
    let events = Arc::new(BoundedJobEventRecorder::new(64));
    let providers = Arc::new(JobProviderRegistry::new());
    let (tx, rx) = mpsc::channel();
    providers
        .register(Arc::new(CallbackProvider {
            started: tx,
            recovery,
            verified_checkpoint,
        }))
        .unwrap();
    let clock = Arc::new(ManualClock::default());
    let scheduler = Arc::new(
        Scheduler::new(
            store,
            clock.clone(),
            authority,
            events.clone(),
            providers,
            SchedulerConfig::default(),
        )
        .unwrap(),
    );
    let caller =
        CallerRef::from_authenticated_adapter(PrincipalRef::new("fake.owner").unwrap(), profile);
    let id = scheduler
        .enqueue(&caller, request)
        .unwrap()
        .record
        .id()
        .clone();
    (scheduler, events, caller, id, rx, clock)
}

fn callback_harness() -> (
    Arc<Scheduler>,
    Arc<BoundedJobEventRecorder>,
    CallerRef,
    JobId,
    mpsc::Receiver<CallbackHandle>,
) {
    let (scheduler, events, caller, id, started, _) = callback_harness_with_config(
        Arc::new(InMemoryJobStore::new()),
        RecoveryPolicy::Idempotent,
        None,
        retryable_request(),
    );
    (scheduler, events, caller, id, started)
}

struct ControlledStore {
    inner: InMemoryJobStore,
    conflicts_remaining: AtomicUsize,
    fail_next_save: AtomicBool,
    gate_next: AtomicBool,
    gate_entered: mpsc::Sender<()>,
    gate_release: Mutex<mpsc::Receiver<()>>,
}

impl ControlledStore {
    fn new() -> (Arc<Self>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered, entered_rx) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        (
            Arc::new(Self {
                inner: InMemoryJobStore::new(),
                conflicts_remaining: AtomicUsize::new(0),
                fail_next_save: AtomicBool::new(false),
                gate_next: AtomicBool::new(false),
                gate_entered: entered,
                gate_release: Mutex::new(release_rx),
            }),
            entered_rx,
            release,
        )
    }

    fn arm_conflict(&self) {
        self.arm_conflicts(1);
    }

    fn arm_conflicts(&self, count: usize) {
        self.conflicts_remaining.store(count, Ordering::SeqCst);
    }

    fn fail_next_save(&self) {
        self.fail_next_save.store(true, Ordering::SeqCst);
    }

    fn arm_gate(&self) {
        self.gate_next.store(true, Ordering::SeqCst);
    }
}

impl JobStore for ControlledStore {
    fn insert(
        &self,
        record: JobRecord,
        dedupe: Option<(DedupeScope, TimestampMillis)>,
        now: TimestampMillis,
        queue_capacity: usize,
        record_capacity: usize,
    ) -> Result<InsertOutcome, JobStoreError> {
        self.inner
            .insert(record, dedupe, now, queue_capacity, record_capacity)
    }

    fn get(&self, id: &JobId) -> Result<Option<JobRecord>, JobStoreError> {
        self.inner.get(id)
    }

    fn list(&self) -> Result<Vec<JobRecord>, JobStoreError> {
        self.inner.list()
    }

    fn compare_and_swap(
        &self,
        id: &JobId,
        revision: u64,
        replacement: JobRecord,
    ) -> Result<JobRecord, JobStoreError> {
        if self.gate_next.swap(false, Ordering::SeqCst) {
            self.gate_entered.send(()).unwrap();
            self.gate_release.lock().unwrap().recv().unwrap();
        }
        if self.fail_next_save.swap(false, Ordering::SeqCst) {
            return Err(JobStoreError::Unavailable);
        }
        if self
            .conflicts_remaining
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                remaining.checked_sub(1)
            })
            .is_ok()
        {
            let current = self.inner.get(id)?.ok_or(JobStoreError::Missing)?;
            self.inner
                .compare_and_swap(id, current.revision(), current)?;
            return Err(JobStoreError::Conflict);
        }
        self.inner.compare_and_swap(id, revision, replacement)
    }

    fn claim(
        &self,
        id: &JobId,
        revision: u64,
        now: TimestampMillis,
        global_limit: usize,
        per_owner_limit: usize,
    ) -> Result<Option<JobRecord>, JobStoreError> {
        self.inner
            .claim(id, revision, now, global_limit, per_owner_limit)
    }
}

#[test]
fn recovery_persists_requeue_before_signaling_the_old_attempt() {
    const WAIT: std::time::Duration = std::time::Duration::from_secs(5);
    let (store, gate_entered, gate_release) = ControlledStore::new();
    let (scheduler, _, _, id, started, _) = callback_harness_with_config(
        store.clone(),
        RecoveryPolicy::Idempotent,
        None,
        JobRequest::new(reference()),
    );
    let worker = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let handle = started.recv_timeout(WAIT).unwrap();

    store.arm_gate();
    let recovery = thread::spawn(move || scheduler.recover_startup());
    gate_entered.recv_timeout(WAIT).unwrap();
    let signaled_before_commit = handle.token.reason().is_some();
    let state_while_recovery_cas_is_blocked = store.get(&id).unwrap().unwrap().state().clone();

    let finish_attempt = || {
        let (tx, observed) = mpsc::channel();
        handle
            .command
            .send(CallbackCommand::FinishCancelled(tx))
            .unwrap();
        assert!(
            observed.recv_timeout(WAIT).unwrap(),
            "handler missed cancellation"
        );
        worker.join().unwrap()
    };
    let finish_recovery = || {
        gate_release.send(()).unwrap();
        recovery.join().unwrap().unwrap()
    };
    // Reproduce the old completion race if recovery signals before persisting.
    let (recovered, worker_result) = if signaled_before_commit {
        let result = finish_attempt();
        (finish_recovery(), result)
    } else {
        (finish_recovery(), finish_attempt())
    };

    let current = store.get(&id).unwrap().unwrap();
    assert!(
        !signaled_before_commit,
        "recovery must persist the non-occupying state before requesting stop"
    );
    assert_eq!(
        state_while_recovery_cas_is_blocked,
        JobState::Running,
        "the gate must hold the recovery CAS before it can signal the old token"
    );
    assert_eq!(handle.token.reason(), Some(CancellationReason::Requested));
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].state(), &JobState::Queued);
    assert_eq!(current.state(), &JobState::Queued);
    assert!(matches!(
        worker_result,
        Ok(DispatchResult::Superseded { attempt: 1, .. })
    ));
}

#[test]
fn startup_recovery_preserves_user_cancellation_without_reexecution() {
    let (scheduler, _, caller, id, started) = callback_harness();
    let old = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let handle = started.recv().unwrap();
    assert_eq!(
        scheduler.cancel(&caller, &id).unwrap().state(),
        &JobState::CancelRequested
    );

    scheduler.recover_startup().unwrap();
    let recovered = scheduler.inspect(&caller, &id).unwrap();
    let stop_reason = handle.token.reason();
    handle.command.send(CallbackCommand::Finish).unwrap();
    let old_result = old.join().unwrap();
    let started_again = started.try_recv().is_ok();
    assert_eq!(recovered.state(), &JobState::Cancelled);
    assert_eq!(stop_reason, Some(CancellationReason::Requested));
    assert!(old_result.is_ok());
    assert!(!started_again, "cancelled work must not be redispatched");
    assert_eq!(
        scheduler.inspect(&caller, &id).unwrap().state(),
        &JobState::Cancelled
    );
}

#[test]
fn startup_recovery_preserves_timeout_without_reexecution() {
    let request = retryable_request()
        .with_constraints(JobConstraints::default().with_timeout(DurationMillis(50)));
    let (scheduler, _, caller, id, started, clock) = callback_harness_with_config(
        Arc::new(InMemoryJobStore::new()),
        RecoveryPolicy::Idempotent,
        None,
        request,
    );
    let old = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let handle = started.recv().unwrap();
    clock.advance(DurationMillis(50));
    assert_eq!(scheduler.dispatch_one().unwrap(), DispatchResult::Idle);
    assert_eq!(handle.token.reason(), Some(CancellationReason::TimedOut));

    scheduler.recover_startup().unwrap();
    let recovered = scheduler.inspect(&caller, &id).unwrap();
    let stop_reason = handle.token.reason();
    handle.command.send(CallbackCommand::Finish).unwrap();
    let old_result = old.join().unwrap();
    let started_again = started.try_recv().is_ok();
    assert_eq!(recovered.state(), &JobState::TimedOut);
    assert_eq!(stop_reason, Some(CancellationReason::TimedOut));
    assert!(old_result.is_ok());
    assert!(!started_again, "timed-out work must not be redispatched");
    assert_eq!(
        scheduler.inspect(&caller, &id).unwrap().state(),
        &JobState::TimedOut
    );
}

#[test]
fn startup_recovery_pauses_only_with_a_verified_checkpoint() {
    let checkpoint = CheckpointRef::new("old.checkpoint").unwrap();
    let (scheduler, _, caller, id, started, _) = callback_harness_with_config(
        Arc::new(InMemoryJobStore::new()),
        RecoveryPolicy::VerifiedCheckpoint,
        Some(checkpoint),
        retryable_request(),
    );
    let old = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let handle = started.recv().unwrap();
    handle.command.send(CallbackCommand::Checkpoint).unwrap();
    assert_eq!(handle.result.recv().unwrap(), Ok(()));
    assert_eq!(
        scheduler.pause(&caller, &id).unwrap().state(),
        &JobState::PauseRequested
    );

    scheduler.recover_startup().unwrap();
    let recovered = scheduler.inspect(&caller, &id).unwrap();
    handle.command.send(CallbackCommand::ObservePause).unwrap();
    let pause_requested = handle.pause_state.recv().unwrap();
    handle.command.send(CallbackCommand::FinishPaused).unwrap();
    let old_result = old.join().unwrap();
    let started_again = started.try_recv().is_ok();
    assert_eq!(recovered.state(), &JobState::Paused);
    assert!(pause_requested);
    assert!(old_result.is_ok());
    assert!(
        !started_again,
        "paused work must wait for an explicit resume"
    );
    assert_eq!(
        scheduler.inspect(&caller, &id).unwrap().state(),
        &JobState::Paused
    );
}

#[test]
fn startup_recovery_requires_a_checkpoint_before_pausing_verified_work() {
    let (scheduler, _, caller, id, started, _) = callback_harness_with_config(
        Arc::new(InMemoryJobStore::new()),
        RecoveryPolicy::VerifiedCheckpoint,
        None,
        retryable_request(),
    );
    let old = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let handle = started.recv().unwrap();
    scheduler.pause(&caller, &id).unwrap();
    scheduler.recover_startup().unwrap();
    let recovered = scheduler.inspect(&caller, &id).unwrap();
    handle.command.send(CallbackCommand::FinishPaused).unwrap();
    let old_result = old.join().unwrap();
    assert_eq!(
        recovered.state(),
        &JobState::RecoveryRequired(JobFailureCode::InvalidCheckpoint)
    );
    assert!(old_result.is_ok());
}

#[test]
fn transient_failure_during_pause_preserves_resumable_pause() {
    let (scheduler, _, caller, id, started) = callback_harness();
    let worker = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let handle = started.recv().unwrap();
    assert_eq!(
        scheduler.pause(&caller, &id).unwrap().state(),
        &JobState::PauseRequested
    );
    handle
        .command
        .send(CallbackCommand::FinishTransient)
        .unwrap();
    assert!(worker.join().unwrap().is_ok());
    let record = scheduler.inspect(&caller, &id).unwrap();
    assert_eq!(record.state(), &JobState::Paused);
    assert_eq!(record.attempt_count(), 1);

    let resumed = scheduler.resume(&caller, &id).unwrap();
    assert_eq!(resumed.state(), &JobState::Queued);
    assert_eq!(resumed.attempt_count(), 1);
}

#[test]
fn transient_failure_during_verified_pause_requires_a_valid_checkpoint() {
    let (scheduler, _, caller, id, started, _) = callback_harness_with_config(
        Arc::new(InMemoryJobStore::new()),
        RecoveryPolicy::VerifiedCheckpoint,
        None,
        retryable_request(),
    );
    let worker = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let handle = started.recv().unwrap();
    scheduler.pause(&caller, &id).unwrap();
    handle
        .command
        .send(CallbackCommand::FinishTransient)
        .unwrap();
    assert!(worker.join().unwrap().is_ok());
    let record = scheduler.inspect(&caller, &id).unwrap();
    assert_eq!(
        record.state(),
        &JobState::RecoveryRequired(JobFailureCode::InvalidCheckpoint)
    );
    assert_eq!(record.attempt_count(), 1);
}

#[test]
fn completion_reloads_after_cancel_wins_its_compare_and_swap() {
    let (store, entered, release) = ControlledStore::new();
    let (scheduler, _, caller, id, started, _) = callback_harness_with_config(
        store.clone(),
        RecoveryPolicy::Idempotent,
        None,
        retryable_request(),
    );
    let worker = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let handle = started.recv().unwrap();
    store.arm_gate();
    handle
        .command
        .send(CallbackCommand::FinishTransient)
        .unwrap();
    entered.recv().unwrap();
    assert_eq!(
        scheduler.cancel(&caller, &id).unwrap().state(),
        &JobState::CancelRequested
    );
    release.send(()).unwrap();

    assert!(worker.join().unwrap().is_ok());
    let record = scheduler.inspect(&caller, &id).unwrap();
    assert_eq!(record.state(), &JobState::Cancelled);
    assert_eq!(record.attempt_count(), 1);
}

#[test]
fn cancellation_pause_resume_and_recovery_retry_reload_after_cas_conflicts() {
    let (store, _, _) = ControlledStore::new();
    let (scheduler, _, caller, first_id, started, _) = callback_harness_with_config(
        store.clone(),
        RecoveryPolicy::NonIdempotent,
        None,
        retryable_request(),
    );
    store.arm_conflict();
    assert_eq!(
        scheduler.cancel(&caller, &first_id).unwrap().state(),
        &JobState::Cancelled
    );

    let pause_id = scheduler
        .enqueue(&caller, retryable_request())
        .unwrap()
        .record
        .id()
        .clone();
    store.arm_conflict();
    assert_eq!(
        scheduler.pause(&caller, &pause_id).unwrap().state(),
        &JobState::Paused
    );
    store.arm_conflict();
    assert_eq!(
        scheduler.resume(&caller, &pause_id).unwrap().state(),
        &JobState::Queued
    );
    scheduler.cancel(&caller, &pause_id).unwrap();

    let recovery_id = scheduler
        .enqueue(&caller, retryable_request())
        .unwrap()
        .record
        .id()
        .clone();
    let old = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let handle = started.recv().unwrap();
    scheduler.recover_startup().unwrap();
    assert_eq!(
        scheduler.inspect(&caller, &recovery_id).unwrap().state(),
        &JobState::RecoveryRequired(JobFailureCode::Permanent)
    );
    store.arm_conflict();
    let retried = scheduler.retry_recovery(&caller, &recovery_id);
    handle.command.send(CallbackCommand::Finish).unwrap();
    let old_result = old.join().unwrap();
    assert_eq!(retried.unwrap().state(), &JobState::Queued);
    assert!(old_result.is_ok());
}

struct CurrentProfileAuthority {
    current_profile: Mutex<OwnerProfileRef>,
}

impl JobAuthorization for CurrentProfileAuthority {
    fn owner_for(&self, caller: &CallerRef) -> Result<JobOwner, AuthorizationError> {
        Ok(JobOwner::from_authenticated_adapter(
            caller.principal().clone(),
            caller.profile().cloned(),
        ))
    }

    fn authorize_user(
        &self,
        caller: &CallerRef,
        owner: &JobOwner,
        action: JobAction,
        id: Option<&JobId>,
    ) -> Result<(), AuthorizationError> {
        FakeAuthority.authorize_user(caller, owner, action, id)?;
        let current_profile = self.current_profile.lock().unwrap();
        if caller.profile() != Some(&current_profile) || owner.profile() != Some(&current_profile) {
            return Err(AuthorizationError::denied());
        }
        Ok(())
    }

    fn authorize_priority(
        &self,
        caller: &CallerRef,
        owner: &JobOwner,
        handler: &HandlerRef,
        priority: JobPriority,
    ) -> Result<(), AuthorizationError> {
        FakeAuthority.authorize_priority(caller, owner, handler, priority)
    }

    fn authorize_handler(
        &self,
        owner: &JobOwner,
        handler: &HandlerRef,
    ) -> Result<(), AuthorizationError> {
        FakeAuthority.authorize_handler(owner, handler)
    }
}

#[test]
fn recovery_retry_rechecks_current_profile_after_cas_conflict() {
    let profile = OwnerProfileRef::new("fake.original-profile").unwrap();
    let authority = Arc::new(CurrentProfileAuthority {
        current_profile: Mutex::new(profile.clone()),
    });
    let (store, gate_entered, gate_release) = ControlledStore::new();
    let (scheduler, events, caller, id, started, _) = callback_harness_with_authority(
        store.clone(),
        RecoveryPolicy::NonIdempotent,
        None,
        retryable_request(),
        authority.clone(),
        Some(profile.clone()),
    );
    let active = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let handle = started
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    scheduler.recover_startup().unwrap();
    let before = store.get(&id).unwrap().unwrap();
    assert_eq!(
        before.state(),
        &JobState::RecoveryRequired(JobFailureCode::Permanent)
    );
    let events_before = events.snapshot();

    store.arm_conflict();
    store.arm_gate();
    let retry = {
        let scheduler = scheduler.clone();
        let id = id.clone();
        let caller = caller.clone();
        thread::spawn(move || scheduler.retry_recovery(&caller, &id))
    };
    gate_entered
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    *authority.current_profile.lock().unwrap() =
        OwnerProfileRef::new("fake.current-profile").unwrap();
    gate_release.send(()).unwrap();

    let retried = retry.join().unwrap();
    handle.command.send(CallbackCommand::Finish).unwrap();
    assert!(active.join().unwrap().is_ok());
    assert_eq!(
        retried,
        Err(SchedulerError::Authorization(AuthorizationError::denied()))
    );
    let after = store.get(&id).unwrap().unwrap();
    assert_eq!(after.revision(), before.revision() + 1);
    assert_eq!(after.state(), before.state());
    assert_eq!(after.attempt_count(), before.attempt_count());
    assert_eq!(events.snapshot(), events_before);
    assert_eq!(scheduler.dispatch_one().unwrap(), DispatchResult::Idle);
    assert!(matches!(started.try_recv(), Err(mpsc::TryRecvError::Empty)));

    *authority.current_profile.lock().unwrap() = profile;
    let queued = scheduler.retry_recovery(&caller, &id).unwrap();
    assert_eq!(queued.id(), &id);
    assert_eq!(queued.state(), &JobState::Queued);
    assert_eq!(queued.revision(), after.revision() + 1);
    assert_eq!(queued.attempt_count(), before.attempt_count());

    let events_after_retry = events.snapshot();
    assert_eq!(&events_after_retry[..events_before.len()], &events_before);
    let [transition] = &events_after_retry[events_before.len()..] else {
        panic!("explicit retry must emit exactly one new event");
    };
    assert_eq!(transition.code(), JobEventCode::StateTransition);
    assert_eq!(transition.job_id(), Some(&id));

    assert_eq!(
        scheduler.retry_recovery(&caller, &id),
        Err(SchedulerError::InvalidTransition)
    );
    assert_eq!(store.get(&id).unwrap(), Some(queued));
    assert_eq!(events.snapshot(), events_after_retry);
    assert!(matches!(started.try_recv(), Err(mpsc::TryRecvError::Empty)));
}

#[derive(Debug, PartialEq, Eq)]
enum CallbackStartError {
    WorkerExited,
    TimedOut,
    Disconnected,
}

fn wait_for_recovery_callback(
    started: &mpsc::Receiver<CallbackHandle>,
    worker: &thread::JoinHandle<Result<DispatchResult, SchedulerError>>,
) -> Result<CallbackHandle, CallbackStartError> {
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match started.recv_timeout(remaining.min(Duration::from_millis(10))) {
            Ok(callback) => return Ok(callback),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(CallbackStartError::Disconnected);
            }
            Err(mpsc::RecvTimeoutError::Timeout) if worker.is_finished() => {
                // The worker may have sent the callback just before exiting.
                return started
                    .try_recv()
                    .map_err(|_| CallbackStartError::WorkerExited);
            }
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                return Err(CallbackStartError::TimedOut);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

#[test]
fn recovery_callback_wait_detects_dispatch_that_exits_before_start() {
    let (scheduler, _, caller, id, started) = callback_harness();
    scheduler.cancel(&caller, &id).unwrap();
    let dispatch_scheduler = scheduler.clone();
    let worker = thread::spawn(move || dispatch_scheduler.dispatch_one());

    assert!(matches!(
        wait_for_recovery_callback(&started, &worker),
        Err(CallbackStartError::WorkerExited)
    ));
    assert_eq!(worker.join().unwrap().unwrap(), DispatchResult::Idle);
}

#[test]
fn recovery_retry_emits_its_transition_only_after_the_store_accepts_it() {
    let (store, _, _) = ControlledStore::new();
    let (scheduler, events, caller, id, started, _) = callback_harness_with_config(
        store.clone(),
        RecoveryPolicy::NonIdempotent,
        None,
        retryable_request(),
    );
    let worker = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let attempt = wait_for_recovery_callback(&started, &worker)
        .expect("dispatch must start the recovery callback");
    scheduler.recover_startup().unwrap();
    attempt.command.send(CallbackCommand::Finish).unwrap();
    worker.join().unwrap().unwrap();
    let pending = scheduler.inspect(&caller, &id).unwrap();
    assert_eq!(
        pending.state(),
        &JobState::RecoveryRequired(JobFailureCode::Permanent)
    );
    let before_events = events.snapshot();

    store.fail_next_save();
    assert_eq!(
        scheduler.retry_recovery(&caller, &id),
        Err(SchedulerError::Store(JobStoreError::Unavailable))
    );
    assert_eq!(scheduler.inspect(&caller, &id).unwrap(), pending);
    assert_eq!(events.snapshot(), before_events);
    assert!(matches!(started.try_recv(), Err(mpsc::TryRecvError::Empty)));

    let queued = scheduler.retry_recovery(&caller, &id).unwrap();
    assert_eq!(queued.id(), &id);
    assert_eq!(queued.state(), &JobState::Queued);
    assert_eq!(queued.revision(), pending.revision() + 1);
    assert_eq!(queued.attempt_count(), pending.attempt_count());
    assert_eq!(scheduler.inspect(&caller, &id).unwrap(), queued);
    let after_events = events.snapshot();
    assert_eq!(
        &after_events[..before_events.len()],
        before_events.as_slice()
    );
    assert_eq!(after_events.len(), before_events.len() + 1);
    assert_eq!(
        after_events.last().unwrap().code(),
        JobEventCode::StateTransition
    );
    assert!(matches!(started.try_recv(), Err(mpsc::TryRecvError::Empty)));
}

#[test]
fn recovery_retries_a_record_conflict_and_continues_other_records() {
    let (store, _, _) = ControlledStore::new();
    let (scheduler, _, caller, first_id, started, _) = callback_harness_with_config(
        store.clone(),
        RecoveryPolicy::Idempotent,
        None,
        retryable_request(),
    );
    let other_caller =
        CallerRef::from_authenticated_adapter(PrincipalRef::new("other.owner").unwrap(), None);
    let second_id = scheduler
        .enqueue(&other_caller, retryable_request())
        .unwrap()
        .record
        .id()
        .clone();
    let first = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let first_handle = started.recv().unwrap();
    let second = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let second_handle = started.recv().unwrap();

    store.arm_conflict();
    let recovered = scheduler.recover_startup();
    let first_record = scheduler.inspect(&caller, &first_id).unwrap();
    let second_record = scheduler.inspect(&other_caller, &second_id).unwrap();
    first_handle.command.send(CallbackCommand::Finish).unwrap();
    second_handle.command.send(CallbackCommand::Finish).unwrap();
    let first_result = first.join().unwrap();
    let second_result = second.join().unwrap();

    assert!(recovered.is_ok());
    assert_eq!(first_record.state(), &JobState::Queued);
    assert_eq!(second_record.state(), &JobState::Queued);
    assert_eq!(
        first_handle.token.reason(),
        Some(CancellationReason::Requested)
    );
    assert_eq!(
        second_handle.token.reason(),
        Some(CancellationReason::Requested)
    );
    assert!(first_result.is_ok() && second_result.is_ok());
}

#[test]
fn progress_retries_a_cas_conflict_and_rate_limits_after_success() {
    let (store, _, _) = ControlledStore::new();
    let (scheduler, _, _, _, started, _) = callback_harness_with_config(
        store.clone(),
        RecoveryPolicy::Idempotent,
        None,
        retryable_request(),
    );
    let worker = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let handle = started.recv().unwrap();
    store.arm_conflict();
    handle.command.send(CallbackCommand::Progress).unwrap();
    let first = handle.result.recv().unwrap();
    handle.command.send(CallbackCommand::Progress).unwrap();
    let second = handle.result.recv().unwrap();
    handle.command.send(CallbackCommand::Finish).unwrap();
    let result = worker.join().unwrap();
    assert_eq!(first, Ok(()));
    assert_eq!(second, Err(ProgressError::RateLimited));
    assert!(result.is_ok());
}

#[test]
fn progress_rate_limit_uses_elapsed_time_near_the_maximum_timestamp() {
    for (first, expected) in [
        (u64::MAX - 1, Err(ProgressError::RateLimited)),
        (u64::MAX - 250, Ok(())),
    ] {
        let (scheduler, events, _, _, started, clock) = callback_harness_with_config(
            Arc::new(InMemoryJobStore::new()),
            RecoveryPolicy::Idempotent,
            None,
            retryable_request(),
        );
        let worker = {
            let scheduler = scheduler.clone();
            thread::spawn(move || scheduler.dispatch_one())
        };
        let handle = started.recv().unwrap();
        let report = || {
            handle.command.send(CallbackCommand::Progress).unwrap();
            handle.result.recv().unwrap()
        };
        clock.set(TimestampMillis(first)).unwrap();
        let initial = report();
        clock.set(TimestampMillis(u64::MAX)).unwrap();
        let at_maximum = report();
        let repeated = report();
        handle.command.send(CallbackCommand::Finish).unwrap();
        assert!(worker.join().unwrap().is_ok());

        assert_eq!(initial, Ok(()));
        assert_eq!(at_maximum, expected);
        assert_eq!(repeated, Err(ProgressError::RateLimited));
        let mut expected_times = vec![TimestampMillis(first)];
        if expected.is_ok() {
            expected_times.push(TimestampMillis(u64::MAX));
        }
        let recorded_times = events
            .snapshot()
            .iter()
            .filter(|event| event.code() == JobEventCode::Progress)
            .map(JobDiagnosticEvent::timestamp)
            .collect::<Vec<_>>();
        assert_eq!(recorded_times, expected_times);
    }
}

#[test]
fn exhausted_progress_cas_retries_do_not_consume_the_attempt_rate_budget() {
    let (store, _, _) = ControlledStore::new();
    let (scheduler, _, _, _, started, _) = callback_harness_with_config(
        store.clone(),
        RecoveryPolicy::Idempotent,
        None,
        retryable_request(),
    );
    let worker = {
        let scheduler = scheduler.clone();
        thread::spawn(move || scheduler.dispatch_one())
    };
    let handle = started.recv().unwrap();
    // Match the scheduler's bounded CAS retry count.
    store.arm_conflicts(8);
    handle.command.send(CallbackCommand::Progress).unwrap();
    let first = handle.result.recv().unwrap();
    handle.command.send(CallbackCommand::Progress).unwrap();
    let second = handle.result.recv().unwrap();
    handle.command.send(CallbackCommand::Progress).unwrap();
    let third = handle.result.recv().unwrap();
    handle.command.send(CallbackCommand::Finish).unwrap();
    let result = worker.join().unwrap();
    assert_eq!(first, Err(ProgressError::StoreUnavailable));
    assert_eq!(second, Ok(()));
    assert_eq!(third, Err(ProgressError::RateLimited));
    assert!(result.is_ok());
}

fn stale_callback_check(command: CallbackCommand) {
    let (s, events, caller, id, started) = callback_harness();
    let old = {
        let s = s.clone();
        thread::spawn(move || s.dispatch_one())
    };
    let old_handle = started.recv().unwrap();
    s.recover_startup().unwrap();
    let new = {
        let s = s.clone();
        thread::spawn(move || s.dispatch_one())
    };
    let new_handle = started.recv().unwrap();
    let before = s.inspect(&caller, &id).unwrap();
    let events_before = events.snapshot();
    assert_eq!(before.attempt_count(), 2);
    old_handle.command.send(command).unwrap();
    let result = old_handle.result.recv().unwrap();
    let after = s.inspect(&caller, &id).unwrap();
    let events_after = events.snapshot();
    old_handle.command.send(CallbackCommand::Finish).unwrap();
    let old_result = old.join().unwrap();
    new_handle.command.send(CallbackCommand::Finish).unwrap();
    let new_result = new.join().unwrap();
    assert!(old_result.is_ok() && new_result.is_ok());
    assert_eq!(
        after,
        before,
        "stale callback changed replacement attempt; callback result={result:?}, events changed={}",
        events_before != events_after
    );
    assert_eq!(events_after, events_before);
    assert!(result.is_err(), "stale callback accepted");
}
#[test]
fn stale_progress_cannot_mutate_replacement_attempt_or_events() {
    stale_callback_check(CallbackCommand::Progress);
}
#[test]
fn stale_checkpoint_cannot_mutate_replacement_attempt() {
    stale_callback_check(CallbackCommand::Checkpoint);
}
#[test]
fn rejected_queued_callback_cannot_throttle_replacement_progress() {
    let (s, _, caller, id, started) = callback_harness();
    let old = {
        let s = s.clone();
        thread::spawn(move || s.dispatch_one())
    };
    let old_handle = started.recv().unwrap();
    s.recover_startup().unwrap();
    assert_eq!(s.inspect(&caller, &id).unwrap().state(), &JobState::Queued);
    old_handle.command.send(CallbackCommand::Progress).unwrap();
    let stale_result = old_handle.result.recv().unwrap();
    let new = {
        let s = s.clone();
        thread::spawn(move || s.dispatch_one())
    };
    let new_handle = started.recv().unwrap();
    new_handle.command.send(CallbackCommand::Progress).unwrap();
    let current_result = new_handle.result.recv().unwrap();
    old_handle.command.send(CallbackCommand::Finish).unwrap();
    old.join().unwrap().unwrap();
    new_handle.command.send(CallbackCommand::Finish).unwrap();
    new.join().unwrap().unwrap();
    assert_eq!(stale_result, Err(ProgressError::StoreUnavailable));
    assert_eq!(
        current_result,
        Ok(()),
        "rejected stale callback consumed the replacement attempt rate window"
    );
}

#[test]
fn additional_stale_outcomes_preserve_replacement_record_events_and_token() {
    for outcome in [
        HandlerOutcome::Cancelled,
        HandlerOutcome::Paused(Some(CheckpointRef::new("stale.result.checkpoint").unwrap())),
        HandlerOutcome::Failed(JobFailureCode::Permanent),
        HandlerOutcome::Failed(JobFailureCode::PermissionDenied),
    ] {
        let h = Harness::new();
        let old = h.spawn();
        h.started.recv().unwrap();
        h.scheduler.recover_startup().unwrap();
        let new = h.spawn();
        let token = h.started.recv().unwrap();
        let before = h.record();
        let events = h.events.snapshot();
        h.releases[0].send(outcome).unwrap();
        let result = old.join().unwrap();
        let after = h.record();
        let after_events = h.events.snapshot();
        h.cancel();
        let reason = token.reason();
        h.releases[1].send(HandlerOutcome::Cancelled).unwrap();
        new.join().unwrap().unwrap();
        assert_eq!(
            result,
            Ok(DispatchResult::Superseded {
                record: Box::new(before.clone()),
                attempt: 1
            })
        );
        assert_eq!(after, before);
        assert_eq!(after_events, events);
        assert_eq!(reason, Some(CancellationReason::Requested));
    }
}

#[test]
fn pause_resume_retains_checkpoint_and_current_callbacks_work() {
    let (s, events, caller, id, started) = callback_harness();
    let first = {
        let s = s.clone();
        thread::spawn(move || s.dispatch_one())
    };
    let h = started.recv().unwrap();
    h.command.send(CallbackCommand::Checkpoint).unwrap();
    assert_eq!(h.result.recv().unwrap(), Ok(()));
    let requested = s.pause(&caller, &id).unwrap();
    assert_eq!(requested.state(), &JobState::PauseRequested);
    h.command.send(CallbackCommand::FinishPaused).unwrap();
    first.join().unwrap().unwrap();
    let paused = s.inspect(&caller, &id).unwrap();
    assert_eq!(paused.state(), &JobState::Paused);
    assert_eq!(paused.checkpoint_ref().unwrap().as_str(), "old.checkpoint");
    assert_eq!(s.resume(&caller, &id).unwrap().state(), &JobState::Queued);
    let second = {
        let s = s.clone();
        thread::spawn(move || s.dispatch_one())
    };
    let h = started.recv().unwrap();
    h.command.send(CallbackCommand::Progress).unwrap();
    let progress = h.result.recv().unwrap();
    h.command.send(CallbackCommand::Finish).unwrap();
    second.join().unwrap().unwrap();
    assert_eq!(progress, Ok(()));
    let completed = s.inspect(&caller, &id).unwrap();
    assert_eq!(completed.state(), &JobState::Succeeded);
    assert_eq!(completed.attempt_count(), 2);
    assert_eq!(completed.checkpoint_ref(), paused.checkpoint_ref());
    let codes = events
        .snapshot()
        .into_iter()
        .map(|e| e.code())
        .collect::<Vec<_>>();
    assert_eq!(
        codes.iter().filter(|c| **c == JobEventCode::Paused).count(),
        1
    );
    assert_eq!(
        codes
            .iter()
            .filter(|c| **c == JobEventCode::Resumed)
            .count(),
        1
    );
}

// A linearizable store adapter gates one get after the backing store copied its
// snapshot. This models a callback preemption before validating that snapshot.
struct SnapshotGateStore {
    inner: InMemoryJobStore,
    armed: std::sync::atomic::AtomicBool,
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}
impl JobStore for SnapshotGateStore {
    fn insert(
        &self,
        r: JobRecord,
        d: Option<(DedupeScope, TimestampMillis)>,
        n: TimestampMillis,
        q: usize,
        c: usize,
    ) -> Result<InsertOutcome, JobStoreError> {
        self.inner.insert(r, d, n, q, c)
    }
    fn get(&self, id: &JobId) -> Result<Option<JobRecord>, JobStoreError> {
        let snapshot = self.inner.get(id)?;
        if self.armed.swap(false, Ordering::SeqCst) {
            self.entered.send(()).unwrap();
            self.release.lock().unwrap().recv().unwrap();
        }
        Ok(snapshot)
    }
    fn list(&self) -> Result<Vec<JobRecord>, JobStoreError> {
        self.inner.list()
    }
    fn compare_and_swap(
        &self,
        id: &JobId,
        rev: u64,
        r: JobRecord,
    ) -> Result<JobRecord, JobStoreError> {
        self.inner.compare_and_swap(id, rev, r)
    }
    fn claim(
        &self,
        id: &JobId,
        rev: u64,
        n: TimestampMillis,
        g: usize,
        o: usize,
    ) -> Result<Option<JobRecord>, JobStoreError> {
        self.inner.claim(id, rev, n, g, o)
    }
}
#[test]
fn progress_read_recovery_race_cannot_consume_replacement_rate_budget() {
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let store = Arc::new(SnapshotGateStore {
        inner: InMemoryJobStore::new(),
        armed: std::sync::atomic::AtomicBool::new(false),
        entered: entered_tx,
        release: Mutex::new(release_rx),
    });
    let (s, events, caller, id, started, _) = callback_harness_with_config(
        store.clone(),
        RecoveryPolicy::Idempotent,
        None,
        retryable_request(),
    );
    let old = {
        let s = s.clone();
        thread::spawn(move || s.dispatch_one())
    };
    let old_h = started.recv().unwrap();
    store.armed.store(true, Ordering::SeqCst);
    old_h.command.send(CallbackCommand::Progress).unwrap();
    entered.recv().unwrap();
    // The old get has copied attempt 1. It overlaps valid recovery and claim 2.
    s.recover_startup().unwrap();
    let new = {
        let s = s.clone();
        thread::spawn(move || s.dispatch_one())
    };
    let new_h = started.recv().unwrap();
    let before = s.inspect(&caller, &id).unwrap();
    let before_events = events.snapshot();
    assert_eq!(before.attempt_count(), 2);
    release.send(()).unwrap();
    let stale = old_h.result.recv().unwrap();
    let after = s.inspect(&caller, &id).unwrap();
    let after_events = events.snapshot();
    new_h.command.send(CallbackCommand::Progress).unwrap();
    let fresh = new_h.result.recv().unwrap();
    old_h.command.send(CallbackCommand::Finish).unwrap();
    old.join().unwrap().unwrap();
    new_h.command.send(CallbackCommand::Finish).unwrap();
    new.join().unwrap().unwrap();
    assert_eq!(stale, Err(ProgressError::StoreUnavailable));
    assert_eq!(after, before);
    assert_eq!(after_events, before_events);
    assert_eq!(
        fresh,
        Ok(()),
        "old callback lost its CAS but reserved attempt 2 progress budget after recovery"
    );
}
