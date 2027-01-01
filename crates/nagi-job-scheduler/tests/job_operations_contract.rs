//! Public-API acceptance for starting, cancelling, and resuming jobs.
//!
//! Every provider and authorization decision is a deterministic host fake.
use nagi_job_scheduler::*;
use std::io::{self, Read};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const ALLOW_RESUME: u8 = 0;
const DENY_RESUME: u8 = 1;
const RESUME_UNAVAILABLE: u8 = 2;

struct ToggleAuthority {
    resume: AtomicU8,
    deny_handler: AtomicBool,
}

impl ToggleAuthority {
    fn new() -> Self {
        Self {
            resume: AtomicU8::new(ALLOW_RESUME),
            deny_handler: AtomicBool::new(false),
        }
    }
}

impl JobAuthorization for ToggleAuthority {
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
        _: Option<&JobId>,
    ) -> Result<(), AuthorizationError> {
        if caller.principal() != owner.principal() {
            return Err(AuthorizationError::denied());
        }
        if action == JobAction::Resume {
            match self.resume.load(Ordering::SeqCst) {
                ALLOW_RESUME => return Ok(()),
                DENY_RESUME => return Err(AuthorizationError::denied()),
                RESUME_UNAVAILABLE => return Err(AuthorizationError::unavailable()),
                _ => return Err(AuthorizationError::unavailable()),
            }
        }
        Ok(())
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

    fn authorize_handler(&self, _: &JobOwner, _: &HandlerRef) -> Result<(), AuthorizationError> {
        if self.deny_handler.load(Ordering::SeqCst) {
            Err(AuthorizationError::denied())
        } else {
            Ok(())
        }
    }
}

struct DeadlineDenyingAuthority {
    clock: Arc<ManualClock>,
}

impl JobAuthorization for DeadlineDenyingAuthority {
    fn owner_for(&self, caller: &CallerRef) -> Result<JobOwner, AuthorizationError> {
        Ok(JobOwner::from_authenticated_adapter(
            caller.principal().clone(),
            caller.profile().cloned(),
        ))
    }

    fn authorize_user(
        &self,
        _: &CallerRef,
        _: &JobOwner,
        _: JobAction,
        _: Option<&JobId>,
    ) -> Result<(), AuthorizationError> {
        Ok(())
    }

    fn authorize_priority(
        &self,
        _: &CallerRef,
        _: &JobOwner,
        _: &HandlerRef,
        _: JobPriority,
    ) -> Result<(), AuthorizationError> {
        Ok(())
    }

    fn authorize_handler(&self, _: &JobOwner, _: &HandlerRef) -> Result<(), AuthorizationError> {
        self.clock.set(TimestampMillis(10)).unwrap();
        Err(AuthorizationError::denied())
    }
}

struct CountingHandler {
    reference: HandlerRef,
    supports_pause: bool,
    calls: AtomicUsize,
}

impl JobHandler for CountingHandler {
    fn handler_ref(&self) -> HandlerRef {
        self.reference.clone()
    }

    fn supports_pause(&self) -> bool {
        self.supports_pause
    }

    fn execute(&self, _: &mut HandlerContext) -> HandlerOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        HandlerOutcome::Succeeded
    }
}

struct Harness {
    scheduler: Scheduler,
    store: Arc<InMemoryJobStore>,
    clock: Arc<ManualClock>,
    authority: Arc<ToggleAuthority>,
    events: Arc<BoundedJobEventRecorder>,
    provider: Arc<CountingHandler>,
    providers: Arc<JobProviderRegistry>,
    caller: CallerRef,
    handler: HandlerRef,
}

impl Harness {
    fn new() -> Self {
        let clock = Arc::new(ManualClock::default());
        let authority = Arc::new(ToggleAuthority::new());
        let events = Arc::new(BoundedJobEventRecorder::new(64));
        let providers = Arc::new(JobProviderRegistry::new());
        let handler = HandlerRef::new(
            OpaqueRef::new("operations").unwrap(),
            OpaqueRef::new("handler").unwrap(),
            1,
        )
        .unwrap();
        let provider = Arc::new(CountingHandler {
            reference: handler.clone(),
            supports_pause: true,
            calls: AtomicUsize::new(0),
        });
        providers.register(provider.clone()).unwrap();
        let store = Arc::new(InMemoryJobStore::new());
        let scheduler = Scheduler::new(
            store.clone(),
            clock.clone(),
            authority.clone(),
            events.clone(),
            providers.clone(),
            SchedulerConfig::new(2, 1, 8).unwrap(),
        )
        .unwrap();
        let caller = CallerRef::from_authenticated_adapter(
            PrincipalRef::new("synthetic.user").unwrap(),
            None,
        );
        Self {
            scheduler,
            store,
            clock,
            authority,
            events,
            provider,
            providers,
            caller,
            handler,
        }
    }

    fn reopen_scheduler(&mut self) {
        self.scheduler = Scheduler::new(
            self.store.clone(),
            self.clock.clone(),
            self.authority.clone(),
            self.events.clone(),
            self.providers.clone(),
            SchedulerConfig::new(2, 1, 8).unwrap(),
        )
        .unwrap();
        self.scheduler.recover_startup().unwrap();
    }

    fn enqueue(&self, request: JobRequest) -> JobId {
        self.scheduler
            .enqueue(&self.caller, request)
            .unwrap()
            .record
            .id()
            .clone()
    }

    fn inspect(&self, id: &JobId) -> JobRecord {
        self.scheduler.inspect(&self.caller, id).unwrap()
    }

    fn job_events(&self, id: &JobId) -> Vec<JobDiagnosticEvent> {
        self.events
            .snapshot()
            .into_iter()
            .filter(|event| event.job_id() == Some(id))
            .collect()
    }
}

#[derive(Clone, Copy)]
enum WorkerResult {
    Exact,
    WrongExecution,
    WrongJob,
    WrongAttempt,
    NotStartedOnce,
    UnconfirmedStart,
    PanickedAfterStartReservation,
    CancelledAndReaped,
    UnconfirmedReap,
    PanickedBeforeReap,
}

struct CancellationProbe {
    waiting: mpsc::Sender<()>,
    resume: Mutex<mpsc::Receiver<()>>,
}

struct RecordingSupervisor {
    starts: Arc<AtomicUsize>,
    result: WorkerResult,
    cancellation_probe: Option<CancellationProbe>,
}

