//! C3 retains the worker and its exact clone3 identity. The existing PID 1
//! reaper owns waiting and retains the verified media through unknown exits.

use std::net::Shutdown;
use std::num::NonZeroU64;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nagi_identity_session::{
    LocalAiAdmissionError, LocalAiRequestSession, SessionLeaseRevalidationHandle,
};
use nagi_init_spawn_contract::SpawnedProcessPidfd;

use super::linux_local_ai_memory;
use super::linux_local_ai_session_check;
use super::linux_mount_prerequisites::development_model::DevelopmentModelPayloads;
use super::linux_x86_64_process::{LinuxProcessOs, LocalAiWorkerFiles};
use super::{
    BackendError, ExecutablePayload, LinuxExecutionIdentity, ProcessEndpointPolicy,
    ProcessFilesystemPolicy, ProcessLaunch, ProcessLifecycle,
};

#[cfg(feature = "linux-home-app")]
#[path = "linux_local_ai_exchange.rs"]
mod exchange;

const RELEASE_LIMIT: Duration = Duration::from_secs(3);
const REVOKE_INTERVAL: Duration = Duration::from_millis(25);
const REAP_OBSERVATION_LIMIT: Duration = Duration::from_millis(500);

type Lifecycle = ProcessLifecycle<LinuxProcessOs, NonZeroU64, NonZeroU64>;

pub(super) enum LaunchFailure {
    Executable,
    Descriptors,
    Session,
    Launch,
    Identity,
}

impl LaunchFailure {
    pub(super) fn stage(self) -> &'static str {
        match self {
            Self::Executable => "worker_executable",
            Self::Descriptors => "worker_descriptors",
            Self::Session => "session_revalidation",
            Self::Launch => "worker_launch",
            Self::Identity => "worker_identity",
        }
    }
}

pub(super) struct LocalAiWorker {
    children: Lifecycle,
    record: NonZeroU64,
    home_launch: u64,
    child: SpawnedProcessPidfd,
    stream: UnixStream,
    generated_tokens: Option<u8>,
    reap_deadline: Option<Instant>,
}

