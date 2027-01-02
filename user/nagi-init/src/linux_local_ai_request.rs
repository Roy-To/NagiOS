//! Bounded development-only Home request owner. Each instance belongs to the
//! exact Home child serving the inherited endpoint.

use std::cell::Cell;
use std::io;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nagi_home_owner_channel::{LocalAiOperation, LocalAiResult};
use nagi_identity_session::{
    LocalAiAdmissionError, LocalAiRequestSession, SessionLeaseRevalidationHandle,
};
use nagi_local_ai_channel::Failure;
use nagi_model::MemoryAdmissionAccount;

use super::linux_local_ai_memory::{with_admission, GuestMemory, PROVISIONAL_MINIMUM_BYTES};
use super::linux_local_ai_session_check;
use super::linux_local_ai_worker::{LaunchFailure, LocalAiWorker};
use super::linux_mount_prerequisites::development_model::{
    DevelopmentModelMount, DevelopmentModelPayloads,
};

const REQUEST_LIMIT: Duration = Duration::from_secs(120);
type Session = Arc<SessionLeaseRevalidationHandle>;

struct Completion {
    binding: LocalAiRequestSession,
    result: Option<String>,
}

struct Job {
    attempt: NonZeroU64,
    binding: LocalAiRequestSession,
    prompt: String,
    cancel: Arc<AtomicBool>,
    deadline: Instant,
    completion: mpsc::SyncSender<Completion>,
}

struct Active {
    attempt: NonZeroU64,
    cancel: Arc<AtomicBool>,
    completion: mpsc::Receiver<Completion>,
}

pub(super) struct Requests {
    session: Session,
    home_launch: u64,
    sender: Option<mpsc::SyncSender<Job>>,
    worker: Option<JoinHandle<()>>,
    active: Option<Active>,
    last_attempt: u64,
}

impl Requests {
    pub(super) fn start(
        session: Session,
        mount: Arc<DevelopmentModelMount>,
        home_launch: u64,
    ) -> Option<Self> {
        let (sender, queue) = mpsc::sync_channel::<Job>(1);
        let worker_session = Arc::clone(&session);
        let worker = thread::Builder::new()
            .name("nagi-home-local-ai".into())
            .spawn(move || {
                while let Ok(job) = queue.recv() {
                    execute(&worker_session, &mount, home_launch, job);
                }
            })
            .ok()?;
        Some(Self {
            session,
            home_launch,
            sender: Some(sender),
            worker: Some(worker),
            active: None,
            last_attempt: 0,
        })
    }

    pub(super) fn handle(
        &mut self,
        operation: LocalAiOperation,
        check_child: impl Fn() -> io::Result<()>,
    ) -> io::Result<LocalAiResult> {
        match operation {
            LocalAiOperation::Start { prompt } => self.submit(prompt, check_child),
            LocalAiOperation::Poll { attempt } => {
                let Some(active) = self
                    .active
                    .as_ref()
                    .filter(|job| job.attempt == attempt && !job.cancel.load(Ordering::Acquire))
                else {
                    return Ok(LocalAiResult::Unavailable);
                };
                let done = match active.completion.try_recv() {
                    Ok(done) => done,
                    Err(mpsc::TryRecvError::Empty) => {
                        return Ok(LocalAiResult::Pending { attempt })
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.active = None;
                        log_failure(self.home_launch, attempt, "completion_disconnected", None);
                        return Ok(LocalAiResult::Failed { attempt });
                    }
                };
                self.active = None;
                done.binding
                    .deliver(&self.session, || {
                        check_child()?;
                        Ok(match done.result {
                            Some(text) => LocalAiResult::Answer { attempt, text },
                            None => LocalAiResult::Failed { attempt },
                        })
                    })
                    .map_err(|_| io::Error::from(io::ErrorKind::PermissionDenied))?
            }
            LocalAiOperation::Cancel { attempt } => {
                let Some(active) = self.active.as_ref().filter(|job| job.attempt == attempt) else {
                    return Ok(LocalAiResult::Unavailable);
                };
                active.cancel.store(true, Ordering::Release);
                // The worker owns the cancelled job until cleanup. Retain its
                // receiver to prevent starting another job before then, and
                // keep its terminal payload unavailable.
                self.discard_cancelled_if_finished();
                Ok(LocalAiResult::Cancelled { attempt })
            }
        }
    }