#[derive(Clone, Eq, PartialEq)]
struct TestExecution {
    slot: u8,
    job: JobId,
    attempt: u8,
}

impl RegisteredWorkerSupervisor for RecordingSupervisor {
    type Registration = u8;
    type Execution = TestExecution;

    fn start(
        &self,
        registration: &Self::Registration,
        job: &JobRecord,
        cancellation: &CancellationToken,
    ) -> Result<Self::Execution, WorkerStartError> {
        assert_eq!(*registration, 9);
        assert!(!cancellation.is_cancelled());
        let prior_starts = self.starts.fetch_add(1, Ordering::SeqCst);
        match self.result {
            WorkerResult::NotStartedOnce if prior_starts == 0 => {
                return Err(WorkerStartError::NotStarted(JobFailureCode::Transient));
            }
            WorkerResult::UnconfirmedStart => {
                return Err(WorkerStartError::OutcomeUnknown(JobFailureCode::Transient));
            }
            WorkerResult::PanickedAfterStartReservation => {
                panic!("synthetic supervisor panic after reserving the start");
            }
            _ => {}
        }
        Ok(TestExecution {
            slot: *registration,
            job: job.id().clone(),
            attempt: job.attempt_count(),
        })
    }

    fn finish(
        &self,
        execution: &Self::Execution,
        cancellation: &CancellationToken,
    ) -> Result<WorkerCompletion<Self::Execution>, JobFailureCode> {
        if let Some(probe) = &self.cancellation_probe {
            probe.waiting.send(()).unwrap();
            probe
                .resume
                .lock()
                .unwrap()
                .recv_timeout(SAMPLE_WORKER_TIMEOUT)
                .unwrap();
            assert_eq!(cancellation.reason(), Some(CancellationReason::Requested));
        }
        let mut completion = WorkerCompletion {
            execution: execution.clone(),
            job: execution.job.clone(),
            attempt: execution.attempt,
            exit: WorkerExit::Completed,
        };
        match self.result {
            WorkerResult::Exact | WorkerResult::NotStartedOnce => {}
            WorkerResult::CancelledAndReaped => completion.exit = WorkerExit::Cancelled,
            WorkerResult::UnconfirmedReap => return Err(JobFailureCode::HandlerUnavailable),
            WorkerResult::PanickedBeforeReap => {
                panic!("synthetic supervisor panic before exact reap");
            }
            WorkerResult::WrongExecution => completion.execution.slot += 1,
            WorkerResult::WrongJob => completion.job = JobId::new("wrong-job").unwrap(),
            WorkerResult::WrongAttempt => completion.attempt += 1,
            WorkerResult::UnconfirmedStart | WorkerResult::PanickedAfterStartReservation => {
                unreachable!("unconfirmed start did not return an execution")
            }
        }
        Ok(completion)
    }
}

fn register_managed_worker(
    harness: &Harness,
    result: WorkerResult,
    cancellation_probe: Option<CancellationProbe>,
) -> (HandlerRef, Arc<AtomicUsize>) {
    let handler = HandlerRef::new(
        OpaqueRef::new("operations").unwrap(),
        OpaqueRef::new("registered-worker").unwrap(),
        1,
    )
    .unwrap();
    let starts = Arc::new(AtomicUsize::new(0));
    let supervisor = RecordingSupervisor {
        starts: starts.clone(),
        result,
        cancellation_probe,
    };
    harness
        .providers
        .register(Arc::new(RegisteredWorker::new(
            handler.clone(),
            9,
            supervisor,
        )))
        .unwrap();
    (handler, starts)
}

#[test]
fn registered_worker_only_accepts_the_reserved_execution_completion() {
    let recovery_required = JobState::RecoveryRequired(JobFailureCode::HandlerUnavailable);
    for (result, expected) in [
        (WorkerResult::Exact, JobState::Succeeded),
        (WorkerResult::WrongExecution, recovery_required.clone()),
        (WorkerResult::WrongJob, recovery_required.clone()),
        (WorkerResult::WrongAttempt, recovery_required.clone()),
    ] {
        let harness = Harness::new();
        let (handler, starts) = register_managed_worker(&harness, result, None);
        let job = harness.enqueue(JobRequest::new(handler));
        harness.scheduler.dispatch_one().unwrap();
        assert_eq!(harness.inspect(&job).state(), &expected);
        assert_eq!(
            harness.scheduler.dispatch_one().unwrap(),
            DispatchResult::Idle
        );
        assert_eq!(starts.load(Ordering::SeqCst), 1);
    }
}

fn registered_worker_retry_policy() -> RetryPolicy {
    RetryPolicy::new(
        2,
        DurationMillis(5),
        DurationMillis(5),
        1_000,
        [JobFailureCode::Transient],
        RetryTerminalAction::Failed,
    )
    .unwrap()
}

