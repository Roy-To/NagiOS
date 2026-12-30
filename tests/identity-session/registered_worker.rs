use std::process::{Child, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use nagi_identity_session::{IdempotencyKey, SessionLeaseRevalidationHandle, UnixMillis};
use nagi_job_scheduler::{
    AuthorizationError, CallerRef, CancellationToken, DispatchResult, HandlerRef, InMemoryJobStore,
    JobAction, JobAuthorization, JobFailureCode, JobId, JobOwner, JobPriority, JobProviderRegistry,
    JobRecord, JobRequest, JobState, ManualClock, NoopJobDiagnosticSink, OpaqueRef,
    OwnerProfileRef, PrincipalRef, RegisteredWorker, RegisteredWorkerSupervisor, Scheduler,
    SchedulerConfig, WorkerCompletion, WorkerExit, WorkerStartError,
};

use super::{metadata, new_service, recover, SharedStore, TestCaller, TestCleaner};

struct FixedOwner {
    caller: CallerRef,
    owner: JobOwner,
}

impl FixedOwner {
    fn check_owner(&self, owner: &JobOwner) -> Result<(), AuthorizationError> {
        if owner != &self.owner {
            return Err(AuthorizationError::denied());
        }
        Ok(())
    }
}

impl JobAuthorization for FixedOwner {
    fn owner_for(&self, caller: &CallerRef) -> Result<JobOwner, AuthorizationError> {
        if caller != &self.caller {
            return Err(AuthorizationError::denied());
        }
        Ok(self.owner.clone())
    }

    fn authorize_user(
        &self,
        caller: &CallerRef,
        owner: &JobOwner,
        _: JobAction,
        _: Option<&JobId>,
    ) -> Result<(), AuthorizationError> {
        self.owner_for(caller)?;
        self.check_owner(owner)
    }

    fn authorize_priority(
        &self,
        caller: &CallerRef,
        owner: &JobOwner,
        _: &HandlerRef,
        priority: JobPriority,
    ) -> Result<(), AuthorizationError> {
        if priority != JobPriority::Normal {
            return Err(AuthorizationError::denied());
        }
        self.authorize_user(caller, owner, JobAction::Enqueue, None)
    }

    fn authorize_handler(
        &self,
        owner: &JobOwner,
        _: &HandlerRef,
    ) -> Result<(), AuthorizationError> {
        self.check_owner(owner)
    }
}

fn worker_ref(name: &str) -> HandlerRef {
    HandlerRef::new(
        OpaqueRef::new("c1-host").unwrap(),
        OpaqueRef::new(name).unwrap(),
        1,
    )
    .unwrap()
}

#[derive(Default)]
struct Counts {
    denied: AtomicUsize,
    started: AtomicUsize,
    reaped: AtomicUsize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Execution {
    pid: u32,
    job: JobId,
    attempt: u8,
}

// This Host supervisor only runs a fixed test child. The real C1 lease comes
// from registration. Scheduler owner metadata deliberately stays the same
// when the Profile opens again.
struct HostSupervisor {
    child: Mutex<Option<(Execution, Child)>>,
    counts: Arc<Counts>,
}

impl RegisteredWorkerSupervisor for HostSupervisor {
    type Registration = SessionLeaseRevalidationHandle;
    type Execution = Execution;

    fn start(
        &self,
        registration: &Self::Registration,
        job: &JobRecord,
        _: &CancellationToken,
    ) -> Result<Execution, WorkerStartError> {
        registration
            .with_live_session_effect(|| {
                let mut running = self.child.lock().unwrap();
                assert!(running.is_none());
                let child = Command::new("/usr/bin/true")
                    .spawn()
                    .expect("start the fixed test child");
                let execution = Execution {
                    pid: child.id(),
                    job: job.id().clone(),
                    attempt: job.attempt_count(),
                };
                *running = Some((execution.clone(), child));
                self.counts.started.fetch_add(1, Ordering::SeqCst);
                execution
            })
            .map_err(|_| {
                self.counts.denied.fetch_add(1, Ordering::SeqCst);
                WorkerStartError::NotStarted(JobFailureCode::PermissionDenied)
            })
    }

    fn finish(
        &self,
        execution: &Execution,
        _: &CancellationToken,
    ) -> Result<WorkerCompletion<Execution>, JobFailureCode> {
        let mut running = self.child.lock().unwrap();
        let (reserved, child) = running.as_mut().expect("one reserved child");
        assert_eq!(reserved, execution);
        assert_eq!(child.id(), execution.pid);
        let exit = child.wait().expect("reap the reserved child");
        *running = None;
        self.counts.reaped.fetch_add(1, Ordering::SeqCst);
        Ok(WorkerCompletion {
            execution: execution.clone(),
            job: execution.job.clone(),
            attempt: execution.attempt,
            exit: if exit.success() {
                WorkerExit::Completed
            } else {
                WorkerExit::Failed(JobFailureCode::Permanent)
            },
        })
    }
}

fn register(
    providers: &JobProviderRegistry,
    name: &str,
    registration: SessionLeaseRevalidationHandle,
) -> (HandlerRef, Arc<Counts>) {
    let handler = worker_ref(name);
    let counts = Arc::new(Counts::default());
    let supervisor = HostSupervisor {
        child: Mutex::new(None),
        counts: counts.clone(),
    };
    providers
        .register(Arc::new(RegisteredWorker::new(
            handler.clone(),
            registration,
            supervisor,
        )))
        .unwrap();
    (handler, counts)
}

#[test]
fn queued_worker_keeps_its_registration_session_across_same_profile_relogin() {
    check_queued_worker_after_session_ends(None);
}

#[test]
fn queued_worker_cannot_start_at_its_registration_session_expiry() {
    check_queued_worker_after_session_ends(Some(UnixMillis::new(200)));
}

fn check_queued_worker_after_session_ends(expiry: Option<UnixMillis>) {
    let (mut identity, clock) = new_service(SharedStore::default(), TestCleaner::default());
    let identity_caller = TestCaller::new("registered-worker-gate");
    recover(&mut identity, &identity_caller);
    let (user, profile) = identity
        .create_local_user(&identity_caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    let first = identity
        .login_local(
            &identity_caller,
            user,
            profile.clone(),
            expiry,
            IdempotencyKey::new("registered-worker-first").unwrap(),
        )
        .unwrap();
    let first_handle = identity
        .interactive_session(&identity_caller)
        .unwrap()
        .revalidation_handle()
        .unwrap();
    let first_generation = first_handle.generation();

    let principal = PrincipalRef::new("synthetic.owner").unwrap();
    let owner_profile = Some(OwnerProfileRef::new(profile.as_str()).unwrap());
    let caller = CallerRef::from_authenticated_adapter(principal.clone(), owner_profile.clone());
    let owner = JobOwner::from_authenticated_adapter(principal, owner_profile);
    let providers = Arc::new(JobProviderRegistry::new());
    let scheduler = Scheduler::new(
        Arc::new(InMemoryJobStore::new()),
        Arc::new(ManualClock::default()),
        Arc::new(FixedOwner {
            caller: caller.clone(),
            owner,
        }),
        Arc::new(NoopJobDiagnosticSink),
        providers.clone(),
        SchedulerConfig::new(1, 1, 8).unwrap(),
    )
    .unwrap();
    let (old_handler, old_counts) = register(&providers, "first", first_handle);
    let old = scheduler
        .enqueue(&caller, JobRequest::new(old_handler))
        .unwrap()
        .record;

    if let Some(expiry) = expiry {
        clock.set(expiry.get());
        scheduler.dispatch_one().unwrap();
        assert_eq!(old_counts.denied.load(Ordering::SeqCst), 1);
        assert_eq!(old_counts.started.load(Ordering::SeqCst), 0);
    } else {
        identity.end_session(&identity_caller, &first).unwrap();
    }
    identity
        .login_local(
            &identity_caller,
            user,
            profile,
            None,
            IdempotencyKey::new("registered-worker-second").unwrap(),
        )
        .unwrap();
    let second_handle = identity
        .interactive_session(&identity_caller)
        .unwrap()
        .revalidation_handle()
        .unwrap();
    assert_ne!(second_handle.generation(), first_generation);
    let (new_handler, new_counts) = register(&providers, "second", second_handle);
    let new = scheduler
        .enqueue(&caller, JobRequest::new(new_handler))
        .unwrap()
        .record;
    assert_eq!(old.owner(), new.owner());

    if expiry.is_none() {
        scheduler.dispatch_one().unwrap();
    }
    scheduler.dispatch_one().unwrap();
    let old = scheduler.inspect(&caller, old.id()).unwrap();
    let new = scheduler.inspect(&caller, new.id()).unwrap();
    // The scheduler normalizes an exhausted provider attempt to Permanent.
    // The supervisor counter identifies the lease denial before any spawn.
    assert_eq!(old.state(), &JobState::Failed(JobFailureCode::Permanent));
    assert_eq!(old_counts.denied.load(Ordering::SeqCst), 1);
    assert_eq!(new_counts.denied.load(Ordering::SeqCst), 0);
    assert_eq!(new.state(), &JobState::Succeeded);
    assert_eq!(old.attempt_count(), 1);
    assert_eq!(new.attempt_count(), 1);
    assert_eq!(old_counts.started.load(Ordering::SeqCst), 0);
    assert_eq!(old_counts.reaped.load(Ordering::SeqCst), 0);
    assert_eq!(new_counts.started.load(Ordering::SeqCst), 1);
    assert_eq!(new_counts.reaped.load(Ordering::SeqCst), 1);
    assert_eq!(scheduler.dispatch_one().unwrap(), DispatchResult::Idle);
}