    pub(super) fn reply_written(&self, result: &LocalAiResult) {
        let (state, attempt) = match result {
            LocalAiResult::Accepted { attempt } => ("accepted", attempt),
            LocalAiResult::Answer { attempt, .. } => ("answer_written", attempt),
            LocalAiResult::Failed { attempt } => ("failed", attempt),
            LocalAiResult::Cancelled { attempt } => ("cancelled", attempt),
            _ => return,
        };
        super::log_pid1_stderr(format_args!(
            "NAGI_DEV_LOCAL_AI owner={state} home_launch={} attempt={attempt}",
            self.home_launch
        ));
    }

    fn discard_cancelled_if_finished(&mut self) {
        if self.active.as_ref().is_some_and(|job| {
            job.cancel.load(Ordering::Acquire)
                && !matches!(job.completion.try_recv(), Err(mpsc::TryRecvError::Empty))
        }) {
            self.active = None;
        }
    }

    fn submit(
        &mut self,
        prompt: String,
        check_child: impl Fn() -> io::Result<()>,
    ) -> io::Result<LocalAiResult> {
        self.discard_cancelled_if_finished();
        let Some(attempt) = self.last_attempt.checked_add(1).and_then(NonZeroU64::new) else {
            return Ok(LocalAiResult::Unavailable);
        };
        let (completion, result) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let deadline = Instant::now() + REQUEST_LIMIT;
        let publish = LocalAiRequestSession::admit_request(&self.session, |binding| {
            check_child().map_err(|_| LocalAiResult::Unavailable)?;
            if self.active.is_some() {
                return Err(LocalAiResult::Busy);
            }
            let sender = self.sender.as_ref().ok_or(LocalAiResult::Unavailable)?;
            sender
                .try_send(Job {
                    attempt,
                    binding,
                    prompt,
                    deadline,
                    completion,
                    cancel: Arc::clone(&cancel),
                })
                .map_err(|error| match error {
                    mpsc::TrySendError::Full(_) => LocalAiResult::Busy,
                    mpsc::TrySendError::Disconnected(_) => LocalAiResult::Unavailable,
                })
        });
        match publish {
            Ok(()) => {
                self.last_attempt = attempt.get();
                self.active = Some(Active {
                    attempt,
                    cancel,
                    completion: result,
                });
                Ok(LocalAiResult::Accepted { attempt })
            }
            Err(LocalAiAdmissionError::Broker(result)) => Ok(result),
            Err(LocalAiAdmissionError::Session(_)) => Err(io::ErrorKind::PermissionDenied.into()),
        }
    }
}