#[test]
fn registered_worker_retries_only_when_the_supervisor_confirms_no_start() {
    let policy = registered_worker_retry_policy();

    let mut confirmed = Harness::new();
    let (handler, starts) = register_managed_worker(&confirmed, WorkerResult::NotStartedOnce, None);
    let job = confirmed.enqueue(JobRequest::new(handler).with_retry_policy(policy.clone()));
    confirmed.scheduler.dispatch_one().unwrap();
    assert_eq!(confirmed.inspect(&job).state(), &JobState::RetryWait);
    assert_eq!(confirmed.inspect(&job).attempt_count(), 1);
    confirmed.reopen_scheduler();
    assert_eq!(
        confirmed.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    confirmed.clock.advance(DurationMillis(5));
    confirmed.scheduler.dispatch_one().unwrap();
    assert_eq!(confirmed.inspect(&job).state(), &JobState::Succeeded);
    assert_eq!(confirmed.inspect(&job).attempt_count(), 2);
    assert_eq!(starts.load(Ordering::SeqCst), 2);

    let mut unknown = Harness::new();
    let (handler, starts) = register_managed_worker(&unknown, WorkerResult::UnconfirmedStart, None);
    let job = unknown.enqueue(JobRequest::new(handler).with_retry_policy(policy));
    let recovery = JobState::RecoveryRequired(JobFailureCode::Transient);
    unknown.scheduler.dispatch_one().unwrap();
    assert_eq!(unknown.inspect(&job).state(), &recovery);
    unknown.reopen_scheduler();
    unknown.clock.advance(DurationMillis(5));
    assert_eq!(
        unknown.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    assert_eq!(unknown.inspect(&job).state(), &recovery);
    assert_eq!(unknown.inspect(&job).attempt_count(), 1);
    assert_eq!(starts.load(Ordering::SeqCst), 1);
}

#[test]
fn registered_worker_panic_after_start_reservation_requires_recovery() {
    let mut harness = Harness::new();
    let (handler, starts) =
        register_managed_worker(&harness, WorkerResult::PanickedAfterStartReservation, None);
    let job = harness
        .enqueue(JobRequest::new(handler).with_retry_policy(registered_worker_retry_policy()));

    harness.scheduler.dispatch_one().unwrap();
    let expected = JobState::RecoveryRequired(JobFailureCode::HandlerUnavailable);
    assert_eq!(harness.inspect(&job).state(), &expected);

    harness.reopen_scheduler();
    harness.clock.advance(DurationMillis(5));
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    let reopened = harness.inspect(&job);
    assert_eq!(reopened.state(), &expected);
    assert_eq!(reopened.attempt_count(), 1);
    assert_eq!(starts.load(Ordering::SeqCst), 1);
}

#[test]
fn reopened_registered_worker_retry_rechecks_authorization_before_start() {
    let mut harness = Harness::new();
    let (handler, starts) = register_managed_worker(&harness, WorkerResult::NotStartedOnce, None);
    let job = harness
        .enqueue(JobRequest::new(handler).with_retry_policy(registered_worker_retry_policy()));
    harness.scheduler.dispatch_one().unwrap();
    assert_eq!(harness.inspect(&job).state(), &JobState::RetryWait);
    assert_eq!(starts.load(Ordering::SeqCst), 1);

    harness.reopen_scheduler();
    harness.authority.deny_handler.store(true, Ordering::SeqCst);
    harness.clock.advance(DurationMillis(5));
    harness.scheduler.dispatch_one().unwrap();
    let denied = harness.inspect(&job);
    assert_eq!(
        denied.state(),
        &JobState::Failed(JobFailureCode::PermissionDenied)
    );
    assert_eq!(denied.attempt_count(), 2);
    assert_eq!(starts.load(Ordering::SeqCst), 1);

    harness
        .authority
        .deny_handler
        .store(false, Ordering::SeqCst);
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    assert_eq!(starts.load(Ordering::SeqCst), 1);
}

#[test]
fn current_denial_prevents_the_registered_worker_from_starting() {
    let harness = Harness::new();
    let (handler, starts) = register_managed_worker(&harness, WorkerResult::Exact, None);
    harness.enqueue(JobRequest::new(handler));
    harness.authority.deny_handler.store(true, Ordering::SeqCst);
    harness.scheduler.dispatch_one().unwrap();
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}

#[test]
fn cancelled_registered_worker_is_settled_only_after_exact_reap() {
    for (result, expected) in [
        (WorkerResult::CancelledAndReaped, JobState::Cancelled),
        (
            WorkerResult::UnconfirmedReap,
            JobState::RecoveryRequired(JobFailureCode::HandlerUnavailable),
        ),
        (
            WorkerResult::PanickedBeforeReap,
            JobState::RecoveryRequired(JobFailureCode::HandlerUnavailable),
        ),
    ] {
        let mut harness = Harness::new();
        let (waiting, entered) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let probe = CancellationProbe {
            waiting,
            resume: Mutex::new(resume),
        };
        let (handler, starts) = register_managed_worker(&harness, result, Some(probe));
        let job = harness.enqueue(JobRequest::new(handler));
        std::thread::scope(|scope| {
            let runner = scope.spawn(|| harness.scheduler.dispatch_one().unwrap());
            entered.recv_timeout(SAMPLE_WORKER_TIMEOUT).unwrap();
            let cancelled = harness.scheduler.cancel(&harness.caller, &job);
            release.send(()).unwrap();
            assert_eq!(cancelled.unwrap().state(), &JobState::CancelRequested);
            assert!(matches!(
                runner.join().unwrap(),
                DispatchResult::Completed(_)
            ));
        });
        assert_eq!(harness.inspect(&job).state(), &expected);
        harness.reopen_scheduler();
        assert_eq!(
            harness.scheduler.dispatch_one().unwrap(),
            DispatchResult::Idle
        );
        let reopened = harness.inspect(&job);
        assert_eq!(reopened.state(), &expected);
        assert_eq!(reopened.attempt_count(), 1);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn resume_requires_current_authorization_before_dispatch() {
    let harness = Harness::new();
    let id = harness.enqueue(JobRequest::new(harness.handler.clone()));
    assert_eq!(
        harness
            .scheduler
            .pause(&harness.caller, &id)
            .unwrap()
            .state(),
        &JobState::Paused
    );
    let paused = harness.inspect(&id);
    let events = harness.job_events(&id);

    for (decision, expected) in [
        (DENY_RESUME, AuthorizationErrorCode::Denied),
        (RESUME_UNAVAILABLE, AuthorizationErrorCode::Unavailable),
    ] {
        harness.authority.resume.store(decision, Ordering::SeqCst);
        let error = harness.scheduler.resume(&harness.caller, &id).unwrap_err();
        assert!(matches!(
            error,
            SchedulerError::Authorization(error) if error.code() == expected
        ));
        assert_eq!(harness.inspect(&id), paused);
        assert_eq!(harness.job_events(&id), events);
        assert_eq!(
            harness.scheduler.dispatch_one().unwrap(),
            DispatchResult::Idle
        );
        assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 0);
    }

    harness
        .authority
        .resume
        .store(ALLOW_RESUME, Ordering::SeqCst);
    assert_eq!(
        harness
            .scheduler
            .resume(&harness.caller, &id)
            .unwrap()
            .state(),
        &JobState::Queued
    );
    let DispatchResult::Completed(completed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("authorized resume should dispatch the paused job")
    };
    assert_eq!(completed.id(), &id);
    assert_eq!(completed.state(), &JobState::Succeeded);
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn queued_start_rechecks_handler_authority_without_invoking_provider() {
    let harness = Harness::new();
    let id = harness.enqueue(JobRequest::new(harness.handler.clone()));
    harness.authority.deny_handler.store(true, Ordering::SeqCst);

    let DispatchResult::Completed(completed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("the denied start attempt should settle the queued job")
    };
    assert_eq!(completed.id(), &id);
    assert_eq!(
        completed.state(),
        &JobState::Failed(JobFailureCode::PermissionDenied)
    );
    assert_eq!(completed.attempt_count(), 1);
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        harness
            .job_events(&id)
            .into_iter()
            .map(|event| event.code())
            .collect::<Vec<_>>(),
        vec![
            JobEventCode::EnqueueAccepted,
            JobEventCode::Started,
            JobEventCode::PermissionDenied,
        ]
    );
}

#[test]
fn denied_start_preserves_recovery_and_dependent_wait_for_repair() {
    let harness = Harness::new();
    let policy = RetryPolicy::new(
        1,
        DurationMillis(0),
        DurationMillis(0),
        1_000,
        [JobFailureCode::Transient],
        RetryTerminalAction::RecoveryRequired,
    )
    .unwrap();
    let prerequisite =
        harness.enqueue(JobRequest::new(harness.handler.clone()).with_retry_policy(policy));
    let dependent = harness.enqueue(JobRequest::new(harness.handler.clone()).with_dependencies(
        vec![DependencyRef::success(prerequisite.clone())],
        DependencyFailurePolicy::Block,
    ));
    harness.authority.deny_handler.store(true, Ordering::SeqCst);

    let DispatchResult::Completed(completed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("the denied start attempt should settle the queued job")
    };
    assert_eq!(completed.id(), &prerequisite);
    assert_eq!(
        completed.state(),
        &JobState::RecoveryRequired(JobFailureCode::PermissionDenied)
    );
    assert_eq!(completed.attempt_count(), 1);
    assert_eq!(
        harness.inspect(&dependent).state(),
        &JobState::WaitingOnDependency
    );
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        harness
            .job_events(&prerequisite)
            .into_iter()
            .map(|event| event.code())
            .collect::<Vec<_>>(),
        vec![
            JobEventCode::EnqueueAccepted,
            JobEventCode::Started,
            JobEventCode::PermissionDenied,
        ]
    );

    harness
        .authority
        .deny_handler
        .store(false, Ordering::SeqCst);
    assert_eq!(
        harness
            .scheduler
            .retry_recovery(&harness.caller, &prerequisite)
            .unwrap()
            .state(),
        &JobState::Queued
    );
    let DispatchResult::Completed(prerequisite_completed) =
        harness.scheduler.dispatch_one().unwrap()
    else {
        panic!("the repaired prerequisite should resume")
    };
    assert_eq!(prerequisite_completed.id(), &prerequisite);
    assert_eq!(prerequisite_completed.state(), &JobState::Succeeded);
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 1);
    let DispatchResult::Completed(dependent_completed) = harness.scheduler.dispatch_one().unwrap()
    else {
        panic!("the dependent should run after the repaired prerequisite succeeds")
    };
    assert_eq!(dependent_completed.id(), &dependent);
    assert_eq!(dependent_completed.state(), &JobState::Succeeded);
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 2);
}

