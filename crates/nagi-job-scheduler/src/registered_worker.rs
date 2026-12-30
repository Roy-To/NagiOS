//! Host adapter for scheduling a worker already registered with a supervisor.

use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::{
    CancellationToken, HandlerContext, HandlerOutcome, HandlerRef, JobFailureCode, JobHandler,
    JobId, JobRecord,
};

pub enum WorkerStartError {
    NotStarted(JobFailureCode),
    OutcomeUnknown(JobFailureCode),
}

pub enum WorkerExit {
    Completed,
    Failed(JobFailureCode),
    Cancelled,
}

pub struct WorkerCompletion<E> {
    pub execution: E,
    pub job: JobId,
    pub attempt: u8,
    pub exit: WorkerExit,
}

pub trait RegisteredWorkerSupervisor: Send + Sync {
    type Registration: Send + Sync;
    type Execution: Eq;

    /// The supervisor validates its registration and the current session at
    /// start. It derives the executable from the registration and owns spawn.
    fn start(
        &self,
        registration: &Self::Registration,
        job: &JobRecord,
        cancellation: &CancellationToken,
    ) -> Result<Self::Execution, WorkerStartError>;

    /// Resolve typed completion and exact child exit. On cancellation, stop and
    /// reap the reserved execution before returning a terminal result.
    fn finish(
        &self,
        execution: &Self::Execution,
        cancellation: &CancellationToken,
    ) -> Result<WorkerCompletion<Self::Execution>, JobFailureCode>;
}

/// A composition-time binding between a scheduler handler and a supervisor
/// registration. The job request only chooses an existing handler reference.
pub struct RegisteredWorker<S: RegisteredWorkerSupervisor> {
    handler: HandlerRef,
    registration: S::Registration,
    supervisor: S,
}

impl<S: RegisteredWorkerSupervisor> RegisteredWorker<S> {
    pub fn new(handler: HandlerRef, registration: S::Registration, supervisor: S) -> Self {
        Self {
            handler,
            registration,
            supervisor,
        }
    }
}

impl<S: RegisteredWorkerSupervisor> JobHandler for RegisteredWorker<S> {
    fn handler_ref(&self) -> HandlerRef {
        self.handler.clone()
    }

    fn execute(&self, context: &mut HandlerContext) -> HandlerOutcome {
        let cancellation = context.cancellation_token();
        if cancellation.is_cancelled() {
            return HandlerOutcome::Cancelled;
        }
        let job = context.record();
        // A panic can occur after spawn or before the exact child is reaped.
        // Without a supervisor result, recovery must resolve the execution.
        let execution = match catch_unwind(AssertUnwindSafe(|| {
            self.supervisor
                .start(&self.registration, job, &cancellation)
        })) {
            Ok(Ok(execution)) => execution,
            Ok(Err(WorkerStartError::NotStarted(code))) => return HandlerOutcome::Failed(code),
            Ok(Err(WorkerStartError::OutcomeUnknown(code))) => {
                return HandlerOutcome::OutcomeUnknown(code)
            }
            Err(_) => return HandlerOutcome::OutcomeUnknown(JobFailureCode::HandlerUnavailable),
        };
        let completion = match catch_unwind(AssertUnwindSafe(|| {
            self.supervisor.finish(&execution, &cancellation)
        })) {
            Ok(Ok(completion)) => completion,
            Ok(Err(code)) => return HandlerOutcome::OutcomeUnknown(code),
            Err(_) => return HandlerOutcome::OutcomeUnknown(JobFailureCode::HandlerUnavailable),
        };
        if completion.execution != execution
            || &completion.job != job.id()
            || completion.attempt != job.attempt_count()
        {
            return HandlerOutcome::OutcomeUnknown(JobFailureCode::HandlerUnavailable);
        }
        match completion.exit {
            WorkerExit::Completed => HandlerOutcome::Succeeded,
            WorkerExit::Failed(code) => HandlerOutcome::Failed(code),
            WorkerExit::Cancelled => HandlerOutcome::Cancelled,
        }
    }
}
