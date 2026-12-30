//! C3 retains the worker and its exact clone3 identity. The existing PID 1
//! reaper owns waiting and retains the verified media through unknown exits.

use std::net::Shutdown;
use std::num::NonZeroU64;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use nagi_identity_session::{
    LiveStatus, LocalAiAdmissionError, LocalAiRequestSession, SessionLeaseRevalidationHandle,
};
use nagi_init_spawn_contract::SpawnedProcessPidfd;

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
        let stop_requested = || {
            cancelled()
                || !current_session
                    .try_live_snapshot()
                    .is_ok_and(|snapshot| snapshot.status() == LiveStatus::Live)
        };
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
                Ok(Self {
                    children,
                    record,
                    home_launch,
                    child,
                    stream,
                    generated_tokens: None,
                })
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
        deadline: std::time::Instant,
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
        Ok(answer)
    }

    pub(super) fn identity(&self) -> nagi_init_spawn_contract::SpawnedProcessIdentity {
        self.child.identity()
    }
}

impl Drop for LocalAiWorker {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
        // A failed bounded termination leaves the existing exact reap ticket
        // registered with both the media and global worker reservation.
        let process_id = self.child.process_id();
        let retired = self
            .children
            .terminate_exact(process_id, self.record, |_, _| Ok(()));
        let state = if retired.is_ok() {
            "reaped"
        } else {
            "reap_pending"
        };
        let log = |observation| {
            super::log_pid1_stderr(format_args!(
                "NAGI_DEV_LOCAL_AI worker={state} home_launch={} attempt={} worker_pid={process_id}{observation}",
                self.home_launch, self.record
            ));
        };
        match (retired.is_ok(), self.generated_tokens) {
            (true, Some(tokens)) => log(format_args!(" generated_tokens={tokens}")),
            _ => log(format_args!("")),
        }
    }
}