#[test]
fn denied_start_reports_only_the_stop_that_wins_completion() {
    let clock = Arc::new(ManualClock::default());
    let authority = Arc::new(DeadlineDenyingAuthority {
        clock: clock.clone(),
    });
    let events = Arc::new(BoundedJobEventRecorder::new(32));
    let providers = Arc::new(JobProviderRegistry::new());
    let handler = HandlerRef::new(
        OpaqueRef::new("deadline-denial").unwrap(),
        OpaqueRef::new("handler").unwrap(),
        1,
    )
    .unwrap();
    let provider = Arc::new(CountingHandler {
        reference: handler.clone(),
        supports_pause: false,
        calls: AtomicUsize::new(0),
    });
    providers.register(provider.clone()).unwrap();
    let scheduler = Scheduler::new(
        Arc::new(InMemoryJobStore::new()),
        clock,
        authority,
        events.clone(),
        providers,
        SchedulerConfig::new(1, 1, 4).unwrap(),
    )
    .unwrap();
    let caller = CallerRef::from_authenticated_adapter(
        PrincipalRef::new("synthetic.deadline").unwrap(),
        None,
    );
    let id = scheduler
        .enqueue(
            &caller,
            JobRequest::new(handler)
                .with_constraints(JobConstraints::default().with_deadline(TimestampMillis(10))),
        )
        .unwrap()
        .record
        .id()
        .clone();

    let DispatchResult::Completed(completed) = scheduler.dispatch_one().unwrap() else {
        panic!("the deadline should win during denied completion")
    };
    assert_eq!(completed.id(), &id);
    assert_eq!(completed.state(), &JobState::TimedOut);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        events
            .snapshot()
            .into_iter()
            .filter(|event| event.job_id() == Some(&id))
            .map(|event| event.code())
            .collect::<Vec<_>>(),
        vec![
            JobEventCode::EnqueueAccepted,
            JobEventCode::Started,
            JobEventCode::TimedOut,
        ]
    );
}

#[test]
fn cancelling_paused_job_is_terminal_idempotent_and_blocks_resume() {
    let harness = Harness::new();
    let id = harness.enqueue(JobRequest::new(harness.handler.clone()));
    harness.scheduler.pause(&harness.caller, &id).unwrap();
    harness.clock.advance(DurationMillis(5));

    let cancelled = harness.scheduler.cancel(&harness.caller, &id).unwrap();
    assert_eq!(cancelled.state(), &JobState::Cancelled);
    assert_eq!(cancelled.finished_at(), Some(TimestampMillis(5)));
    let events = harness.job_events(&id);
    assert_eq!(
        events
            .iter()
            .filter(|event| event.code() == JobEventCode::CancellationRequested)
            .count(),
        1
    );

    assert_eq!(
        harness.scheduler.cancel(&harness.caller, &id).unwrap(),
        cancelled
    );
    assert_eq!(harness.job_events(&id), events);
    assert_eq!(
        harness.scheduler.resume(&harness.caller, &id).unwrap_err(),
        SchedulerError::InvalidTransition
    );
    harness.clock.advance(DurationMillis(5));
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    assert_eq!(harness.inspect(&id), cancelled);
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn resuming_after_deadline_cannot_start_provider() {
    let harness = Harness::new();
    let id = harness.enqueue(
        JobRequest::new(harness.handler.clone())
            .with_constraints(JobConstraints::default().with_deadline(TimestampMillis(10))),
    );
    harness.scheduler.pause(&harness.caller, &id).unwrap();
    harness.clock.set(TimestampMillis(10)).unwrap();

    assert_eq!(
        harness
            .scheduler
            .resume(&harness.caller, &id)
            .unwrap()
            .state(),
        &JobState::Queued
    );
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    let timed_out = harness.inspect(&id);
    assert_eq!(timed_out.state(), &JobState::TimedOut);
    assert_eq!(timed_out.finished_at(), Some(TimestampMillis(10)));
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 0);
    assert!(harness
        .job_events(&id)
        .iter()
        .all(|event| event.code() != JobEventCode::Started));
}

