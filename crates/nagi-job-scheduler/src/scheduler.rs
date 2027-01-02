use std::collections::{HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crate::authorization::{
    AuthorizationError, AuthorizationErrorCode, CallerRef, JobAction, JobAuthorization,
};
use crate::diagnostics::{
    JobDiagnosticDetails, JobDiagnosticEvent, JobDiagnosticSink, JobEventCode, JobEventReason,
    ProgressError, ProgressSummary, MAX_RECORDED_JOB_EVENTS,
};
use crate::model::{
    CheckpointRef, ConstraintError, DependencyFailurePolicy, DurationMillis, ExecutionCondition,
    HandlerRef, JobFailureCode, JobId, JobPriority, JobRecord, JobRequest, JobState, NetworkPolicy,
    RecoveryPolicy, RetryTerminalAction, StopReason, TimestampMillis,
};
use crate::store::{DedupeScope, InMemoryJobStore, InsertOutcome, JobStore, JobStoreError};

const DEFAULT_DEDUPE_WINDOW_MS: u64 = 86_400_000;
const DEFAULT_AGING_INTERVAL_MS: u64 = 5_000;
const DEFAULT_PROGRESS_INTERVAL_MS: u64 = 250;
const MAX_CONCURRENCY: usize = 256;
const MAX_QUEUE_CAPACITY: usize = 65_536;
const MAX_RECORD_CAPACITY: usize = 262_144;
const MAX_RECORD_CAS_RETRIES: usize = 8;

pub trait Clock: Send + Sync {
    fn now(&self) -> TimestampMillis;
}

/// Unavailable time is never replaced with a fabricated timestamp.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClockUnavailable;

/// Private-candidate fallible seam; no runtime/guest adapter is activated here.
pub trait FallibleClock: Send + Sync {
    fn try_now(&self) -> Result<TimestampMillis, ClockUnavailable>;
}

#[derive(Clone)]
enum SchedulerClock {
    Legacy(Arc<dyn Clock>),
    Fallible {
        source: Arc<dyn FallibleClock>,
        failed: Arc<AtomicBool>,
    },
}
impl SchedulerClock {
    fn ensure_available(&self) -> Result<(), ClockUnavailable> {
        match self {
            Self::Fallible { failed, .. } if failed.load(Ordering::SeqCst) => Err(ClockUnavailable),
            _ => Ok(()),
        }
    }
    fn try_now(&self) -> Result<TimestampMillis, ClockUnavailable> {
        self.ensure_available()?;
        match self {
            Self::Legacy(source) => Ok(source.now()),
            Self::Fallible { source, failed } => {
                let sample = source.try_now();
                if sample.is_err() {
                    failed.store(true, Ordering::SeqCst);
                }
                self.ensure_available()?;
                sample
            }
        }
    }
}

/// Monotonic virtual clock for host tests. It performs no host time reads.
#[derive(Clone, Default)]
pub struct ManualClock {
    now: Arc<AtomicU64>,
}

impl ManualClock {
    pub fn new(initial: TimestampMillis) -> Self {
        Self {
            now: Arc::new(AtomicU64::new(initial.0)),
        }
    }

    pub fn advance(&self, duration: DurationMillis) -> TimestampMillis {
        let next = self
            .now
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                Some(current.saturating_add(duration.0))
            })
            .unwrap_or_else(|current| current);
        TimestampMillis(next.saturating_add(duration.0))
    }

    pub fn set(&self, now: TimestampMillis) -> Result<(), SchedulerError> {
        let mut current = self.now.load(Ordering::SeqCst);
        loop {
            if now.0 < current {
                return Err(SchedulerError::ClockWentBackwards);
            }
            match self
                .now
                .compare_exchange(current, now.0, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return Ok(()),
                Err(actual) => current = actual,
            }
        }
    }
}