impl Drop for Requests {
    fn drop(&mut self) {
        if let Some(job) = self.active.take() {
            job.cancel.store(true, Ordering::Release);
        }
        self.sender.take();
        // Existing Home retirement waits for this owner thread after it has
        // stopped serving requests. Never hand work to a replacement Home.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Default)]
struct DeadlineObservation(Cell<bool>);

impl DeadlineObservation {
    fn check(&self, expired: bool) -> bool {
        if expired {
            self.0.set(true);
        }
        expired
    }

    fn stop_stage(&self, deadline_stage: &'static str) -> &'static str {
        // Classify from the check that stopped work. Returning from media I/O
        // or exact-child cleanup can take long enough to cross the deadline.
        if self.0.get() {
            deadline_stage
        } else {
            "session_revalidation"
        }
    }
}

fn execute(session: &Session, mount: &Arc<DevelopmentModelMount>, home_launch: u64, job: Job) {
    let cancelled = || job.cancel.load(Ordering::Acquire);
    let deadline = DeadlineObservation::default();
    let expired = || deadline.check(Instant::now() >= job.deadline);
    let session_stopped = || linux_local_ai_session_check::stopped(session, cancelled);
    let stopped = || expired() || session_stopped() || expired();
    let mut worker_checkpoint = None;
    let result = (|| {
        let media = Arc::new(
            DevelopmentModelPayloads::verify_while(Arc::clone(mount), stopped).map_err(
                |error| match error {
                    "model_payload_cancelled" => deadline.stop_stage("media_revalidation_deadline"),
                    _ => "media_revalidation",
                },
            )?,
        );
        if stopped() {
            return Err(deadline.stop_stage("media_revalidation_deadline"));
        }
        let memory = MemoryAdmissionAccount::new(GuestMemory, 0);
        let text = with_admission(&memory, PROVISIONAL_MINIMUM_BYTES, || {
            let worker = LocalAiWorker::launch(
                job.attempt,
                home_launch,
                &job.binding,
                session,
                media,
                || cancelled() || expired(),
            )
            .map_err(|failure| match failure {
                LaunchFailure::Session => deadline.stop_stage("worker_launch_deadline"),
                _ => failure.stage(),
            })?;
            worker
                .generate(job.prompt, job.deadline, session_stopped)
                .map_err(|(failure, checkpoint)| {
                    if matches!(failure, Failure::EngineExited | Failure::Deadline) {
                        worker_checkpoint = Some(checkpoint);
                    }
                    exchange_failure_stage(failure)
                })
        })?;
        if text.trim().is_empty()
            || text
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r'))
        {
            return Err("answer_validation");
        }
        Ok(text)
    })();
    if !job.cancel.load(Ordering::Acquire) {
        let result = match result {
            Ok(text) => Some(text),
            Err(stage) => {
                log_failure(home_launch, job.attempt, stage, worker_checkpoint);
                None
            }
        };
        let _ = job.completion.try_send(Completion {
            binding: job.binding,
            result,
        });
    }
}

fn exchange_failure_stage(failure: Failure) -> &'static str {
    match failure {
        Failure::ModelUnavailable | Failure::ModelMismatch => "model_loading",
        Failure::MemoryUnavailable | Failure::InsufficientMemory => "model_memory",
        Failure::Deadline => "worker_exchange_deadline",
        Failure::Cancelled => "session_revalidation",
        Failure::OutputTooLarge => "answer_validation",
        Failure::EngineExited => "worker_exited",
        Failure::Transport => "worker_exchange",
        Failure::Busy | Failure::InvalidRequest => "worker_request",
    }
}

fn log_failure(
    home_launch: u64,
    attempt: NonZeroU64,
    stage: &str,
    worker_checkpoint: Option<&str>,
) {
    if let Some(checkpoint) = worker_checkpoint {
        super::log_pid1_stderr(format_args!(
            "NAGI_DEV_LOCAL_AI failure_stage={stage} home_launch={home_launch} attempt={attempt} worker_checkpoint={checkpoint}"
        ));
    } else {
        super::log_pid1_stderr(format_args!(
            "NAGI_DEV_LOCAL_AI failure_stage={stage} home_launch={home_launch} attempt={attempt}"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::DeadlineObservation;
    use std::cell::Cell;

    #[test]
    fn cleanup_does_not_reclassify_an_earlier_session_stop() {
        let expired = Cell::new(false);
        let observation = DeadlineObservation::default();
        for stage in ["media_revalidation_deadline", "worker_launch_deadline"] {
            expired.set(false);
            assert!(!observation.check(expired.get()));
            expired.set(true);
            assert_eq!(observation.stop_stage(stage), "session_revalidation");
        }
    }

    #[test]
    fn an_observed_deadline_keeps_the_stage_where_work_stopped() {
        for stage in ["media_revalidation_deadline", "worker_launch_deadline"] {
            let observation = DeadlineObservation::default();
            assert!(observation.check(true));
            assert_eq!(observation.stop_stage(stage), stage);
        }
    }
}