#[test]
fn resuming_keeps_unmet_dependency_from_starting() {
    let harness = Harness::new();
    let prerequisite = harness.enqueue(JobRequest::new(harness.handler.clone()).with_constraints(
        JobConstraints::default().with_network_policy(NetworkPolicy::RequireNetwork),
    ));
    let dependent = harness.enqueue(JobRequest::new(harness.handler.clone()).with_dependencies(
        vec![DependencyRef::success(prerequisite.clone())],
        DependencyFailurePolicy::Block,
    ));
    assert_eq!(
        harness
            .scheduler
            .pause(&harness.caller, &dependent)
            .unwrap()
            .state(),
        &JobState::Paused
    );

    assert_eq!(
        harness
            .scheduler
            .resume(&harness.caller, &dependent)
            .unwrap()
            .state(),
        &JobState::Queued
    );
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    assert_eq!(harness.inspect(&prerequisite).state(), &JobState::Queued);
    assert_eq!(
        harness.inspect(&dependent).state(),
        &JobState::WaitingOnDependency
    );
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn cancelling_prerequisite_observes_dependent_failure_policies() {
    let harness = Harness::new();
    let prerequisite = harness.enqueue(JobRequest::new(harness.handler.clone()).with_constraints(
        JobConstraints::default().with_network_policy(NetworkPolicy::RequireNetwork),
    ));
    let blocked = harness.enqueue(JobRequest::new(harness.handler.clone()).with_dependencies(
        vec![DependencyRef::success(prerequisite.clone())],
        DependencyFailurePolicy::Block,
    ));
    let cancelled = harness.enqueue(JobRequest::new(harness.handler.clone()).with_dependencies(
        vec![DependencyRef::success(prerequisite.clone())],
        DependencyFailurePolicy::CancelDependent,
    ));
    let allowed = harness.enqueue(JobRequest::new(harness.handler.clone()).with_dependencies(
        vec![DependencyRef::success(prerequisite.clone())],
        DependencyFailurePolicy::AllowFailure,
    ));

    assert_eq!(
        harness
            .scheduler
            .cancel(&harness.caller, &prerequisite)
            .unwrap()
            .state(),
        &JobState::Cancelled
    );
    let DispatchResult::Completed(completed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("allow-failure dependent should be released after cancellation")
    };
    assert_eq!(completed.id(), &allowed);
    assert_eq!(completed.state(), &JobState::Succeeded);
    assert_eq!(harness.inspect(&prerequisite).state(), &JobState::Cancelled);
    assert_eq!(
        harness.inspect(&blocked).state(),
        &JobState::WaitingOnDependency
    );
    assert_eq!(harness.inspect(&cancelled).state(), &JobState::Cancelled);
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 1);
}

const SAMPLE_WORKER_TIMEOUT: Duration = Duration::from_secs(15);
const SAMPLE_MANAGER_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_FIXTURE_STREAM_BYTES: u64 = 2 * 1024 * 1024;

fn run_host_fixture(test: &str) -> Output {
    run_host_fixture_until(test, SAMPLE_WORKER_TIMEOUT).expect("run isolated Host fixture")
}

fn run_host_fixture_until(test: &str, timeout: Duration) -> io::Result<Output> {
    wait_for_host_fixture(spawn_host_fixture(test)?, timeout, None)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::Interrupted, "Host fixture was cancelled"))
}

fn spawn_host_fixture(test: &str) -> io::Result<Child> {
    Command::new(std::env::current_exe()?)
        .args(["--ignored", "--exact", test, "--nocapture"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}

fn wait_for_host_fixture(
    mut child: Child,
    timeout: Duration,
    cancellation: Option<&CancellationToken>,
) -> io::Result<Option<Output>> {
    let stdout = child.stdout.take().expect("piped worker stdout");
    let stderr = child.stderr.take().expect("piped worker stderr");
    std::thread::scope(|scope| {
        let stdout = scope.spawn(move || read_fixture_stream(stdout));
        let stderr = scope.spawn(move || read_fixture_stream(stderr));
        let deadline = Instant::now() + timeout;
        let status = loop {
            if cancellation.is_some_and(CancellationToken::is_cancelled) {
                break Ok(None);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Host fixture did not exit before its deadline",
                ));
            }
            match child.try_wait() {
                Ok(Some(status)) => break Ok(Some(status)),
                Ok(None) => std::thread::sleep(remaining.min(Duration::from_millis(5))),
                Err(error) => break Err(error),
            }
        };
        if !matches!(status, Ok(Some(_))) {
            let _ = child.kill();
            child.wait()?;
        }
        let Some(status) = status? else {
            return Ok(None);
        };
        Ok(Some(Output {
            status,
            stdout: stdout.join().expect("worker stdout reader did not panic")?,
            stderr: stderr.join().expect("worker stderr reader did not panic")?,
        }))
    })
}

fn read_fixture_stream(mut stream: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stream
        .by_ref()
        .take(MAX_FIXTURE_STREAM_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FIXTURE_STREAM_BYTES {
        // Keep draining so a worker with full pipes can still exit normally.
        io::copy(&mut stream, &mut io::sink())?;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Host fixture exceeded its output capture limit",
        ));
    }
    Ok(bytes)
}

#[test]
#[ignore = "launched by the Host fixture timeout test"]
fn sample_worker_sleeps_before_completion() {
    std::thread::sleep(Duration::from_millis(250));
    println!("sample job: completed");
}