impl Clock for ManualClock {
    fn now(&self) -> TimestampMillis {
        TimestampMillis(self.now.load(Ordering::SeqCst))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SystemConditions {
    pub network: NetworkConditions,
    pub system_idle: bool,
    pub external_power: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NetworkConditions {
    pub available: bool,
    pub unmetered: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchedulerConfig {
    global_concurrency: usize,
    per_owner_concurrency: usize,
    queue_capacity: usize,
    record_capacity: usize,
    dedupe_window: DurationMillis,
    priority_aging_interval: DurationMillis,
    progress_interval: DurationMillis,
}

impl SchedulerConfig {
    pub fn new(
        global_concurrency: usize,
        per_owner_concurrency: usize,
        queue_capacity: usize,
    ) -> Result<Self, SchedulerConfigError> {
        if global_concurrency == 0
            || per_owner_concurrency == 0
            || queue_capacity == 0
            || per_owner_concurrency > global_concurrency
            || global_concurrency > MAX_CONCURRENCY
            || queue_capacity > MAX_QUEUE_CAPACITY
        {
            return Err(SchedulerConfigError::InvalidLimits);
        }
        Ok(Self {
            global_concurrency,
            per_owner_concurrency,
            queue_capacity,
            record_capacity: queue_capacity
                .saturating_mul(16)
                .max(queue_capacity)
                .min(MAX_RECORD_CAPACITY),
            dedupe_window: DurationMillis(DEFAULT_DEDUPE_WINDOW_MS),
            priority_aging_interval: DurationMillis(DEFAULT_AGING_INTERVAL_MS),
            progress_interval: DurationMillis(DEFAULT_PROGRESS_INTERVAL_MS),
        })
    }

    pub fn with_dedupe_window(mut self, duration: DurationMillis) -> Self {
        self.dedupe_window = duration;
        self
    }

    pub fn with_record_capacity(mut self, capacity: usize) -> Result<Self, SchedulerConfigError> {
        if capacity < self.queue_capacity || capacity > MAX_RECORD_CAPACITY {
            return Err(SchedulerConfigError::InvalidLimits);
        }
        self.record_capacity = capacity;
        Ok(self)
    }

    pub fn with_priority_aging_interval(mut self, duration: DurationMillis) -> Self {
        self.priority_aging_interval = DurationMillis(duration.0.max(1));
        self
    }

    pub fn with_progress_interval(mut self, duration: DurationMillis) -> Self {
        self.progress_interval = DurationMillis(duration.0.max(1));
        self
    }

    pub const fn global_concurrency(&self) -> usize {
        self.global_concurrency
    }

    pub const fn per_owner_concurrency(&self) -> usize {
        self.per_owner_concurrency
    }

    pub const fn queue_capacity(&self) -> usize {
        self.queue_capacity
    }

    pub const fn record_capacity(&self) -> usize {
        self.record_capacity
    }
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self::new(4, 1, 256).expect("static scheduler defaults are valid")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SchedulerConfigError {
    InvalidLimits,
    ZeroDedupeWindow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SchedulerError {
    InvalidRequest(ConstraintError),
    Authorization(AuthorizationError),
    Store(JobStoreError),
    DeadlineAlreadyPassed,
    UnknownDependency,
    DependencyCycle,
    QueueFull,
    DuplicateJobId,
    NotFound,
    InvalidTransition,
    UnsupportedPause,
    MissingHandler,
    HandlerAlreadyRegistered,
    ClockWentBackwards,
    ClockUnavailable,
    HandlerRegistryPoisoned,
    RuntimeStatePoisoned,
    InvalidDedupeWindow,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DispatchResult {
    Idle,
    /// This dispatch applied this attempt's outcome to the record. It does not
    /// imply success; inspect the state, which may be RetryWait or Paused.
    Completed(Box<JobRecord>),
    /// This attempt's late outcome was ignored because the record now belongs
    /// to another attempt or was already settled. `record` is the current
    /// snapshot and `attempt` is the stale execution's attempt number.
    /// Callers with exhaustive matches must handle this variant.
    Superseded {
        record: Box<JobRecord>,
        attempt: u8,
    },
}

struct CompletionResult {
    record: JobRecord,
    applied: bool,
}

impl CompletionResult {
    fn into_dispatch_result(self, attempt: u8) -> DispatchResult {
        if self.applied {
            DispatchResult::Completed(Box::new(self.record))
        } else {
            DispatchResult::Superseded {
                record: Box::new(self.record),
                attempt,
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HandlerOutcome {
    Succeeded,
    Failed(JobFailureCode),
    /// The handler cannot establish whether an externally visible effect
    /// committed. This settles the attempt as `RecoveryRequired` without
    /// applying `RetryPolicy`. Providers that may return it for external
    /// effects must declare `NonIdempotent` recovery so a failed completion
    /// write remains fenced when startup only sees the earlier `Running` row.
    OutcomeUnknown(JobFailureCode),
    Cancelled,
    Paused(Option<CheckpointRef>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CancellationReason {
    Requested,
    TimedOut,
    ClockUnavailable,
}

#[derive(Clone)]
pub struct CancellationToken {
    control: Arc<RunControl>,
}

impl CancellationToken {
    pub fn is_cancelled(&self) -> bool {
        self.reason().is_some()
    }

    pub fn reason(&self) -> Option<CancellationReason> {
        self.control.reason()
    }

    pub fn child_token(&self) -> Self {
        Self {
            control: Arc::new(RunControl::child(self.control.clone())),
        }
    }

    fn requested(control: Arc<RunControl>) -> Self {
        Self { control }
    }
}

impl TryFrom<u8> for CancellationReason {
    type Error = ();

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Requested),
            2 => Ok(Self::TimedOut),
            3 => Ok(Self::ClockUnavailable),
            _ => Err(()),
        }
    }
}

struct RunControl {
    stop: AtomicU8,
    pause: AtomicU8,
    parent: Option<Arc<RunControl>>,
    last_progress: Mutex<Option<TimestampMillis>>,
}

impl Default for RunControl {
    fn default() -> Self {
        Self {
            stop: AtomicU8::new(0),
            pause: AtomicU8::new(0),
            parent: None,
            last_progress: Mutex::new(None),
        }
    }
}

impl RunControl {
    fn child(parent: Arc<Self>) -> Self {
        Self {
            parent: Some(parent),
            ..Self::default()
        }
    }

    fn reason(&self) -> Option<CancellationReason> {
        self.stop
            .load(Ordering::SeqCst)
            .try_into()
            .ok()
            .or_else(|| self.parent.as_ref().and_then(|parent| parent.reason()))
    }

    fn request_cancel(&self) {
        let _ = self
            .stop
            .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn request_timeout(&self) {
        let _ = self
            .stop
            .compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn request_clock_unavailable(&self) {
        let _ = self
            .stop
            .compare_exchange(0, 3, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn request_pause(&self) {
        self.pause.store(1, Ordering::SeqCst);
    }
}

pub struct HandlerContext {
    record: JobRecord,
    cancellation: CancellationToken,
    control: Arc<RunControl>,
    progress: Box<dyn FnMut(ProgressSummary) -> Result<(), ProgressError> + Send>,
    checkpoint: Box<dyn FnMut(CheckpointRef) -> Result<(), ProgressError> + Send>,
}

impl HandlerContext {
    pub fn record(&self) -> &JobRecord {
        &self.record
    }

    pub fn cancellation_token(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    pub fn cancellation_reason(&self) -> Option<CancellationReason> {
        self.cancellation.reason()
    }

    pub fn pause_requested(&self) -> bool {
        self.control.pause.load(Ordering::SeqCst) != 0
    }

    pub fn report_progress(&mut self, summary: ProgressSummary) -> Result<(), ProgressError> {
        (self.progress)(summary)
    }

    /// Persists only an opaque provider-owned checkpoint reference. The
    /// provider remains responsible for validating and authorizing its data.
    pub fn publish_checkpoint(&mut self, checkpoint: CheckpointRef) -> Result<(), ProgressError> {
        (self.checkpoint)(checkpoint)
    }
}

pub trait JobHandler: Send + Sync {
    fn handler_ref(&self) -> HandlerRef;

    fn recovery_policy(&self, _record: &JobRecord) -> RecoveryPolicy {
        RecoveryPolicy::NonIdempotent
    }

    fn verify_checkpoint(&self, _checkpoint: &CheckpointRef) -> bool {
        false
    }

    fn supports_pause(&self) -> bool {
        false
    }

    fn execute(&self, context: &mut HandlerContext) -> HandlerOutcome;
}

#[derive(Default)]
pub struct JobProviderRegistry {
    providers: RwLock<HashMap<HandlerRef, Arc<dyn JobHandler>>>,
}

impl JobProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, provider: Arc<dyn JobHandler>) -> Result<(), SchedulerError> {
        let reference = provider.handler_ref();
        let mut providers = self
            .providers
            .write()
            .map_err(|_| SchedulerError::HandlerRegistryPoisoned)?;
        if providers.contains_key(&reference) {
            return Err(SchedulerError::HandlerAlreadyRegistered);
        }
        providers.insert(reference, provider);
        Ok(())
    }

    fn get(&self, reference: &HandlerRef) -> Result<Option<Arc<dyn JobHandler>>, SchedulerError> {
        self.providers
            .read()
            .map(|providers| providers.get(reference).cloned())
            .map_err(|_| SchedulerError::HandlerRegistryPoisoned)
    }
}

#[derive(Clone)]
pub struct Scheduler {
    store: Arc<dyn JobStore>,
    clock: SchedulerClock,
    authorization: Arc<dyn JobAuthorization>,
    diagnostics: Arc<dyn JobDiagnosticSink>,
    providers: Arc<JobProviderRegistry>,
    config: SchedulerConfig,
    conditions: Arc<Mutex<SystemConditions>>,
    runtime: Arc<Mutex<RuntimeState>>,
    id_sequence: Arc<AtomicU64>,
    dispatch_lock: Arc<Mutex<()>>,
    // Keep the marker revision so a stale retry cannot clear a newer marker
    // committed by another dispatch of the same job.
    authorization_unavailable_ids: Arc<Mutex<Option<HashMap<JobId, u64>>>>,
    diagnostic_dispatch: Arc<DiagnosticDispatchQueue>,
}

#[derive(Default)]
struct DiagnosticDispatchState {
    pending: VecDeque<JobDiagnosticEvent>,
    draining: bool,
}

#[derive(Default)]
struct DiagnosticDispatchQueue {
    state: Mutex<DiagnosticDispatchState>,
}

struct DiagnosticDrainReset<'a> {
    queue: &'a DiagnosticDispatchQueue,
    armed: bool,
}

impl Drop for DiagnosticDrainReset<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.queue
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .draining = false;
        }
    }
}

#[derive(Default)]
struct RuntimeState {
    active: HashMap<JobId, Arc<RunControl>>,
    retained_clock: HashMap<(JobId, u8), RetainedClockOutcome>,
}

/// Readonly process-memory evidence, not a committed result or retry permission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetainedClockOutcome {
    claimed: JobRecord,
    outcome: Option<HandlerOutcome>,
    handler_executed: bool,
}
impl RetainedClockOutcome {
    pub fn claimed(&self) -> &JobRecord {
        &self.claimed
    }
    pub fn outcome(&self) -> Option<&HandlerOutcome> {
        self.outcome.as_ref()
    }
    pub fn handler_executed(&self) -> bool {
        self.handler_executed
    }
}

struct ActiveRunGuard<'a> {
    scheduler: &'a Scheduler,
    id: JobId,
    control: Arc<RunControl>,
}

impl Drop for ActiveRunGuard<'_> {
    fn drop(&mut self) {
        self.scheduler.remove_active(&self.id, &self.control);
    }
}

impl Scheduler {
    pub fn new(
        store: Arc<dyn JobStore>,
        clock: Arc<dyn Clock>,
        authorization: Arc<dyn JobAuthorization>,
        diagnostics: Arc<dyn JobDiagnosticSink>,
        providers: Arc<JobProviderRegistry>,
        config: SchedulerConfig,
    ) -> Result<Self, SchedulerConfigError> {
        Self::with_clock_source(
            store,
            SchedulerClock::Legacy(clock),
            authorization,
            diagnostics,
            providers,
            config,
        )
    }

    /// Host-only private candidate. No restart clock-domain or authority proof.
    /// An observed clock failure permanently fences this scheduler and clones.
    pub fn new_with_fallible_clock(
        store: Arc<dyn JobStore>,
        clock: Arc<dyn FallibleClock>,
        authorization: Arc<dyn JobAuthorization>,
        diagnostics: Arc<dyn JobDiagnosticSink>,
        providers: Arc<JobProviderRegistry>,
        config: SchedulerConfig,
    ) -> Result<Self, SchedulerConfigError> {
        Self::with_clock_source(
            store,
            SchedulerClock::Fallible {
                source: clock,
                failed: Arc::new(AtomicBool::new(false)),
            },
            authorization,
            diagnostics,
            providers,
            config,
        )
    }

    fn with_clock_source(
        store: Arc<dyn JobStore>,
        clock: SchedulerClock,
        authorization: Arc<dyn JobAuthorization>,
        diagnostics: Arc<dyn JobDiagnosticSink>,
        providers: Arc<JobProviderRegistry>,
        config: SchedulerConfig,
    ) -> Result<Self, SchedulerConfigError> {
        if config.dedupe_window.0 == 0 {
            return Err(SchedulerConfigError::ZeroDedupeWindow);
        }
        Ok(Self {
            store,
            clock,
            authorization,
            diagnostics,
            providers,
            config,
            conditions: Arc::new(Mutex::new(SystemConditions::default())),
            runtime: Arc::new(Mutex::new(RuntimeState::default())),
            id_sequence: Arc::new(AtomicU64::new(1)),
            dispatch_lock: Arc::new(Mutex::new(())),
            authorization_unavailable_ids: Arc::new(Mutex::new(None)),
            diagnostic_dispatch: Arc::new(DiagnosticDispatchQueue::default()),
        })
    }

    #[cfg(test)]
    pub(crate) fn set_id_sequence_for_test(&self, next_sequence: u64) {
        self.id_sequence.store(next_sequence, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn has_active_control_for_test(&self, id: &JobId) -> bool {
        self.runtime
            .lock()
            .map(|runtime| runtime.active.contains_key(id))
            .unwrap_or(false)
    }

    fn ensure_clock_available(&self) -> Result<(), SchedulerError> {
        self.clock.ensure_available().map_err(|_| {
            self.signal_active_clock_unavailable();
            SchedulerError::ClockUnavailable
        })
    }

    fn sample_time(&self) -> Result<TimestampMillis, SchedulerError> {
        self.clock.try_now().map_err(|_| {
            self.signal_active_clock_unavailable();
            SchedulerError::ClockUnavailable
        })
    }

    fn signal_active_clock_unavailable(&self) {
        if let Ok(runtime) = self.runtime.lock() {
            for control in runtime.active.values() {
                control.request_clock_unavailable();
            }
        }
    }

    pub fn retained_clock_outcomes(&self) -> Result<Vec<RetainedClockOutcome>, SchedulerError> {
        let runtime = self
            .runtime
            .lock()
            .map_err(|_| SchedulerError::RuntimeStatePoisoned)?;
        let mut values: Vec<_> = runtime.retained_clock.values().cloned().collect();
        values.sort_by(|a, b| {
            a.claimed
                .id()
                .as_str()
                .cmp(b.claimed.id().as_str())
                .then(a.claimed.attempt_count().cmp(&b.claimed.attempt_count()))
        });
        Ok(values)
    }

    fn retain_clock_outcome(
        &self,
        claimed: JobRecord,
        outcome: Option<HandlerOutcome>,
        handler_executed: bool,
    ) -> Result<(), SchedulerError> {
        self.runtime
            .lock()
            .map_err(|_| SchedulerError::RuntimeStatePoisoned)?
            .retained_clock
            .entry((claimed.id().clone(), claimed.attempt_count()))
            .or_insert(RetainedClockOutcome {
                claimed,
                outcome,
                handler_executed,
            });
        Ok(())
    }

    fn complete_with_clock_retention(
        &self,
        claimed: JobRecord,
        outcome: HandlerOutcome,
        control: &Arc<RunControl>,
        handler_executed: bool,
    ) -> Result<CompletionResult, SchedulerError> {
        self.complete_with_clock_retention_mode(claimed, outcome, control, handler_executed, false)
    }

    fn complete_authorization_denied_with_clock_retention(
        &self,
        claimed: JobRecord,
        control: &Arc<RunControl>,
        handler_executed: bool,
    ) -> Result<CompletionResult, SchedulerError> {
        self.complete_with_clock_retention_mode(
            claimed,
            HandlerOutcome::Failed(JobFailureCode::PermissionDenied),
            control,
            handler_executed,
            true,
        )
    }

    fn complete_with_clock_retention_mode(
        &self,
        claimed: JobRecord,
        outcome: HandlerOutcome,
        control: &Arc<RunControl>,
        handler_executed: bool,
        preserve_authorization_denial: bool,
    ) -> Result<CompletionResult, SchedulerError> {
        let result = self.complete(
            claimed.clone(),
            outcome.clone(),
            control,
            preserve_authorization_denial,
        );
        if matches!(result, Err(SchedulerError::ClockUnavailable)) {
            self.retain_clock_outcome(claimed, Some(outcome), handler_executed)?;
        }
        result
    }

    pub fn host_reference(
        clock: Arc<dyn Clock>,
        authorization: Arc<dyn JobAuthorization>,
        diagnostics: Arc<dyn JobDiagnosticSink>,
        providers: Arc<JobProviderRegistry>,
        config: SchedulerConfig,
    ) -> Result<(Self, Arc<InMemoryJobStore>), SchedulerConfigError> {
        let store = Arc::new(InMemoryJobStore::new());
        let scheduler = Self::new(
            store.clone(),
            clock,
            authorization,
            diagnostics,
            providers,
            config,
        )?;
        Ok((scheduler, store))
    }

    pub fn set_conditions(&self, conditions: SystemConditions) -> Result<(), SchedulerError> {
        *self
            .conditions
            .lock()
            .map_err(|_| SchedulerError::RuntimeStatePoisoned)? = conditions;
        Ok(())
    }

    pub fn enqueue(
        &self,
        caller: &CallerRef,
        request: JobRequest,
    ) -> Result<EnqueueResult, SchedulerError> {
        request.validate().map_err(SchedulerError::InvalidRequest)?;
        let now = self.sample_time()?;
        if request
            .constraints()
            .deadline()
            .is_some_and(|deadline| deadline <= now)
        {
            self.emit_event(JobDiagnosticEvent::new(
                now,
                JobEventCode::EnqueueRejected,
                JobDiagnosticDetails {
                    handler: Some(request.handler().clone()),
                    reason: Some(JobEventReason::DeadlineExceeded),
                    ..JobDiagnosticDetails::default()
                },
            ));
            return Err(SchedulerError::DeadlineAlreadyPassed);
        }

        let owner = self
            .authorization
            .owner_for(caller)
            .map_err(SchedulerError::Authorization)?;
        self.authorization
            .authorize_user(caller, &owner, JobAction::Enqueue, None)
            .map_err(SchedulerError::Authorization)?;
        self.authorization
            .authorize_priority(caller, &owner, request.handler(), request.priority())
            .map_err(SchedulerError::Authorization)?;

        let current = self.store.list().map_err(SchedulerError::Store)?;
        for dependency in request.dependencies() {
            if current
                .iter()
                .all(|record| record.id() != dependency.prerequisite())
            {
                return Err(SchedulerError::UnknownDependency);
            }
        }

        // The sequence is process-local and restarts from one after rebuilding
        // the Scheduler. Skip IDs already present in the store before checking
        // the dependency graph so a persisted ID is not mistaken for a cycle.
        let mut available_id = None;
        for _ in 0..=current.len() {
            let sequence = self.id_sequence.fetch_add(1, Ordering::SeqCst);
            let candidate = JobId::new(format!("job-{sequence:016x}"))
                .map_err(SchedulerError::InvalidRequest)?;
            if current.iter().all(|record| record.id() != &candidate) {
                available_id = Some(candidate);
                break;
            }
        }
        let id = available_id.ok_or(SchedulerError::DuplicateJobId)?;
        let record = JobRecord::new(id, owner.clone(), request.clone(), now);
        let mut graph = current;
        graph.push(record.clone());
        if has_dependency_cycle(&graph) {
            return Err(SchedulerError::DependencyCycle);
        }

        let dedupe = request.idempotency_key().cloned().map(|key| {
            (
                DedupeScope::new(&owner, request.handler(), key),
                now.saturating_add(self.config.dedupe_window),
            )
        });
        match self.store.insert(
            record,
            dedupe,
            now,
            self.config.queue_capacity,
            self.config.record_capacity,
        ) {
            Ok(InsertOutcome::Inserted(record)) => {
                self.emit_for_record(now, JobEventCode::EnqueueAccepted, &record, None);
                Ok(EnqueueResult {
                    record,
                    deduplicated: false,
                })
            }
            Ok(InsertOutcome::Existing(record)) => {
                self.emit_for_record(now, JobEventCode::Deduplicated, &record, None);
                Ok(EnqueueResult {
                    record,
                    deduplicated: true,
                })
            }
            Err(JobStoreError::Capacity) => {
                self.emit_event(JobDiagnosticEvent::new(
                    now,
                    JobEventCode::QueueSaturated,
                    JobDiagnosticDetails {
                        handler: Some(request.handler().clone()),
                        reason: Some(JobEventReason::QueueCapacity),
                        ..JobDiagnosticDetails::default()
                    },
                ));
                Err(SchedulerError::QueueFull)
            }
            Err(JobStoreError::DuplicateId) => Err(SchedulerError::DuplicateJobId),
            Err(error) => Err(SchedulerError::Store(error)),
        }
    }

    pub fn inspect(&self, caller: &CallerRef, id: &JobId) -> Result<JobRecord, SchedulerError> {
        let record = self
            .store
            .get(id)
            .map_err(SchedulerError::Store)?
            .ok_or(SchedulerError::NotFound)?;
        self.authorization
            .authorize_user(caller, record.owner(), JobAction::Inspect, Some(id))
            .map_err(SchedulerError::Authorization)?;
        Ok(record)
    }

    /// Returns records the adapter explicitly authorizes for inspection.
    /// Denied owners are omitted. Store and authorization failures are returned.
    pub fn list_visible(&self, caller: &CallerRef) -> Result<Vec<JobRecord>, SchedulerError> {
        let records = self.store.list().map_err(SchedulerError::Store)?;
        let mut visible = Vec::new();
        for record in records {
            match self.authorization.authorize_user(
                caller,
                record.owner(),
                JobAction::List,
                Some(record.id()),
            ) {
                Ok(()) => visible.push(record),
                Err(error) if error.code() == AuthorizationErrorCode::Denied => {}
                Err(error) => return Err(SchedulerError::Authorization(error)),
            }
        }
        Ok(visible)
    }

    pub fn cancel(&self, caller: &CallerRef, id: &JobId) -> Result<JobRecord, SchedulerError> {
        self.ensure_clock_available()?;
        for _ in 0..MAX_RECORD_CAS_RETRIES {
            let mut record = self
                .store
                .get(id)
                .map_err(SchedulerError::Store)?
                .ok_or(SchedulerError::NotFound)?;
            self.authorization
                .authorize_user(caller, record.owner(), JobAction::Cancel, Some(id))
                .map_err(SchedulerError::Authorization)?;
            if record.state().is_terminal() {
                return Ok(record);
            }
            if matches!(record.state(), JobState::CancelRequested) {
                self.signal_active_stop(&record);
                return Ok(record);
            }

            let now = self.sample_time()?;
            if record.state().occupies_slot() {
                record
                    .request_cancel(now)
                    .map_err(|_| SchedulerError::InvalidTransition)?;
            } else {
                record
                    .set_state(JobState::Cancelled, now)
                    .map_err(|_| SchedulerError::InvalidTransition)?;
                record.mark_finished(now);
            }
            match self.save_record(record) {
                Ok(saved) => {
                    if matches!(saved.state(), JobState::CancelRequested) {
                        self.signal_active_stop(&saved);
                    }
                    self.emit_for_record(now, JobEventCode::CancellationRequested, &saved, None);
                    return Ok(saved);
                }
                Err(SchedulerError::Store(JobStoreError::Conflict)) => continue,
                Err(error) => return Err(error),
            }
        }
        Err(SchedulerError::Store(JobStoreError::Conflict))
    }

    pub fn pause(&self, caller: &CallerRef, id: &JobId) -> Result<JobRecord, SchedulerError> {
        self.ensure_clock_available()?;
        for _ in 0..MAX_RECORD_CAS_RETRIES {
            let mut record = self
                .store
                .get(id)
                .map_err(SchedulerError::Store)?
                .ok_or(SchedulerError::NotFound)?;
            self.authorization
                .authorize_user(caller, record.owner(), JobAction::Pause, Some(id))
                .map_err(SchedulerError::Authorization)?;
            let provider = self
                .providers
                .get(record.handler())?
                .ok_or(SchedulerError::MissingHandler)?;
            if !provider.supports_pause() {
                return Err(SchedulerError::UnsupportedPause);
            }
            if matches!(record.state(), JobState::Paused) {
                return Ok(record);
            }
            if matches!(record.state(), JobState::PauseRequested) {
                self.signal_active_pause(id);
                return Ok(record);
            }

            let now = self.sample_time()?;
            if record.state().occupies_slot() {
                record
                    .set_state(JobState::PauseRequested, now)
                    .map_err(|_| SchedulerError::InvalidTransition)?;
            } else {
                record
                    .set_state(JobState::Paused, now)
                    .map_err(|_| SchedulerError::InvalidTransition)?;
            }
            match self.save_record(record) {
                Ok(saved) => {
                    if matches!(saved.state(), JobState::PauseRequested) {
                        self.signal_active_pause(id);
                    }
                    self.emit_for_record(now, JobEventCode::PauseRequested, &saved, None);
                    return Ok(saved);
                }
                Err(SchedulerError::Store(JobStoreError::Conflict)) => continue,
                Err(error) => return Err(error),
            }
        }
        Err(SchedulerError::Store(JobStoreError::Conflict))
    }

    pub fn resume(&self, caller: &CallerRef, id: &JobId) -> Result<JobRecord, SchedulerError> {
        self.ensure_clock_available()?;
        for _ in 0..MAX_RECORD_CAS_RETRIES {
            let mut record = self
                .store
                .get(id)
                .map_err(SchedulerError::Store)?
                .ok_or(SchedulerError::NotFound)?;
            self.authorization
                .authorize_user(caller, record.owner(), JobAction::Resume, Some(id))
                .map_err(SchedulerError::Authorization)?;
            if !matches!(record.state(), JobState::Paused) {
                return Err(SchedulerError::InvalidTransition);
            }
            let now = self.sample_time()?;
            record
                .set_state(JobState::Queued, now)
                .map_err(|_| SchedulerError::InvalidTransition)?;
            match self.save_record(record) {
                Ok(saved) => {
                    self.emit_for_record(now, JobEventCode::Resumed, &saved, None);
                    return Ok(saved);
                }
                Err(SchedulerError::Store(JobStoreError::Conflict)) => continue,
                Err(error) => return Err(error),
            }
        }
        Err(SchedulerError::Store(JobStoreError::Conflict))
    }

    /// Explicitly retries a recovery-required record after operator repair.
    /// The adapter must authorize this independently, and handler authority is
    /// checked again immediately before execution.
    pub fn retry_recovery(
        &self,
        caller: &CallerRef,
        id: &JobId,
    ) -> Result<JobRecord, SchedulerError> {
        self.ensure_clock_available()?;
        for _ in 0..MAX_RECORD_CAS_RETRIES {
            let mut record = self
                .store
                .get(id)
                .map_err(SchedulerError::Store)?
                .ok_or(SchedulerError::NotFound)?;
            self.authorization
                .authorize_user(caller, record.owner(), JobAction::Recover, Some(id))
                .map_err(SchedulerError::Authorization)?;
            if !matches!(record.state(), JobState::RecoveryRequired(_)) {
                return Err(SchedulerError::InvalidTransition);
            }
            let now = self.sample_time()?;
            record
                .set_state(JobState::Queued, now)
                .map_err(|_| SchedulerError::InvalidTransition)?;
            match self.save_record(record) {
                Ok(saved) => {
                    self.emit_for_record(now, JobEventCode::StateTransition, &saved, None);
                    return Ok(saved);
                }
                Err(SchedulerError::Store(JobStoreError::Conflict)) => continue,
                Err(error) => return Err(error),
            }
        }
        Err(SchedulerError::Store(JobStoreError::Conflict))
    }

    /// Runs one eligible registered provider synchronously. Tests can advance
    /// the virtual clock or cancel from another thread while it cooperates.
    pub fn dispatch_one(&self) -> Result<DispatchResult, SchedulerError> {
        self.ensure_clock_available()?;
        let blocked_authorization = self.requeue_authorization_unavailable()?;
        let selection = {
            // Recovery and claim/control installation share this lock so a
            // recovered record cannot be claimed after its control was missed.
            let _dispatch = self
                .dispatch_lock
                .lock()
                .map_err(|_| SchedulerError::RuntimeStatePoisoned)?;
            (|| {
                self.refresh_pending()?;
                let now = self.sample_time()?;
                let conditions = *self
                    .conditions
                    .lock()
                    .map_err(|_| SchedulerError::RuntimeStatePoisoned)?;
                let mut candidates = self
                    .store
                    .list()
                    .map_err(SchedulerError::Store)?
                    .into_iter()
                    .filter(|record| matches!(record.state(), JobState::Queued))
                    .filter(|record| self.conditions_allow(record, conditions))
                    .collect::<Vec<_>>();
                candidates.sort_by(|left, right| {
                    let left_priority =
                        effective_priority(left, now, self.config.priority_aging_interval);
                    let right_priority =
                        effective_priority(right, now, self.config.priority_aging_interval);
                    right_priority
                        .cmp(&left_priority)
                        .then_with(|| left.enqueue_sequence().cmp(&right.enqueue_sequence()))
                });
                let mut selected = None;
                for candidate in candidates {
                    let Some(provider) = self.providers.get(candidate.handler())? else {
                        self.fail_record(
                            candidate,
                            JobFailureCode::MissingHandler,
                            JobEventCode::HandlerMissing,
                        )?;
                        continue;
                    };
                    let claimed = match self.store.claim(
                        candidate.id(),
                        candidate.revision(),
                        now,
                        self.config.global_concurrency,
                        self.config.per_owner_concurrency,
                    ) {
                        Ok(Some(record)) => record,
                        Ok(None) => continue,
                        Err(JobStoreError::Conflict) => continue,
                        Err(error) => return Err(SchedulerError::Store(error)),
                    };
                    let control = Arc::new(RunControl::default());
                    self.runtime
                        .lock()
                        .map_err(|_| SchedulerError::RuntimeStatePoisoned)?
                        .active
                        .insert(claimed.id().clone(), control.clone());
                    selected = Some((candidate, claimed, provider, control, now));
                    break;
                }
                Ok(selected)
            })()
        };
        let selected = match selection {
            Ok(selected) => selected,
            Err(error) => {
                self.drain_diagnostics();
                return Err(error);
            }
        };

        let Some((queued, claimed, provider, control, now)) = selected else {
            self.drain_diagnostics();
            if let Some(error) = blocked_authorization {
                return Err(SchedulerError::Authorization(error));
            }
            return Ok(DispatchResult::Idle);
        };
        let _active_guard = ActiveRunGuard {
            scheduler: self,
            id: claimed.id().clone(),
            control: control.clone(),
        };
        self.drain_diagnostics();
        let (current, claim_is_current) = self.current_active_claim(&claimed, &control)?;
        if !claim_is_current {
            if let Some(completion) =
                self.settle_pre_execution_stop(&claimed, &current, &control)?
            {
                return Ok(completion.into_dispatch_result(claimed.attempt_count()));
            }
            return Ok(DispatchResult::Superseded {
                record: Box::new(current),
                attempt: claimed.attempt_count(),
            });
        }
        let attempted_attempt = claimed.attempt_count();

        let (current, claim_is_current) = self.current_active_claim(&claimed, &control)?;
        if !claim_is_current {
            if let Some(completion) =
                self.settle_pre_execution_stop(&claimed, &current, &control)?
            {
                return Ok(completion.into_dispatch_result(attempted_attempt));
            }
            return Ok(DispatchResult::Superseded {
                record: Box::new(current),
                attempt: attempted_attempt,
            });
        }

        let authorization = self
            .authorization
            .authorize_handler(claimed.owner(), claimed.handler());
        let (current, claim_is_current) = self.current_active_claim(&claimed, &control)?;
        if !claim_is_current {
            if let Some(completion) =
                self.settle_pre_execution_stop(&claimed, &current, &control)?
            {
                return Ok(completion.into_dispatch_result(attempted_attempt));
            }
            return Ok(DispatchResult::Superseded {
                record: Box::new(current),
                attempt: attempted_attempt,
            });
        }

        match authorization {
            Ok(()) => {}
            Err(error) if error.code() == AuthorizationErrorCode::Denied => {
                self.emit_for_record(now, JobEventCode::Started, &claimed, None);
                let completion = self
                    .complete_authorization_denied_with_clock_retention(claimed, &control, false)?;
                return Ok(completion.into_dispatch_result(attempted_attempt));
            }
            Err(error) => {
                if let Some(completion) = self
                    .mark_authorization_unavailable_before_execution(&claimed, &queued, &control)?
                {
                    return Ok(completion.into_dispatch_result(attempted_attempt));
                }
                return Err(SchedulerError::Authorization(error));
            }
        }

        self.emit_for_record(now, JobEventCode::Started, &claimed, None);

        if self.sample_time().is_err() {
            self.retain_clock_outcome(claimed, None, false)?;
            return Err(SchedulerError::ClockUnavailable);
        }
        let (current, claim_is_current) = self.current_active_claim(&claimed, &control)?;
        if !claim_is_current {
            if let Some(completion) =
                self.settle_pre_execution_stop(&claimed, &current, &control)?
            {
                return Ok(completion.into_dispatch_result(attempted_attempt));
            }
            return Ok(DispatchResult::Superseded {
                record: Box::new(current),
                attempt: attempted_attempt,
            });
        }
        let context = self.make_handler_context(claimed.clone(), control.clone());
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let mut context = context;
            provider.execute(&mut context)
        }))
        .unwrap_or(HandlerOutcome::Failed(JobFailureCode::Permanent));
        let completion = self.complete_with_clock_retention(claimed, outcome, &control, true)?;
        Ok(completion.into_dispatch_result(attempted_attempt))
    }

    fn requeue_authorization_unavailable(
        &self,
    ) -> Result<Option<AuthorizationError>, SchedulerError> {
        let mut blocked_ids = {
            let mut tracked = self
                .authorization_unavailable_ids
                .lock()
                .map_err(|_| SchedulerError::RuntimeStatePoisoned)?;
            if tracked.is_none() {
                let records = self.store.list().map_err(SchedulerError::Store)?;
                *tracked = Some(
                    records
                        .into_iter()
                        .filter(|record| {
                            matches!(record.state(), JobState::Interrupted)
                                && record.pre_execution_authorization_unavailable()
                        })
                        .map(|record| (record.id().clone(), record.revision()))
                        .collect(),
                );
            }
            tracked
                .as_ref()
                .expect("authorization-unavailable index initialized")
                .iter()
                .map(|(id, revision)| (id.clone(), *revision))
                .collect::<Vec<_>>()
        };
        blocked_ids.sort_by(|(left, _), (right, _)| left.cmp(right));
        if blocked_ids.is_empty() {
            return Ok(None);
        }

        let now = self.sample_time()?;
        let mut first_unavailable = None;
        for (id, indexed_revision) in blocked_ids {
            let Some(mut record) = self.store.get(&id).map_err(SchedulerError::Store)? else {
                self.forget_authorization_unavailable(&id, indexed_revision)?;
                continue;
            };
            if !matches!(record.state(), JobState::Interrupted)
                || !record.pre_execution_authorization_unavailable()
            {
                self.forget_authorization_unavailable(&id, indexed_revision)?;
                continue;
            }
            self.remember_authorization_unavailable(&id, record.revision())?;
            match self
                .authorization
                .authorize_handler(record.owner(), record.handler())
            {
                Err(error) if error.code() != AuthorizationErrorCode::Denied => {
                    first_unavailable.get_or_insert(error);
                }
                Ok(()) | Err(_) => {
                    let marker_revision = record.revision();
                    record
                        .set_state(JobState::Queued, now)
                        .map_err(|_| SchedulerError::InvalidTransition)?;
                    match self.save_record(record) {
                        Ok(saved) => {
                            self.forget_authorization_unavailable(&id, marker_revision)?;
                            self.emit_for_record_deferred(
                                now,
                                JobEventCode::StateTransition,
                                &saved,
                                None,
                            );
                        }
                        Err(SchedulerError::Store(JobStoreError::Conflict)) => {}
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        Ok(first_unavailable)
    }

    fn remember_authorization_unavailable(
        &self,
        id: &JobId,
        revision: u64,
    ) -> Result<(), SchedulerError> {
        self.authorization_unavailable_ids
            .lock()
            .map_err(|_| SchedulerError::RuntimeStatePoisoned)?
            .get_or_insert_with(HashMap::new)
            .entry(id.clone())
            .and_modify(|indexed_revision| *indexed_revision = (*indexed_revision).max(revision))
            .or_insert(revision);
        Ok(())
    }

    fn forget_authorization_unavailable(
        &self,
        id: &JobId,
        expected_revision: u64,
    ) -> Result<(), SchedulerError> {
        if let Some(ids) = self
            .authorization_unavailable_ids
            .lock()
            .map_err(|_| SchedulerError::RuntimeStatePoisoned)?
            .as_mut()
        {
            if ids.get(id) == Some(&expected_revision) {
                ids.remove(id);
            }
        }
        Ok(())
    }

    fn mark_authorization_unavailable_before_execution(
        &self,
        claimed: &JobRecord,
        queued: &JobRecord,
        control: &Arc<RunControl>,
    ) -> Result<Option<CompletionResult>, SchedulerError> {
        for _ in 0..MAX_RECORD_CAS_RETRIES {
            let (current, claim_is_current) = self.current_active_claim(claimed, control)?;
            if !claim_is_current {
                return self.settle_pre_execution_stop(claimed, &current, control);
            }

            let mut replacement = queued.clone();
            replacement
                .set_state(JobState::Interrupted, claimed.updated_at())
                .map_err(|_| SchedulerError::InvalidTransition)?;
            replacement.mark_pre_execution_authorization_unavailable();
            match self
                .store
                .compare_and_swap(claimed.id(), current.revision(), replacement)
            {
                Ok(saved) => {
                    self.remember_authorization_unavailable(saved.id(), saved.revision())?;
                    self.emit_for_record(
                        saved.updated_at(),
                        JobEventCode::StateTransition,
                        &saved,
                        None,
                    );
                    return Ok(None);
                }
                Err(JobStoreError::Conflict) => continue,
                Err(error) => return Err(SchedulerError::Store(error)),
            }
        }
        Err(SchedulerError::Store(JobStoreError::Conflict))
    }

    fn settle_pre_execution_stop(
        &self,
        claimed: &JobRecord,
        current: &JobRecord,
        control: &Arc<RunControl>,
    ) -> Result<Option<CompletionResult>, SchedulerError> {
        if current.attempt_count() != claimed.attempt_count() {
            return Ok(None);
        }
        let outcome = match current.state() {
            JobState::CancelRequested => HandlerOutcome::Cancelled,
            JobState::PauseRequested => HandlerOutcome::Paused(None),
            _ => return Ok(None),
        };
        let same_control = self
            .runtime
            .lock()
            .map_err(|_| SchedulerError::RuntimeStatePoisoned)?
            .active
            .get(claimed.id())
            .is_some_and(|active| Arc::ptr_eq(active, control));
        if !same_control {
            return Ok(None);
        }

        self.complete_with_clock_retention(claimed.clone(), outcome, control, false)
            .map(Some)
    }

    fn current_active_claim(
        &self,
        claimed: &JobRecord,
        control: &Arc<RunControl>,
    ) -> Result<(JobRecord, bool), SchedulerError> {
        let current = self
            .store
            .get(claimed.id())
            .map_err(SchedulerError::Store)?
            .ok_or(SchedulerError::NotFound)?;
        let same_control = self
            .runtime
            .lock()
            .map_err(|_| SchedulerError::RuntimeStatePoisoned)?
            .active
            .get(claimed.id())
            .is_some_and(|active| Arc::ptr_eq(active, control));
        let is_current = current.attempt_count() == claimed.attempt_count()
            && current.state() == claimed.state()
            && current.state().occupies_slot()
            && same_control;
        Ok((current, is_current))
    }

    /// Reconciles persisted running records after a process restart. Safe
    /// idempotent/checkpointed work is queued for at-least-once replay;
    /// non-idempotent work remains recovery-required for explicit repair.
    pub fn recover_startup(&self) -> Result<Vec<JobRecord>, SchedulerError> {
        self.ensure_clock_available()?;
        // A claim and its cancellation control are installed under this same
        // lock. Recovery therefore sees every claimed run before it requeues it.
        let recovery = {
            let _dispatch = self
                .dispatch_lock
                .lock()
                .map_err(|_| SchedulerError::RuntimeStatePoisoned)?;
            (|| {
                let records = self.store.list().map_err(SchedulerError::Store)?;
                let persisted_authorization_unavailable = records
                    .iter()
                    .filter(|record| {
                        matches!(record.state(), JobState::Interrupted)
                            && record.pre_execution_authorization_unavailable()
                    })
                    .map(|record| (record.id().clone(), record.revision()))
                    .collect::<HashMap<_, _>>();
                {
                    let mut indexed_authorization_unavailable = self
                        .authorization_unavailable_ids
                        .lock()
                        .map_err(|_| SchedulerError::RuntimeStatePoisoned)?;
                    merge_authorization_unavailable_index(
                        &mut indexed_authorization_unavailable,
                        persisted_authorization_unavailable,
                    );
                }
                if has_dependency_cycle(&records) {
                    return Err(SchedulerError::DependencyCycle);
                }
                let controls = self
                    .runtime
                    .lock()
                    .map_err(|_| SchedulerError::RuntimeStatePoisoned)?
                    .active
                    .clone();
                // One sample defines this recovery pass and avoids a clock failure
                // after only some per-record transitions have committed.
                let recovery_now = self.sample_time()?;
                let mut recovered = Vec::new();
                let mut unresolved_conflict = false;

                for record in records {
                    let candidate = matches!(
                        record.state(),
                        JobState::Running | JobState::CancelRequested | JobState::PauseRequested
                    ) || (matches!(record.state(), JobState::Interrupted)
                        && !record.pre_execution_authorization_unavailable());
                    let Some(control) = controls.get(record.id()).cloned() else {
                        if !candidate {
                            continue;
                        }
                        match self.recover_record(record, recovery_now) {
                            Ok((saved, true)) => {
                                self.emit_recovered(&saved);
                                recovered.push(saved);
                            }
                            Ok((_, false)) => {}
                            Err(SchedulerError::Store(JobStoreError::Conflict)) => {
                                unresolved_conflict = true;
                            }
                            Err(error) => return Err(error),
                        }
                        continue;
                    };

                    if !candidate {
                        if !record.state().occupies_slot() {
                            self.remove_active(record.id(), &control);
                        }
                        continue;
                    }

                    match self.recover_record_with_control(
                        record,
                        Some(control.clone()),
                        recovery_now,
                    ) {
                        Ok((saved, changed)) => {
                            if !saved.state().occupies_slot() {
                                self.remove_active(saved.id(), &control);
                            }
                            if changed {
                                self.emit_recovered(&saved);
                                recovered.push(saved);
                            }
                        }
                        Err(SchedulerError::Store(JobStoreError::Conflict)) => {
                            // One busy/corrupt record must not prevent recovery of the
                            // remaining records. It can be retried on the next startup.
                            unresolved_conflict = true;
                        }
                        Err(error) => return Err(error),
                    }
                }

                if unresolved_conflict {
                    Err(SchedulerError::Store(JobStoreError::Conflict))
                } else {
                    Ok(recovered)
                }
            })()
        };
        self.drain_diagnostics();
        recovery
    }

    fn recover_record(
        &self,
        record: JobRecord,
        now: TimestampMillis,
    ) -> Result<(JobRecord, bool), SchedulerError> {
        self.recover_record_with_control(record, None, now)
    }

    fn recover_record_with_control(
        &self,
        mut record: JobRecord,
        control: Option<Arc<RunControl>>,
        now: TimestampMillis,
    ) -> Result<(JobRecord, bool), SchedulerError> {
        for _ in 0..MAX_RECORD_CAS_RETRIES {
            let needs_recovery = matches!(
                record.state(),
                JobState::Running | JobState::CancelRequested | JobState::PauseRequested
            ) || (matches!(record.state(), JobState::Interrupted)
                && !record.pre_execution_authorization_unavailable());
            if !needs_recovery {
                return Ok((record, false));
            }
            let target = self.recovery_target(&record, now)?;
            let next_state = if record.state().can_transition_to(&target) {
                target
            } else {
                JobState::Interrupted
            };
            if matches!(record.state(), JobState::Interrupted)
                && matches!(next_state, JobState::Interrupted)
            {
                return Err(SchedulerError::InvalidTransition);
            }
            let mut replacement = record.clone();
            replacement
                .set_state(next_state.clone(), now)
                .map_err(|_| SchedulerError::InvalidTransition)?;
            if next_state.is_terminal() {
                replacement.mark_finished(now);
            }
            match self
                .store
                .compare_and_swap(record.id(), record.revision(), replacement)
            {
                Ok(saved) => {
                    // Make recovery authoritative before waking the old run.
                    // If completion commits first, this CAS reloads it below
                    // without canceling a successfully settled job.
                    if let Some(control) = control.as_ref() {
                        Self::signal_recovery_control(&record, control, now);
                    }
                    if matches!(saved.state(), JobState::Interrupted) {
                        // Running and an unsafe pause may need a second,
                        // policy-driven transition after interruption persists.
                        record = saved;
                    } else {
                        return Ok((saved, true));
                    }
                }
                Err(JobStoreError::Conflict) => {
                    record = self
                        .store
                        .get(record.id())
                        .map_err(SchedulerError::Store)?
                        .ok_or(SchedulerError::NotFound)?;
                }
                Err(error) => return Err(SchedulerError::Store(error)),
            }
        }
        Err(SchedulerError::Store(JobStoreError::Conflict))
    }

    fn recovery_target(
        &self,
        record: &JobRecord,
        now: TimestampMillis,
    ) -> Result<JobState, SchedulerError> {
        match record.stop_reason() {
            Some(StopReason::TimedOut) => {
                return self.stopped_recovery_target(record, JobState::TimedOut);
            }
            Some(StopReason::Cancelled) => {
                return self.stopped_recovery_target(record, JobState::Cancelled);
            }
            None => {}
        }
        if record_timed_out(record, now) {
            return self.stopped_recovery_target(record, JobState::TimedOut);
        }
        match record.state() {
            JobState::CancelRequested => self.stopped_recovery_target(record, JobState::Cancelled),
            JobState::PauseRequested => self.pause_recovery_target(record),
            JobState::Running | JobState::Interrupted => self.interrupted_recovery_target(record),
            _ => Err(SchedulerError::InvalidTransition),
        }
    }

    fn stopped_recovery_target(
        &self,
        record: &JobRecord,
        terminal_target: JobState,
    ) -> Result<JobState, SchedulerError> {
        let Some(provider) = self.providers.get(record.handler())? else {
            return Ok(JobState::RecoveryRequired(JobFailureCode::MissingHandler));
        };
        let recovery_policy = provider.recovery_policy(record);
        if recovery_policy == RecoveryPolicy::NonIdempotent {
            // A persisted stop request proves the handler was asked to stop,
            // not that its external effect was known or committed. Keep the
            // same recovery fence used for an interrupted non-idempotent run.
            if let Some(barrier) = self.interrupted_recovery_barrier(record)? {
                return Ok(barrier);
            }
            return Ok(JobState::RecoveryRequired(JobFailureCode::Permanent));
        }
        Ok(terminal_target)
    }

    fn interrupted_recovery_target(&self, record: &JobRecord) -> Result<JobState, SchedulerError> {
        let Some(provider) = self.providers.get(record.handler())? else {
            return Ok(JobState::RecoveryRequired(JobFailureCode::MissingHandler));
        };
        if let Some(barrier) = self.interrupted_recovery_barrier(record)? {
            return Ok(barrier);
        }
        let target = match provider.recovery_policy(record) {
            RecoveryPolicy::Idempotent => JobState::Queued,
            RecoveryPolicy::VerifiedCheckpoint => {
                if record
                    .checkpoint_ref()
                    .is_some_and(|reference| provider.verify_checkpoint(reference))
                {
                    JobState::Queued
                } else {
                    JobState::RecoveryRequired(JobFailureCode::InvalidCheckpoint)
                }
            }
            RecoveryPolicy::NonIdempotent => JobState::RecoveryRequired(JobFailureCode::Permanent),
        };
        Ok(target)
    }

    fn interrupted_recovery_barrier(
        &self,
        record: &JobRecord,
    ) -> Result<Option<JobState>, SchedulerError> {
        if !record.has_execution_capacity() {
            return Ok(Some(JobState::RecoveryRequired(JobFailureCode::Permanent)));
        }
        match self
            .authorization
            .authorize_handler(record.owner(), record.handler())
        {
            Ok(()) => {}
            Err(error) if error.code() == AuthorizationErrorCode::Denied => {
                return Ok(Some(JobState::RecoveryRequired(
                    JobFailureCode::PermissionDenied,
                )));
            }
            Err(error) => return Err(SchedulerError::Authorization(error)),
        }
        Ok(None)
    }

    fn pause_recovery_target(&self, record: &JobRecord) -> Result<JobState, SchedulerError> {
        let Some(provider) = self.providers.get(record.handler())? else {
            return Ok(JobState::RecoveryRequired(JobFailureCode::MissingHandler));
        };
        if !record.has_execution_capacity() {
            return Ok(JobState::RecoveryRequired(JobFailureCode::Permanent));
        }
        match self
            .authorization
            .authorize_handler(record.owner(), record.handler())
        {
            Ok(()) => {}
            Err(error) if error.code() == AuthorizationErrorCode::Denied => {
                return Ok(JobState::RecoveryRequired(JobFailureCode::PermissionDenied));
            }
            Err(error) => return Err(SchedulerError::Authorization(error)),
        }
        if !provider.supports_pause() {
            return Ok(JobState::RecoveryRequired(JobFailureCode::Permanent));
        }
        match provider.recovery_policy(record) {
            RecoveryPolicy::Idempotent => Ok(JobState::Paused),
            RecoveryPolicy::VerifiedCheckpoint => {
                if record
                    .checkpoint_ref()
                    .is_some_and(|reference| provider.verify_checkpoint(reference))
                {
                    Ok(JobState::Paused)
                } else {
                    Ok(JobState::RecoveryRequired(
                        JobFailureCode::InvalidCheckpoint,
                    ))
                }
            }
            RecoveryPolicy::NonIdempotent => {
                Ok(JobState::RecoveryRequired(JobFailureCode::Permanent))
            }
        }
    }

    fn signal_active_stop(&self, record: &JobRecord) {
        if let Ok(runtime) = self.runtime.lock() {
            if let Some(control) = runtime.active.get(record.id()) {
                match record.stop_reason() {
                    Some(StopReason::TimedOut) => control.request_timeout(),
                    Some(StopReason::Cancelled) | None => control.request_cancel(),
                }
            }
        }
    }

    fn signal_active_pause(&self, id: &JobId) {
        if let Ok(runtime) = self.runtime.lock() {
            if let Some(control) = runtime.active.get(id) {
                control.request_pause();
            }
        }
    }

    fn signal_recovery_control(record: &JobRecord, control: &RunControl, now: TimestampMillis) {
        match record.stop_reason() {
            Some(StopReason::TimedOut) => control.request_timeout(),
            Some(StopReason::Cancelled) => control.request_cancel(),
            None if record_timed_out(record, now) => control.request_timeout(),
            None if matches!(record.state(), JobState::PauseRequested) => control.request_pause(),
            None if matches!(
                record.state(),
                JobState::Running | JobState::CancelRequested | JobState::Interrupted
            ) =>
            {
                control.request_cancel()
            }
            None => {}
        }
    }

    fn emit_recovered(&self, record: &JobRecord) {
        let (code, reason) = match record.state() {
            JobState::Queued => (JobEventCode::RecoveryResumed, None),
            JobState::Paused => (JobEventCode::Paused, None),
            JobState::Cancelled => (
                JobEventCode::CancellationCompleted,
                Some(JobEventReason::Cancelled),
            ),
            JobState::TimedOut => (JobEventCode::TimedOut, Some(JobEventReason::Timeout)),
            JobState::RecoveryRequired(_) => (
                JobEventCode::RecoveryRequired,
                Some(JobEventReason::UnsafeRecovery),
            ),
            _ => (JobEventCode::StateTransition, None),
        };
        self.emit_for_record_deferred(record.updated_at(), code, record, reason);
    }

    fn refresh_pending(&self) -> Result<(), SchedulerError> {
        let records = self.store.list().map_err(SchedulerError::Store)?;
        if has_dependency_cycle(&records) {
            if let Ok(now) = self.sample_time() {
                self.enqueue_diagnostic(JobDiagnosticEvent::new(
                    now,
                    JobEventCode::StoreCorruption,
                    JobDiagnosticDetails {
                        reason: Some(JobEventReason::CorruptRecord),
                        ..JobDiagnosticDetails::default()
                    },
                ));
            }
            return Err(SchedulerError::DependencyCycle);
        }
        // All dependencies in this pass see the states from the initial store snapshot.
        let states_by_id = records
            .iter()
            .map(|record| (record.id().clone(), record.state().clone()))
            .collect::<HashMap<_, _>>();
        let now = self.sample_time()?;
        for mut record in records {
            if matches!(record.state(), JobState::Running | JobState::PauseRequested) {
                let timed_out = record
                    .started_at()
                    .zip(record.constraints().effective_runtime())
                    .is_some_and(|(start, runtime)| now.0 >= start.0.saturating_add(runtime.0));
                let deadline_passed = record
                    .constraints()
                    .deadline()
                    .is_some_and(|deadline| now >= deadline);
                if timed_out || deadline_passed {
                    record
                        .request_timeout(now)
                        .map_err(|_| SchedulerError::InvalidTransition)?;
                    let Some(saved) = self.save_record_if_current(record)? else {
                        // A handler completion or another refresh won this
                        // revision. The next refresh reads its committed state.
                        continue;
                    };
                    if let Ok(runtime) = self.runtime.lock() {
                        if let Some(control) = runtime.active.get(saved.id()) {
                            control.request_timeout();
                        }
                    }
                    self.emit_for_record_deferred(
                        now,
                        JobEventCode::TimedOut,
                        &saved,
                        Some(JobEventReason::Timeout),
                    );
                    continue;
                }
            }
            if record.state().is_terminal()
                || record.state().occupies_slot()
                // Preserve the unresolved effect barrier; an expired deadline
                // must not rewrite RecoveryRequired as an ordinary timeout.
                || matches!(record.state(), JobState::RecoveryRequired(_))
            {
                continue;
            }

            if record
                .constraints()
                .deadline()
                .is_some_and(|deadline| now >= deadline)
            {
                record
                    .set_state(JobState::TimedOut, now)
                    .map_err(|_| SchedulerError::InvalidTransition)?;
                record.mark_finished(now);
                if !self.save_transition_if_current(
                    record,
                    JobEventCode::TimedOut,
                    Some(JobEventReason::DeadlineExceeded),
                )? {
                    continue;
                }
                continue;
            }

            if matches!(
                record.state(),
                JobState::Paused | JobState::Interrupted | JobState::RecoveryRequired(_)
            ) {
                continue;
            }

            if matches!(record.state(), JobState::Queued) && !record.has_execution_capacity() {
                record
                    .set_state(JobState::RecoveryRequired(JobFailureCode::Permanent), now)
                    .map_err(|_| SchedulerError::InvalidTransition)?;
                if !self.save_transition_if_current(
                    record,
                    JobEventCode::RecoveryRequired,
                    Some(JobEventReason::UnsafeRecovery),
                )? {
                    continue;
                }
                continue;
            }

            if matches!(record.state(), JobState::RetryWait)
                && record.retry_at().is_some_and(|retry_at| now >= retry_at)
            {
                record
                    .set_state(JobState::Queued, now)
                    .map_err(|_| SchedulerError::InvalidTransition)?;
                let Some(saved) = self.save_record_if_current(record)? else {
                    continue;
                };
                record = saved;
                self.emit_for_record_deferred(now, JobEventCode::StateTransition, &record, None);
            }
            let dep_result = dependency_result(&record, &states_by_id);
            match dep_result {
                DependencyResult::Ready
                    if matches!(record.state(), JobState::WaitingOnDependency) =>
                {
                    record
                        .set_state(JobState::Queued, now)
                        .map_err(|_| SchedulerError::InvalidTransition)?;
                    if !self.save_transition_if_current(
                        record,
                        JobEventCode::DependencyReleased,
                        None,
                    )? {
                        continue;
                    }
                }
                DependencyResult::Pending if matches!(record.state(), JobState::Queued) => {
                    record
                        .set_state(JobState::WaitingOnDependency, now)
                        .map_err(|_| SchedulerError::InvalidTransition)?;
                    if !self.save_transition_if_current(
                        record,
                        JobEventCode::DependencyBlocked,
                        Some(JobEventReason::DependencyPending),
                    )? {
                        continue;
                    }
                }
                DependencyResult::PendingAndFailed => match record.dependency_failure_policy() {
                    DependencyFailurePolicy::CancelDependent => {
                        record
                            .set_state(JobState::Cancelled, now)
                            .map_err(|_| SchedulerError::InvalidTransition)?;
                        record.mark_finished(now);
                        if !self.save_transition_if_current(
                            record,
                            JobEventCode::StateTransition,
                            Some(JobEventReason::DependencyFailed),
                        )? {
                            continue;
                        }
                    }
                    DependencyFailurePolicy::Block | DependencyFailurePolicy::AllowFailure
                        if matches!(record.state(), JobState::Queued) =>
                    {
                        record
                            .set_state(JobState::WaitingOnDependency, now)
                            .map_err(|_| SchedulerError::InvalidTransition)?;
                        if !self.save_transition_if_current(
                            record,
                            JobEventCode::DependencyBlocked,
                            Some(JobEventReason::DependencyPending),
                        )? {
                            continue;
                        }
                    }
                    DependencyFailurePolicy::Block | DependencyFailurePolicy::AllowFailure => {}
                },
                DependencyResult::Failed
                    if matches!(
                        record.state(),
                        JobState::Queued | JobState::WaitingOnDependency
                    ) =>
                {
                    match record.dependency_failure_policy() {
                        DependencyFailurePolicy::CancelDependent => {
                            record
                                .set_state(JobState::Cancelled, now)
                                .map_err(|_| SchedulerError::InvalidTransition)?;
                            record.mark_finished(now);
                            if !self.save_transition_if_current(
                                record,
                                JobEventCode::StateTransition,
                                Some(JobEventReason::DependencyFailed),
                            )? {
                                continue;
                            }
                        }
                        DependencyFailurePolicy::Block => {
                            if matches!(record.state(), JobState::Queued) {
                                record
                                    .set_state(JobState::WaitingOnDependency, now)
                                    .map_err(|_| SchedulerError::InvalidTransition)?;
                                if !self.save_transition_if_current(
                                    record,
                                    JobEventCode::DependencyBlocked,
                                    Some(JobEventReason::DependencyFailed),
                                )? {
                                    continue;
                                }
                            }
                        }
                        DependencyFailurePolicy::AllowFailure => {
                            if matches!(record.state(), JobState::WaitingOnDependency) {
                                record
                                    .set_state(JobState::Queued, now)
                                    .map_err(|_| SchedulerError::InvalidTransition)?;
                                if !self.save_transition_if_current(
                                    record,
                                    JobEventCode::DependencyReleased,
                                    None,
                                )? {
                                    continue;
                                }
                            }
                        }
                    }
                }
                DependencyResult::Ready | DependencyResult::Pending | DependencyResult::Failed => {}
            }
        }
        Ok(())
    }

    fn conditions_allow(&self, record: &JobRecord, conditions: SystemConditions) -> bool {
        let network_ok = match record.constraints().network_policy() {
            NetworkPolicy::Any => true,
            NetworkPolicy::OfflineOnly => !conditions.network.available,
            NetworkPolicy::RequireNetwork => conditions.network.available,
            NetworkPolicy::RequireUnmeteredNetwork => {
                conditions.network.available && conditions.network.unmetered
            }
        };
        network_ok
            && record
                .constraints()
                .required_conditions()
                .iter()
                .all(|condition| match condition {
                    ExecutionCondition::SystemIdle => conditions.system_idle,
                    ExecutionCondition::ExternalPower => conditions.external_power,
                })
    }

    fn make_handler_context(&self, record: JobRecord, control: Arc<RunControl>) -> HandlerContext {
        let id = record.id().clone();
        let attempt = record.attempt_count();
        let store = self.store.clone();
        let progress_scheduler = self.clone();
        let progress_control = control.clone();
        let progress_interval = self.config.progress_interval;
        let progress_id = id.clone();
        let progress_handler = record.handler().clone();
        let progress_correlation = correlation_id(&record);
        let progress = move |summary: ProgressSummary| {
            // Serialize this attempt's callbacks so a concurrent report cannot
            // carry a revision read before the previous report committed.
            let mut last_progress = progress_control
                .last_progress
                .lock()
                .map_err(|_| ProgressError::StoreUnavailable)?;
            let now = progress_scheduler
                .sample_time()
                .map_err(|_| ProgressError::ClockUnavailable)?;
            if last_progress.is_some_and(|last| now.0.saturating_sub(last.0) < progress_interval.0)
            {
                return Err(ProgressError::RateLimited);
            }

            for _ in 0..MAX_RECORD_CAS_RETRIES {
                let mut current = store
                    .get(&progress_id)
                    .map_err(|_| ProgressError::StoreUnavailable)?
                    .ok_or(ProgressError::StoreUnavailable)?;
                // Recheck identity and state after every conflict before
                // applying this callback to a newer snapshot.
                if current.attempt_count() != attempt || !current.state().occupies_slot() {
                    return Err(ProgressError::StoreUnavailable);
                }
                current.set_progress(summary.clone(), now);
                match store.compare_and_swap(&progress_id, current.revision(), current) {
                    Ok(saved) => {
                        *last_progress = Some(now);
                        drop(last_progress);
                        let event = JobDiagnosticEvent::new(
                            now,
                            JobEventCode::Progress,
                            JobDiagnosticDetails {
                                job_id: Some(saved.id().clone()),
                                handler: Some(progress_handler.clone()),
                                attempt: Some(saved.attempt_count()),
                                correlation: progress_correlation.clone(),
                                progress: Some(summary),
                                ..JobDiagnosticDetails::default()
                            },
                        );
                        progress_scheduler.emit_event(event);
                        return Ok(());
                    }
                    Err(JobStoreError::Conflict) => continue,
                    Err(_) => return Err(ProgressError::StoreUnavailable),
                }
            }
            Err(ProgressError::StoreUnavailable)
        };
        let checkpoint_id = id.clone();
        let checkpoint_store = self.store.clone();
        let checkpoint_scheduler = self.clone();
        let checkpoint = move |reference: CheckpointRef| {
            checkpoint_scheduler
                .ensure_clock_available()
                .map_err(|_| ProgressError::ClockUnavailable)?;
            let mut current = checkpoint_store
                .get(&checkpoint_id)
                .map_err(|_| ProgressError::StoreUnavailable)?
                .ok_or(ProgressError::StoreUnavailable)?;
            if current.attempt_count() != attempt || !current.state().occupies_slot() {
                return Err(ProgressError::StoreUnavailable);
            }
            current.set_checkpoint(reference);
            let _ = checkpoint_store
                .compare_and_swap(&checkpoint_id, current.revision(), current)
                .map_err(|_| ProgressError::StoreUnavailable)?;
            Ok(())
        };

        HandlerContext {
            record,
            cancellation: CancellationToken::requested(control.clone()),
            control,
            progress: Box::new(progress),
            checkpoint: Box::new(checkpoint),
        }
    }

    fn complete(
        &self,
        claimed: JobRecord,
        outcome: HandlerOutcome,
        control: &Arc<RunControl>,
        preserve_authorization_denial: bool,
    ) -> Result<CompletionResult, SchedulerError> {
        let attempt = claimed.attempt_count();
        for _ in 0..MAX_RECORD_CAS_RETRIES {
            let mut record = self
                .store
                .get(claimed.id())
                .map_err(SchedulerError::Store)?
                .ok_or(SchedulerError::NotFound)?;
            // A suspended provider may return after recovery has queued or started
            // another attempt. Its outcome must not mutate that attempt (or emit a
            // second completion for an already settled record).
            if record.attempt_count() != attempt || !record.state().occupies_slot() {
                return Ok(CompletionResult {
                    record,
                    applied: false,
                });
            }
            let now = self.sample_time()?;
            let elapsed_timeout = record
                .started_at()
                .zip(record.constraints().effective_runtime())
                .is_some_and(|(start, runtime)| now.0 >= start.0.saturating_add(runtime.0));
            let deadline_passed = record
                .constraints()
                .deadline()
                .is_some_and(|deadline| now >= deadline);
            let token_reason = CancellationToken::requested(control.clone()).reason();
            let timeout_requested = record.stop_reason() == Some(StopReason::TimedOut);

            let outcome_unknown = match &outcome {
                HandlerOutcome::OutcomeUnknown(code) => Some(*code),
                _ => None,
            };
            let final_state = if let Some(code) = outcome_unknown {
                // An unknown external effect must not be hidden by a concurrent
                // timeout/cancel request or converted into retryable failure.
                JobState::RecoveryRequired(code)
            } else if elapsed_timeout
                || deadline_passed
                || timeout_requested
                || token_reason == Some(CancellationReason::TimedOut)
            {
                JobState::TimedOut
            } else if record.stop_reason() == Some(StopReason::Cancelled) {
                match outcome {
                    HandlerOutcome::Succeeded => JobState::Succeeded,
                    HandlerOutcome::OutcomeUnknown(code) => JobState::RecoveryRequired(code),
                    _ => JobState::Cancelled,
                }
            } else {
                match outcome.clone() {
                    HandlerOutcome::Succeeded => JobState::Succeeded,
                    HandlerOutcome::Cancelled => JobState::Cancelled,
                    HandlerOutcome::Paused(checkpoint) => {
                        if !matches!(record.state(), JobState::PauseRequested) {
                            JobState::Failed(JobFailureCode::Permanent)
                        } else {
                            if let Some(checkpoint) = checkpoint {
                                record.set_checkpoint(checkpoint);
                            }
                            JobState::Paused
                        }
                    }
                    HandlerOutcome::Failed(code) => {
                        let attempts_exhausted =
                            record.attempt_count() >= record.retry_policy().max_attempts();
                        let retryable = record.retry_policy().retryable().contains(&code)
                            && record.attempt_count() < record.retry_policy().max_attempts()
                            && !deadline_passed;
                        if retryable && matches!(record.state(), JobState::PauseRequested) {
                            // A cooperative pause takes precedence over a
                            // transient retry. Reuse the startup pause contract
                            // so checkpoint and recovery policy stay aligned.
                            self.pause_recovery_target(&record)?
                        } else if retryable {
                            let delay = record.retry_policy().delay_after(record.attempt_count());
                            let retry_at = now.saturating_add(delay);
                            record
                                .set_state(JobState::RetryWait, now)
                                .map_err(|_| SchedulerError::InvalidTransition)?;
                            record.set_retry_at(retry_at);
                            match self.save_record(record) {
                                Ok(saved) => {
                                    self.emit_for_record(
                                        now,
                                        JobEventCode::RetryScheduled,
                                        &saved,
                                        Some(JobEventReason::RetryableFailure),
                                    );
                                    return Ok(CompletionResult {
                                        record: saved,
                                        applied: true,
                                    });
                                }
                                Err(SchedulerError::Store(JobStoreError::Conflict)) => continue,
                                Err(error) => return Err(error),
                            }
                        } else if attempts_exhausted
                            && record.retry_policy().exhausted_action()
                                == RetryTerminalAction::RecoveryRequired
                        {
                            JobState::RecoveryRequired(code)
                        } else {
                            JobState::Failed(
                                if !preserve_authorization_denial && attempts_exhausted {
                                    JobFailureCode::Permanent
                                } else {
                                    code
                                },
                            )
                        }
                    }
                    HandlerOutcome::OutcomeUnknown(code) => JobState::RecoveryRequired(code),
                }
            };

            if matches!(final_state, JobState::Paused) {
                record
                    .set_state(final_state, now)
                    .map_err(|_| SchedulerError::InvalidTransition)?;
                match self.save_record(record) {
                    Ok(saved) => {
                        self.emit_for_record(now, JobEventCode::Paused, &saved, None);
                        return Ok(CompletionResult {
                            record: saved,
                            applied: true,
                        });
                    }
                    Err(SchedulerError::Store(JobStoreError::Conflict)) => continue,
                    Err(error) => return Err(error),
                }
            }

            record
                .set_state(final_state.clone(), now)
                .map_err(|_| SchedulerError::InvalidTransition)?;
            if final_state.is_terminal() {
                record.mark_finished(now);
            }
            match self.save_record(record) {
                Ok(saved) => {
                    let (code, reason) = if preserve_authorization_denial
                        && matches!(
                            saved.state(),
                            JobState::Failed(JobFailureCode::PermissionDenied)
                                | JobState::RecoveryRequired(JobFailureCode::PermissionDenied)
                        ) {
                        // No handler ran. Keep the recovery decision in the
                        // state while reporting its cause once.
                        (
                            JobEventCode::PermissionDenied,
                            Some(JobEventReason::PermissionDenied),
                        )
                    } else {
                        let code = match saved.state() {
                            JobState::Cancelled => JobEventCode::CancellationCompleted,
                            JobState::TimedOut => JobEventCode::TimedOut,
                            JobState::Failed(_) => JobEventCode::HandlerFailed,
                            JobState::RecoveryRequired(_) => JobEventCode::RecoveryRequired,
                            _ => JobEventCode::StateTransition,
                        };
                        (code, None)
                    };
                    self.emit_for_record(now, code, &saved, reason);
                    return Ok(CompletionResult {
                        record: saved,
                        applied: true,
                    });
                }
                Err(SchedulerError::Store(JobStoreError::Conflict)) => continue,
                Err(error) => return Err(error),
            }
        }
        Err(SchedulerError::Store(JobStoreError::Conflict))
    }

    fn fail_record(
        &self,
        mut record: JobRecord,
        code: JobFailureCode,
        event: JobEventCode,
    ) -> Result<(), SchedulerError> {
        let now = self.sample_time()?;
        record
            .set_state(JobState::Failed(code), now)
            .map_err(|_| SchedulerError::InvalidTransition)?;
        record.mark_finished(now);
        let saved = self.save_record(record)?;
        self.emit_for_record_deferred(now, event, &saved, Some(reason_for_failure(code)));
        Ok(())
    }

    fn save_record_if_current(
        &self,
        record: JobRecord,
    ) -> Result<Option<JobRecord>, SchedulerError> {
        match self.save_record(record) {
            Ok(saved) => Ok(Some(saved)),
            Err(SchedulerError::Store(JobStoreError::Conflict)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn save_transition_if_current(
        &self,
        record: JobRecord,
        event: JobEventCode,
        reason: Option<JobEventReason>,
    ) -> Result<bool, SchedulerError> {
        let now = self.sample_time()?;
        let Some(saved) = self.save_record_if_current(record)? else {
            return Ok(false);
        };
        self.emit_for_record_deferred(now, event, &saved, reason);
        Ok(true)
    }

    fn remove_active(&self, id: &JobId, control: &Arc<RunControl>) {
        if let Ok(mut runtime) = self.runtime.lock() {
            // Late completion must not detach a replacement run's token.
            if runtime
                .active
                .get(id)
                .is_some_and(|active| Arc::ptr_eq(active, control))
            {
                runtime.active.remove(id);
            }
        }
    }

    fn save_record(&self, record: JobRecord) -> Result<JobRecord, SchedulerError> {
        let id = record.id().clone();
        let revision = record.revision();
        self.store
            .compare_and_swap(&id, revision, record)
            .map_err(SchedulerError::Store)
    }

    fn emit_for_record(
        &self,
        now: TimestampMillis,
        code: JobEventCode,
        record: &JobRecord,
        reason: Option<JobEventReason>,
    ) {
        self.emit_event(record_event(now, code, record, reason));
    }

    fn emit_for_record_deferred(
        &self,
        now: TimestampMillis,
        code: JobEventCode,
        record: &JobRecord,
        reason: Option<JobEventReason>,
    ) {
        self.enqueue_diagnostic(record_event(now, code, record, reason));
    }

    fn emit_event(&self, event: JobDiagnosticEvent) {
        self.enqueue_diagnostic(event);
        self.drain_diagnostics();
    }

    fn enqueue_diagnostic(&self, event: JobDiagnosticEvent) {
        let mut state = self
            .diagnostic_dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Preserve the accepted FIFO when a slow sink fills the queue.
        if state.pending.len() < MAX_RECORDED_JOB_EVENTS {
            state.pending.push_back(event);
        }
    }

    fn drain_diagnostics(&self) {
        let should_drain = {
            let mut state = self
                .diagnostic_dispatch
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.draining {
                false
            } else {
                state.draining = true;
                true
            }
        };
        if !should_drain {
            return;
        }

        let mut reset = DiagnosticDrainReset {
            queue: &self.diagnostic_dispatch,
            armed: true,
        };
        loop {
            let event = {
                let mut state = self
                    .diagnostic_dispatch
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match state.pending.pop_front() {
                    Some(event) => Some(event),
                    None => {
                        state.draining = false;
                        reset.armed = false;
                        None
                    }
                }
            };
            let Some(event) = event else {
                return;
            };
            // Diagnostic delivery is best-effort. An unwinding sink must not
            // change job state or turn a provider's possible side effect into
            // a failed execution outcome.
            let _ = catch_unwind(AssertUnwindSafe(|| self.diagnostics.record(event)));
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnqueueResult {
    pub record: JobRecord,
    pub deduplicated: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DependencyResult {
    Ready,
    Pending,
    Failed,
    PendingAndFailed,
}

fn record_timed_out(record: &JobRecord, now: TimestampMillis) -> bool {
    record
        .started_at()
        .zip(record.constraints().effective_runtime())
        .is_some_and(|(start, runtime)| now.0 >= start.0.saturating_add(runtime.0))
        || record
            .constraints()
            .deadline()
            .is_some_and(|deadline| now >= deadline)
}

fn merge_authorization_unavailable_index(
    index: &mut Option<HashMap<JobId, u64>>,
    persisted: HashMap<JobId, u64>,
) {
    // Startup's list snapshot may race a marker insertion. Merge instead of
    // replacing the live index, and retain the newer revision for each ID.
    let indexed = index.get_or_insert_with(HashMap::new);
    for (id, revision) in persisted {
        indexed
            .entry(id)
            .and_modify(|indexed_revision| *indexed_revision = (*indexed_revision).max(revision))
            .or_insert(revision);
    }
}

fn dependency_result(
    record: &JobRecord,
    states_by_id: &HashMap<JobId, JobState>,
) -> DependencyResult {
    let mut pending = false;
    let mut failed = false;
    for dependency in record.dependencies() {
        let Some(state) = states_by_id.get(dependency.prerequisite()) else {
            failed = true;
            continue;
        };
        if !state.is_terminal() {
            pending = true;
        } else if dependency.requires_success() && !matches!(state, JobState::Succeeded) {
            failed = true;
        }
    }
    match (pending, failed) {
        (true, true) => DependencyResult::PendingAndFailed,
        (true, false) => DependencyResult::Pending,
        (false, true) => DependencyResult::Failed,
        (false, false) => DependencyResult::Ready,
    }
}

fn has_dependency_cycle(records: &[JobRecord]) -> bool {
    let mut indices = HashMap::with_capacity(records.len());
    for (index, record) in records.iter().enumerate() {
        if indices.insert(record.id(), index).is_some() {
            return true;
        }
    }

    let mut remaining = vec![0usize; records.len()];
    let mut dependents = vec![Vec::new(); records.len()];
    let mut ready = VecDeque::new();
    for (index, record) in records.iter().enumerate() {
        for dependency in record.dependencies() {
            // Only edges within this snapshot can form a cycle.
            if let Some(&prerequisite) = indices.get(dependency.prerequisite()) {
                remaining[index] += 1;
                dependents[prerequisite].push(index);
            }
        }
        if remaining[index] == 0 {
            ready.push_back(index);
        }
    }

    let mut removed = 0usize;
    while let Some(prerequisite) = ready.pop_front() {
        removed += 1;
        for &dependent in &dependents[prerequisite] {
            remaining[dependent] -= 1;
            if remaining[dependent] == 0 {
                ready.push_back(dependent);
            }
        }
    }
    removed != records.len()
}

fn effective_priority(record: &JobRecord, now: TimestampMillis, interval: DurationMillis) -> u8 {
    let waited = now.0.saturating_sub(record.created_at().0);
    record
        .priority()
        .rank()
        .saturating_add((waited / interval.0.max(1)).min(3) as u8)
        .min(JobPriority::Urgent.rank())
}

fn record_event(
    now: TimestampMillis,
    code: JobEventCode,
    record: &JobRecord,
    reason: Option<JobEventReason>,
) -> JobDiagnosticEvent {
    JobDiagnosticEvent::new(
        now,
        code,
        JobDiagnosticDetails {
            job_id: Some(record.id().clone()),
            handler: Some(record.handler().clone()),
            attempt: Some(record.attempt_count()),
            correlation: correlation_id(record),
            reason,
            progress: record.progress().cloned(),
        },
    )
}

fn correlation_id(record: &JobRecord) -> Option<JobId> {
    record
        .correlation_ref()
        .and_then(|reference| JobId::new(reference.as_str().to_owned()).ok())
}

fn reason_for_failure(code: JobFailureCode) -> JobEventReason {
    match code {
        JobFailureCode::PermissionDenied => JobEventReason::PermissionDenied,
        JobFailureCode::DeadlineExceeded => JobEventReason::DeadlineExceeded,
        JobFailureCode::Timeout => JobEventReason::Timeout,
        JobFailureCode::MissingHandler => JobEventReason::MissingHandler,
        JobFailureCode::DependencyFailed => JobEventReason::DependencyFailed,
        JobFailureCode::InvalidCheckpoint => JobEventReason::CheckpointRejected,
        JobFailureCode::StoreUnavailable => JobEventReason::StoreUnavailable,
        JobFailureCode::UnsupportedSchema => JobEventReason::UnsupportedSchema,
        _ => JobEventReason::RetryExhausted,
    }
}

#[cfg(test)]
mod authorization_unavailable_index_tests {
    use super::merge_authorization_unavailable_index;
    use crate::model::JobId;
    use std::collections::HashMap;

    #[test]
    fn startup_merge_keeps_a_newer_concurrent_marker_revision() {
        let id = JobId::new("marker-race").unwrap();
        let snapshot_only = JobId::new("snapshot-marker").unwrap();
        let concurrently_inserted = JobId::new("concurrent-marker").unwrap();
        let mut index = Some(HashMap::from([
            (id.clone(), 9),
            (concurrently_inserted.clone(), 11),
        ]));

        merge_authorization_unavailable_index(
            &mut index,
            HashMap::from([(id.clone(), 8), (snapshot_only.clone(), 4)]),
        );

        let index = index.unwrap();
        assert_eq!(index.get(&id), Some(&9));
        assert_eq!(index.get(&snapshot_only), Some(&4));
        assert_eq!(index.get(&concurrently_inserted), Some(&11));
    }
}
