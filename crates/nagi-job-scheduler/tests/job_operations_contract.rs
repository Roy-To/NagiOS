//! Public-API acceptance for starting, cancelling, and resuming jobs.
//!
//! Every provider and authorization decision is a deterministic host fake.
use nagi_job_scheduler::*;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;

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
        let scheduler = Scheduler::new(
            Arc::new(InMemoryJobStore::new()),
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
            clock,
            authority,
            events,
            provider,
            providers,
            caller,
            handler,
        }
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

fn run_host_fixture(test: &str) -> std::process::Output {
    std::process::Command::new(std::env::current_exe().expect("Host acceptance executable"))
        .args(["--ignored", "--exact", test, "--nocapture"])
        .output()
        .expect("run isolated Host fixture")
}

struct SampleProcessHandler {
    reference: HandlerRef,
}

impl JobHandler for SampleProcessHandler {
    fn handler_ref(&self) -> HandlerRef {
        self.reference.clone()
    }

    fn supports_pause(&self) -> bool {
        false
    }

    fn execute(&self, _: &mut HandlerContext) -> HandlerOutcome {
        let output = run_host_fixture("sample_job_worker_process");
        if output.status.success()
            && String::from_utf8_lossy(&output.stdout).contains("sample job: completed")
        {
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

#[test]
#[ignore = "launched by the top-level Host acceptance case"]
fn sample_job_manager_process() {
    let harness = Harness::new();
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
        }))
        .unwrap();
    let id = harness.enqueue(JobRequest::new(worker));
    assert_eq!(harness.inspect(&id).state(), &JobState::Queued);
    let DispatchResult::Completed(completed) = harness.scheduler.dispatch_one().unwrap() else {
        panic!("sample job did not settle");
    };
    assert_eq!(completed.id(), &id);
    assert_eq!(completed.state(), &JobState::Succeeded);
    assert_eq!(harness.inspect(&id).state(), &JobState::Succeeded);
    assert_eq!(
        harness.scheduler.dispatch_one().unwrap(),
        DispatchResult::Idle
    );
    println!("sample manager: observed completed job");
}

#[test]
fn host_manager_starts_a_background_worker_and_observes_completion() {
    let output = run_host_fixture("sample_job_manager_process");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("sample manager: observed completed job")
    );
}