#[test]
fn host_fixture_timeout_rejects_a_worker_that_finishes_too_late() {
    let error = run_host_fixture_until(
        "sample_worker_sleeps_before_completion",
        Duration::from_millis(25),
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}

#[test]
#[ignore = "launched by the Host fixture output test"]
fn sample_worker_reports_large_output() {
    use std::io::Write;

    let output = vec![b'x'; 1024 * 1024];
    io::stdout().write_all(&output).unwrap();
    io::stderr().write_all(&output).unwrap();
}

#[test]
fn host_fixture_drains_both_streams_before_the_worker_exits() {
    let output =
        run_host_fixture_until("sample_worker_reports_large_output", Duration::from_secs(3))
            .expect("worker can complete without waiting for the parent to drain its streams");
    assert!(output.status.success());
    assert!(output.stdout.len() >= 1024 * 1024);
    assert_eq!(output.stderr.len(), 1024 * 1024);
}

#[test]
#[ignore = "launched by the Host fixture output limit test"]
fn sample_worker_reports_oversized_output() {
    use std::io::Write;

    let output = vec![b'x'; 3 * 1024 * 1024];
    io::stdout().write_all(&output).unwrap();
    io::stderr().write_all(b"worker finished writing").unwrap();
}

#[test]
fn host_fixture_rejects_output_over_the_capture_limit() {
    let Err(oversized) = run_host_fixture_until(
        "sample_worker_reports_oversized_output",
        SAMPLE_WORKER_TIMEOUT,
    ) else {
        panic!("oversized worker output must be rejected");
    };
    assert_eq!(oversized.kind(), io::ErrorKind::InvalidData);
}

#[test]
#[ignore = "launched by the Host fixture stderr limit test"]
fn sample_worker_reports_oversized_stderr() {
    use std::io::Write;

    let output = vec![b'e'; (MAX_FIXTURE_STREAM_BYTES + 1) as usize];
    io::stderr().write_all(&output).unwrap();
    println!("sample job: completed");
}

#[test]
fn host_fixture_checks_each_stream_and_accepts_the_exact_limit() {
    let input = vec![b'x'; MAX_FIXTURE_STREAM_BYTES as usize];
    assert_eq!(read_fixture_stream(&input[..]).unwrap(), input);

    let Err(error) = run_host_fixture_until(
        "sample_worker_reports_oversized_stderr",
        SAMPLE_WORKER_TIMEOUT,
    ) else {
        panic!("oversized stderr must be rejected despite the completion on stdout");
    };
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

fn fixture_completed(output: &Output) -> bool {
    output.status.success()
        && String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|line| line == "sample job: completed")
}

struct SampleProcessHandler {
    reference: HandlerRef,
    fixture: &'static str,
    timeout: Duration,
}

impl JobHandler for SampleProcessHandler {
    fn handler_ref(&self) -> HandlerRef {
        self.reference.clone()
    }

    fn supports_pause(&self) -> bool {
        false
    }

    fn execute(&self, _: &mut HandlerContext) -> HandlerOutcome {
        let succeeded = run_host_fixture_until(self.fixture, self.timeout)
            .is_ok_and(|output| fixture_completed(&output));
        if succeeded {
            HandlerOutcome::Succeeded
        } else {
            HandlerOutcome::Failed(JobFailureCode::Permanent)
        }
    }
}

#[test]
#[ignore = "launched by the Host manager acceptance case"]
fn sample_job_worker_process() {
    println!("sample job: completed");
}

#[derive(Clone, Eq, PartialEq)]
struct HostWorkerExecution {
    pid: u32,
    job: JobId,
    attempt: u8,
}

struct HostWorkerSupervisor {
    pending: Mutex<Option<(HostWorkerExecution, Child)>>,
    starts: Arc<AtomicUsize>,
    reaps: Arc<AtomicUsize>,
    started: Option<mpsc::Sender<()>>,
}

impl RegisteredWorkerSupervisor for HostWorkerSupervisor {
    type Registration = &'static str;
    type Execution = HostWorkerExecution;

    fn start(
        &self,
        registration: &Self::Registration,
        job: &JobRecord,
        cancellation: &CancellationToken,
    ) -> Result<Self::Execution, WorkerStartError> {
        let unavailable = || WorkerStartError::NotStarted(JobFailureCode::HandlerUnavailable);
        let mut slot = self.pending.lock().map_err(|_| unavailable())?;
        if slot.is_some() || cancellation.is_cancelled() {
            return Err(unavailable());
        }
        let child = spawn_host_fixture(registration).map_err(|_| unavailable())?;
        let execution = HostWorkerExecution {
            pid: child.id(),
            job: job.id().clone(),
            attempt: job.attempt_count(),
        };
        *slot = Some((execution.clone(), child));
        self.starts.fetch_add(1, Ordering::SeqCst);
        if let Some(started) = &self.started {
            let _ = started.send(());
        }
        Ok(execution)
    }

    fn finish(
        &self,
        execution: &Self::Execution,
        cancellation: &CancellationToken,
    ) -> Result<WorkerCompletion<Self::Execution>, JobFailureCode> {
        let unavailable = JobFailureCode::HandlerUnavailable;
        let mut slot = self.pending.lock().map_err(|_| unavailable)?;
        if !slot.as_ref().is_some_and(|(owned, _)| owned == execution) {
            return Err(unavailable);
        }
        let (owned, child) = slot.take().ok_or(unavailable)?;
        let output = wait_for_host_fixture(child, SAMPLE_WORKER_TIMEOUT, Some(cancellation))
            .map_err(|_| unavailable)?;
        self.reaps.fetch_add(1, Ordering::SeqCst);
        let exit = match output {
            None => WorkerExit::Cancelled,
            Some(output) if fixture_completed(&output) => WorkerExit::Completed,
            Some(_) => WorkerExit::Failed(JobFailureCode::Permanent),
        };
        Ok(WorkerCompletion {
            job: owned.job.clone(),
            attempt: owned.attempt,
            execution: owned,
            exit,
        })
    }
}

fn register_host_worker(
    harness: &Harness,
    fixture: &'static str,
    started: Option<mpsc::Sender<()>>,
) -> (HandlerRef, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let handler = HandlerRef::new(
        OpaqueRef::new("operations").unwrap(),
        OpaqueRef::new("registered-host-worker").unwrap(),
        1,
    )
    .unwrap();
    let starts = Arc::new(AtomicUsize::new(0));
    let reaps = Arc::new(AtomicUsize::new(0));
    let supervisor = HostWorkerSupervisor {
        pending: Mutex::new(None),
        starts: Arc::clone(&starts),
        reaps: Arc::clone(&reaps),
        started,
    };
    harness
        .providers
        .register(Arc::new(RegisteredWorker::new(
            handler.clone(),
            fixture,
            supervisor,
        )))
        .unwrap();
    (handler, starts, reaps)
}

#[test]
fn registered_host_worker_reaps_its_exact_child_and_does_not_replay_after_reopen() {
    let mut harness = Harness::new();
    let (handler, starts, reaps) =
        register_host_worker(&harness, "sample_job_worker_process", None);
    let job = harness.enqueue(JobRequest::new(handler));
    let DispatchResult::Completed(completed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("registered Host child did not settle");
    };
    assert_eq!(completed.id(), &job);
    assert_eq!(completed.attempt_count(), 1);
    assert_eq!(completed.state(), &JobState::Succeeded);

    harness.reopen_scheduler();
    assert_eq!(harness.inspect(&job).state(), &JobState::Succeeded);
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(reaps.load(Ordering::SeqCst), 1);
}

#[test]
fn queued_registered_host_worker_does_not_start_after_authority_is_denied() {
    let mut harness = Harness::new();
    let (handler, starts, reaps) =
        register_host_worker(&harness, "sample_job_worker_process", None);
    let denied = harness.enqueue(JobRequest::new(handler.clone()));
    harness.authority.deny_handler.store(true, Ordering::SeqCst);

    harness.scheduler.dispatch_one().unwrap();
    let denied_state = JobState::Failed(JobFailureCode::PermissionDenied);
    assert_eq!(harness.inspect(&denied).state(), &denied_state);
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    assert_eq!(reaps.load(Ordering::SeqCst), 0);

    harness
        .authority
        .deny_handler
        .store(false, Ordering::SeqCst);
    harness.reopen_scheduler();
    let fresh = harness.enqueue(JobRequest::new(handler));
    let DispatchResult::Completed(completion) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("newly authorized Host worker must complete");
    };
    assert_eq!(completion.id(), &fresh);
    assert_eq!(completion.state(), &JobState::Succeeded);
    assert_eq!(harness.inspect(&denied).state(), &denied_state);
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(reaps.load(Ordering::SeqCst), 1);
}