impl LocalAiWorker {
    pub(super) fn launch(
        record: NonZeroU64,
        home_launch: u64,
        binding: &LocalAiRequestSession,
        current_session: &Arc<SessionLeaseRevalidationHandle>,
        media: Arc<DevelopmentModelPayloads>,
        // Read only the request's cancellation flag. The release callback
        // invokes it with the C1 live effect already held.
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, LaunchFailure> {
        let stop_requested = || linux_local_ai_session_check::stopped(current_session, &cancelled);
        let executable = ExecutablePayload::from_package_executable(media.executable())
            .map_err(|_| LaunchFailure::Executable)?;
        let (files, stream) = LocalAiWorkerFiles::from_verified_media(Arc::clone(&media))
            .map_err(|_| LaunchFailure::Descriptors)?;
        let mut children = Lifecycle::new(LinuxProcessOs);
        let launched = children.spawn_authorized(
            ProcessLaunch {
                service: record,
                executable,
                arguments: &[],
                execution_identity: LinuxExecutionIdentity::LOCAL_AI_WORKER,
                endpoint_policy: ProcessEndpointPolicy::Disabled,
                filesystem_policy: ProcessFilesystemPolicy::LocalAiWorker(files),
                required: false,
                release_wait_budget: RELEASE_LIMIT,
                cancel_check_interval: REVOKE_INTERVAL,
            },
            stop_requested,
            |_| Ok(record),
            |_, _, gate| {
                // A single nonblocking gate write is the only C3 effect here.
                // Preparing the child and waiting for exec happen outside C1.
                binding
                    .admit_spawn(current_session, || {
                        if cancelled() {
                            return Err(BackendError::Cancelled);
                        }
                        gate.commit()
                    })
                    .map_err(|error| match error {
                        LocalAiAdmissionError::Session(_) => BackendError::Revoked,
                        LocalAiAdmissionError::Broker(error) => error,
                    })
            },
            |_, _| Ok(()),
        );
        let process_id = launched.map_err(|error| match error {
            BackendError::Revoked | BackendError::Cancelled => LaunchFailure::Session,
            _ => LaunchFailure::Launch,
        })?;
        match children.duplicate_live_pidfd(process_id, record) {
            Ok(child) => {
                let (worker_file, worker_sha256) = media.worker_pin();
                super::log_pid1_stderr(format_args!(
                    "NAGI_DEV_LOCAL_AI worker=started home_launch={home_launch} attempt={record} worker_pid={process_id} media_generation={} worker_file={worker_file} worker_sha256={worker_sha256}",
                    media.generation()
                ));
                let worker = Self {
                    children,
                    record,
                    home_launch,
                    child,
                    stream,
                    generated_tokens: None,
                    reap_deadline: None,
                };
                // Exec is confirmed. Dropping the worker stops and reaps it.
                linux_local_ai_memory::prefer_for_oom(&worker.child)
                    .map_err(|_| LaunchFailure::Launch)?;
                Ok(worker)
            }
            Err(_) => {
                let _ = stream.shutdown(Shutdown::Both);
                let _ = children.terminate_exact(process_id, record, |_, _| Ok(()));
                Err(LaunchFailure::Identity)
            }
        }
    }

    #[cfg(feature = "linux-home-app")]
    pub(super) fn generate(
        mut self,
        prompt: String,
        deadline: Instant,
        stop_requested: impl Fn() -> bool,
    ) -> Result<String, (nagi_local_ai_channel::Failure, &'static str)> {
        let mut checkpoint = "awaiting_worker_stage";
        let (answer, generated_tokens) = exchange::generate(
            &self.stream,
            self.record,
            prompt,
            deadline,
            stop_requested,
            |observed| checkpoint = observed,
        )
        .map_err(|failure| (failure, checkpoint))?;
        self.generated_tokens = generated_tokens;
        self.reap_deadline = Some(deadline.min(Instant::now() + REAP_OBSERVATION_LIMIT));
        Ok(answer)
    }

    pub(super) fn identity(&self) -> nagi_init_spawn_contract::SpawnedProcessIdentity {
        self.child.identity()
    }
}

impl Drop for LocalAiWorker {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
        let process_id = self.child.process_id();
        match self
            .children
            .terminate_exact(process_id, self.record, |_, _| Ok(()))
        {
            Ok(()) => {}
            Err(BackendError::TransportFailure) => {
                super::log_pid1_stderr(format_args!(
                    "NAGI_DEV_LOCAL_AI worker=reap_pending home_launch={} attempt={} worker_pid={process_id}",
                    self.home_launch, self.record
                ));
                let Some(deadline) = self.reap_deadline else {
                    return;
                };

                // SIGKILL can return before the wait status exists. This
                // lifecycle owns only this request's worker; terminate_exact
                // moved that same entry to quarantine. Poll's cleanup removes
                // it only after collecting the exact child's wait status.
                loop {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        // The PID 1 reaper still owns the existing ticket and
                        // retains the media and the global worker reservation.
                        return;
                    }
                    if self.children.poll(|_, _| Ok(())).is_ok() && self.children.active_len() == 0
                    {
                        break;
                    }
                    std::thread::sleep(remaining.min(REVOKE_INTERVAL));
                }
            }
            Err(_) => {
                super::log_pid1_stderr(format_args!(
                    "NAGI_DEV_LOCAL_AI failure_stage=worker_cleanup_identity home_launch={} attempt={}",
                    self.home_launch, self.record
                ));
                return;
            }
        }
        let log_reaped = |observation| {
            super::log_pid1_stderr(format_args!(
                "NAGI_DEV_LOCAL_AI worker=reaped home_launch={} attempt={} worker_pid={process_id}{observation}",
                self.home_launch, self.record
            ));
        };
        match self.generated_tokens {
            Some(tokens) => log_reaped(format_args!(" generated_tokens={tokens}")),
            None => log_reaped(format_args!("")),
        }
    }
}