#[test]
#[ignore = "launched by the registered Host cancellation test"]
fn sample_registered_worker_waits_for_cancellation() {
    std::thread::sleep(SAMPLE_WORKER_TIMEOUT);
}

#[test]
fn cancelling_a_registered_host_worker_reaps_it_before_the_job_settles() {
    let mut harness = Harness::new();
    let (started, entered) = mpsc::channel();
    let (handler, starts, reaps) = register_host_worker(
        &harness,
        "sample_registered_worker_waits_for_cancellation",
        Some(started),
    );
    let job = harness.enqueue(JobRequest::new(handler));
    std::thread::scope(|scope| {
        let runner = scope.spawn(|| harness.scheduler.dispatch_one().unwrap());
        entered.recv_timeout(SAMPLE_WORKER_TIMEOUT).unwrap();
        assert_eq!(reaps.load(Ordering::SeqCst), 0);
        let requested = harness.scheduler.cancel(&harness.caller, &job).unwrap();
        assert_eq!(requested.state(), &JobState::CancelRequested);
        let DispatchResult::Completed(completed) = runner.join().unwrap() else {
            panic!("registered Host child did not settle after cancellation");
        };
        assert_eq!(completed.id(), &job);
        assert_eq!(completed.state(), &JobState::Cancelled);
        assert_eq!(reaps.load(Ordering::SeqCst), 1);
    });
    harness.reopen_scheduler();
    assert_eq!(harness.inspect(&job).state(), &JobState::Cancelled);
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    assert_eq!(starts.load(Ordering::SeqCst), 1);
}

#[test]
#[ignore = "launched by the top-level Host acceptance case"]
fn sample_job_manager_process() {
    run_sample_manager("sample_job_worker_process", JobState::Succeeded);
    println!("sample manager: observed completed job");
}

fn register_sample_worker(harness: &Harness, fixture: &'static str) -> HandlerRef {
    register_sample_worker_with_timeout(harness, fixture, SAMPLE_WORKER_TIMEOUT)
}

fn register_sample_worker_with_timeout(
    harness: &Harness,
    fixture: &'static str,
    timeout: Duration,
) -> HandlerRef {
    let worker = HandlerRef::new(
        OpaqueRef::new("operations").unwrap(),
        OpaqueRef::new("sample-worker").unwrap(),
        1,
    )
    .unwrap();
    harness
        .providers
        .register(Arc::new(SampleProcessHandler {
            reference: worker.clone(),
            fixture,
            timeout,
        }))
        .unwrap();
    worker
}

fn run_sample_manager(fixture: &'static str, expected: JobState) {
    let harness = Harness::new();
    let worker = register_sample_worker(&harness, fixture);
    let id = harness.enqueue(JobRequest::new(worker));
    assert_eq!(harness.inspect(&id).state(), &JobState::Queued);
    let DispatchResult::Completed(completed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("sample job did not settle");
    };
    assert_eq!(completed.id(), &id);
    assert_eq!(completed.state(), &expected);
    assert_eq!(harness.inspect(&id).state(), &expected);
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
}

#[test]
fn host_scheduler_recovers_a_worker_timeout_without_replaying_it() {
    let mut harness = Harness::new();
    let worker = register_sample_worker_with_timeout(
        &harness,
        "sample_worker_sleeps_before_completion",
        Duration::from_millis(25),
    );
    let id = harness.enqueue(JobRequest::new(worker));
    let blocked = harness.enqueue(JobRequest::new(harness.handler.clone()).with_dependencies(
        vec![DependencyRef::success(id.clone())],
        DependencyFailurePolicy::Block,
    ));
    let permitted = harness.enqueue(JobRequest::new(harness.handler.clone()).with_dependencies(
        vec![DependencyRef::success(id.clone())],
        DependencyFailurePolicy::AllowFailure,
    ));

    let DispatchResult::Completed(failed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("the timed-out worker did not settle");
    };
    let expected = JobState::Failed(JobFailureCode::Permanent);
    assert_eq!(failed.id(), &id);
    assert_eq!(failed.state(), &expected);
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 0);

    harness.reopen_scheduler();
    assert_eq!(harness.inspect(&id).state(), &expected);
    assert_eq!(
        harness.inspect(&blocked).state(),
        &JobState::WaitingOnDependency
    );
    let DispatchResult::Completed(completed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("the allow-failure dependent did not run after reopening");
    };
    assert_eq!(completed.id(), &permitted);
    assert_eq!(completed.state(), &JobState::Succeeded);
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    assert_eq!(
        harness
            .job_events(&id)
            .iter()
            .filter(|event| event.code() == JobEventCode::Started)
            .count(),
        1
    );
}

#[test]
fn host_scheduler_reopens_after_an_oversized_worker_and_runs_an_unrelated_job() {
    let mut harness = Harness::new();
    let worker = register_sample_worker(&harness, "sample_worker_reports_oversized_stderr");
    let oversized = harness.enqueue(JobRequest::new(worker));
    let unrelated = harness.enqueue(JobRequest::new(harness.handler.clone()));

    let DispatchResult::Completed(failed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("oversized worker did not settle");
    };
    assert_eq!(failed.id(), &oversized);
    assert_eq!(failed.state(), &JobState::Failed(JobFailureCode::Permanent));

    harness.reopen_scheduler();
    assert_eq!(harness.inspect(&oversized).state(), failed.state());
    assert_eq!(harness.inspect(&unrelated).state(), &JobState::Queued);
    let DispatchResult::Completed(completed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("unrelated job did not run after reopening");
    };
    assert_eq!(completed.id(), &unrelated);
    assert_eq!(completed.state(), &JobState::Succeeded);
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    assert_eq!(
        harness
            .job_events(&oversized)
            .iter()
            .filter(|event| event.code() == JobEventCode::Started)
            .count(),
        1
    );
}

#[test]
fn host_scheduler_accepts_a_delayed_worker_within_its_deadline() {
    run_sample_manager(
        "sample_worker_sleeps_before_completion",
        JobState::Succeeded,
    );
}

#[test]
#[ignore = "launched by the Host manager acceptance case"]
fn sample_job_worker_without_completion() {}

#[test]
fn host_manager_rejects_a_clean_exit_without_completion() {
    run_sample_manager(
        "sample_job_worker_without_completion",
        JobState::Failed(JobFailureCode::Permanent),
    );
}

#[test]
#[ignore = "launched by the Host manager acceptance case"]
fn sample_job_worker_reports_an_intermediate_step() {
    println!("sample job: completed preparation");
}

#[test]
fn host_manager_distinguishes_progress_from_completion() {
    run_sample_manager(
        "sample_job_worker_reports_an_intermediate_step",
        JobState::Failed(JobFailureCode::Permanent),
    );
}

#[test]
#[ignore = "launched by the Host manager acceptance case"]
fn sample_job_worker_fails_after_reporting_completion() {
    println!("sample job: completed");
    panic!("fixture failure during worker shutdown");
}

#[test]
fn host_manager_requires_a_successful_exit_after_completion() {
    let fixture = "sample_job_worker_fails_after_reporting_completion";
    let output = run_host_fixture(fixture);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line == "sample job: completed"));
    run_sample_manager(fixture, JobState::Failed(JobFailureCode::Permanent));
}

#[test]
fn host_manager_starts_a_background_worker_and_observes_completion() {
    // Leave the manager enough time to terminate and reap its own worker.
    let output = run_host_fixture_until("sample_job_manager_process", SAMPLE_MANAGER_TIMEOUT)
        .expect("run isolated Host manager");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line == "sample manager: observed completed job"));
}

#[test]
fn reopened_host_scheduler_runs_a_previously_queued_worker() {
    let mut harness = Harness::new();
    let worker = register_sample_worker(&harness, "sample_job_worker_process");
    let id = harness.enqueue(JobRequest::new(worker));

    harness.reopen_scheduler();
    assert_eq!(harness.inspect(&id).state(), &JobState::Queued);
    let DispatchResult::Completed(completed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("the queued Host worker did not run after reopening");
    };
    assert_eq!(completed.id(), &id);
    assert_eq!(completed.state(), &JobState::Succeeded);

    harness.reopen_scheduler();
    assert_eq!(harness.inspect(&id).state(), &JobState::Succeeded);
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    assert_eq!(
        harness
            .job_events(&id)
            .iter()
            .filter(|event| event.code() == JobEventCode::Started)
            .count(),
        1
    );
}

#[test]
fn reopened_host_scheduler_runs_the_dependent_of_a_completed_worker() {
    let mut harness = Harness::new();
    let worker = register_sample_worker(&harness, "sample_job_worker_process");
    let prerequisite = harness.enqueue(JobRequest::new(worker));
    let dependent = harness.enqueue(JobRequest::new(harness.handler.clone()).with_dependencies(
        vec![DependencyRef::success(prerequisite.clone())],
        DependencyFailurePolicy::Block,
    ));
    assert_eq!(
        harness.inspect(&dependent).state(),
        &JobState::WaitingOnDependency
    );
    let DispatchResult::Completed(first) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("the prerequisite Host worker did not run");
    };
    assert_eq!(first.id(), &prerequisite);
    assert_eq!(first.state(), &JobState::Succeeded);
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 0);

    harness.reopen_scheduler();
    let DispatchResult::Completed(next) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("the dependent did not run after reopening");
    };
    assert_eq!(next.id(), &dependent);
    assert_eq!(next.state(), &JobState::Succeeded);
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
}

#[test]
fn failed_host_worker_follows_dependent_failure_policies() {
    let harness = Harness::new();
    let worker = register_sample_worker(
        &harness,
        "sample_job_worker_fails_after_reporting_completion",
    );
    let prerequisite = harness.enqueue(JobRequest::new(worker));
    let waiting = harness.enqueue(JobRequest::new(harness.handler.clone()).with_dependencies(
        vec![DependencyRef::success(prerequisite.clone())],
        DependencyFailurePolicy::Block,
    ));

    let cancelled = harness.enqueue(JobRequest::new(harness.handler.clone()).with_dependencies(
        vec![DependencyRef::success(prerequisite.clone())],
        DependencyFailurePolicy::CancelDependent,
    ));
    let allowed = harness.enqueue(JobRequest::new(harness.handler.clone()).with_dependencies(
        vec![DependencyRef::success(prerequisite.clone())],
        DependencyFailurePolicy::AllowFailure,
    ));

    let DispatchResult::Completed(failed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("expected the Host worker to report a terminal failure");
    };
    assert_eq!(failed.id(), &prerequisite);
    assert_eq!(failed.state(), &JobState::Failed(JobFailureCode::Permanent));
    let DispatchResult::Completed(released) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("expected the allow-failure dependent to run");
    };
    assert_eq!(released.id(), &allowed);
    assert_eq!(released.state(), &JobState::Succeeded);
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    assert_eq!(
        harness.inspect(&waiting).state(),
        &JobState::WaitingOnDependency
    );
    assert_eq!(harness.inspect(&cancelled).state(), &JobState::Cancelled);
    assert!(harness
        .job_events(&cancelled)
        .iter()
        .all(|event| event.code() != JobEventCode::Started));
    assert_eq!(harness.provider.calls.load(Ordering::SeqCst), 1);
}
