//! Development-only fixed-page launch through the same Session and C3 surface
//! lifecycle used by the Desktop. This worker has no Supervisor or app Data.

pub(super) use super::super::linux_mount_prerequisites::development_servo::VerifiedServoWorker;
use super::super::{
    C3ApplicationProcessIdentity, DevelopmentServoLaunchRecord, ExecutablePayload,
    LinuxExecutionIdentity, ProcessEndpointPolicy, ProcessFilesystemPolicy, ProcessLaunch,
};
use super::{
    application_child_state_from_poll, application_surface_is_live, clear_surface_view,
    fence_app_cleanup, pending_display_clear, poll_fd_is_quiet, present_frame, AppLaunchError,
    BackendError, BootOwnerConsole, C2DesktopApplicationChannelCloseState,
    C2DesktopApplicationSurface, C2DesktopSession, DesktopInput, LinuxProcessOs, ProcessLifecycle,
    ServiceId, SpawnedProcessPidfd,
};
use nagi_desktop_surface_contract::DEVELOPMENT_SERVO_SURFACE_IDENTIFIER;
use nagi_identity_session::SessionLeaseRevalidationHandle;
use std::num::NonZeroU64;
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

type ServoLifecycle = ProcessLifecycle<LinuxProcessOs, ServiceId, DevelopmentServoLaunchRecord>;
type ServoSurface = C2DesktopApplicationSurface<
    C3ApplicationProcessIdentity<DevelopmentServoLaunchRecord>,
    SpawnedProcessPidfd,
>;

const FRAME_WIDTH: u16 = 64;
const FRAME_HEIGHT: u16 = 32;
const MAX_STAGED_WORKER_BYTES: NonZeroU64 = NonZeroU64::new(256 * 1024 * 1024).unwrap();
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const FRAME_DEADLINE: Duration = Duration::from_secs(15);
const CHANNEL_TIMEOUT: Duration = Duration::from_millis(250);

pub(super) fn run(
    console: &mut BootOwnerConsole,
    desktop: &C2DesktopSession,
    media: &Arc<VerifiedServoWorker>,
    session: Arc<SessionLeaseRevalidationHandle>,
    mut login_live: impl FnMut() -> bool,
) -> Result<(), AppLaunchError> {
    if !login_live() || session.check_live().is_err() {
        return Err(BackendError::Revoked.into());
    }
    let worker = Arc::new(media.stage(MAX_STAGED_WORKER_BYTES).map_err(|reason| {
        super::super::log_pid1_stderr(format_args!("nagi-init: development Servo stage {reason}"));
        BackendError::TransportFailure
    })?);
    let identifier = std::str::from_utf8(DEVELOPMENT_SERVO_SURFACE_IDENTIFIER)
        .map_err(|_| BackendError::ProtocolViolation)?;
    let launch = ProcessLaunch {
        service: ServiceId::new(identifier).map_err(|_| BackendError::ProtocolViolation)?,
        executable: ExecutablePayload::DevelopmentServo {
            worker: &worker,
            session: &session,
        },
        arguments: &[],
        execution_identity: LinuxExecutionIdentity::DEVELOPMENT_SERVO,
        endpoint_policy: ProcessEndpointPolicy::DevelopmentServoSurface,
        filesystem_policy: ProcessFilesystemPolicy::PrivateTmpfs,
        required: false,
        release_wait_budget: Duration::from_secs(3),
        cancel_check_interval: POLL_INTERVAL,
    };

    let mut children = ServoLifecycle::new(LinuxProcessOs);
    let handoff = match children.spawn_authorized_application_surface(
        launch,
        || !login_live() || session.check_live().is_err(),
        |pid| Ok(DevelopmentServoLaunchRecord(pid)),
        |pid, record, gate| {
            verify_launch_record(pid, record)?;
            session
                .with_live_session_effect(|| gate.commit())
                .map_err(|_| BackendError::Revoked)?
        },
        verify_launch_record,
    ) {
        Ok(handoff) => handoff,
        Err(error) => {
            super::super::task24_login_cancellation::wait_for_release_child_cleanup(|| {
                use super::super::task24_login_cancellation::LoginCleanupPoll;
                if children.active_len() == 0 {
                    LoginCleanupPoll::Complete
                } else {
                    let _ = children.shutdown(verify_launch_record);
                    LoginCleanupPoll::Pending
                }
            });
            if children.active_len() != 0 {
                fence_app_cleanup(console, false, (children, worker));
            }
            return Err(error.into());
        }
    };

    let mut surface =
        match desktop.attach_c3_application_handoff(handoff, FRAME_WIDTH, FRAME_HEIGHT) {
            Ok(surface) => surface,
            Err(mut failure) => {
                let mut cleared = clear_surface_view(console).is_ok();
                if children
                    .reap_application_surface_for_release_with_pending_clear(
                        failure.c3_owner(),
                        verify_launch_record,
                        pending_display_clear(console, &mut cleared),
                    )
                    .is_err()
                    || failure.retry_application_channel_close()
                        == C2DesktopApplicationChannelCloseState::Unknown
                {
                    fence_app_cleanup(console, cleared, (children, failure, worker));
                }
                ensure_display_cleared(console, cleared)?;
                return Err(BackendError::IdentityRejected.into());
            }
        };

    let outcome = if surface.application_channel_close_state()
        == C2DesktopApplicationChannelCloseState::NotPresent
    {
        show_fixed_frame(console, desktop, &mut surface, &session, &mut login_live)
    } else {
        Err(BackendError::ProtocolViolation)
    };
    let mut cleared = clear_surface_view(console).is_ok();
    let cleanup = surface.retire_before_worker(
        |owner, revoke| {
            let revoked = revoke();
            let receipt = children.reap_application_surface_for_release_with_pending_clear(
                owner,
                verify_launch_record,
                pending_display_clear(console, &mut cleared),
            )?;
            revoked?;
            Ok(receipt)
        },
        |_| BackendError::TransportFailure,
    );
    if cleanup.is_err() || children.active_len() != 0 {
        fence_app_cleanup(console, cleared, (children, surface, worker));
    }
    ensure_display_cleared(console, cleared)?;
    super::super::log_pid1_stderr(format_args!("NAGI_DEV_SERVO_DESKTOP_EXACT_REAP"));
    outcome.map_err(Into::into)
}

fn show_fixed_frame(
    console: &mut BootOwnerConsole,
    desktop: &C2DesktopSession,
    surface: &mut ServoSurface,
    session: &SessionLeaseRevalidationHandle,
    login_live: &mut impl FnMut() -> bool,
) -> Result<(), BackendError> {
    let observer = surface
        .take_surface_observer()
        .map_err(|_| BackendError::TransportFailure)?;
    observer
        .set_read_timeout(Some(CHANNEL_TIMEOUT))
        .map_err(|_| BackendError::TransportFailure)?;
    observer
        .set_write_timeout(Some(CHANNEL_TIMEOUT))
        .map_err(|_| BackendError::TransportFailure)?;
    let pidfd = surface
        .c3_pidfd()
        .as_raw_fd()
        .map_err(|_| BackendError::TransportFailure)?;
    surface
        .initialize()
        .map_err(|_| BackendError::TransportFailure)?;
    surface
        .server_mut()
        .focus(1)
        .map_err(|_| BackendError::ProtocolViolation)?;

    let wait_started = Instant::now();
    loop {
        if !login_live()
            || session.check_live().is_err()
            || !poll_fd_is_quiet(pidfd).unwrap_or(false)
        {
            return Err(BackendError::Revoked);
        }
        if wait_started.elapsed() >= FRAME_DEADLINE {
            return Err(BackendError::Unavailable);
        }
        if poll_fd_is_quiet(observer.as_raw_fd()).map_err(|_| BackendError::TransportFailure)? {
            std::thread::sleep(POLL_INTERVAL);
            continue;
        }
        if surface
            .server_mut()
            .receive_frame()
            .map_err(|_| BackendError::TransportFailure)?
            == Some(true)
        {
            break;
        }
    }

    let mut surface_live = || {
        application_surface_is_live(
            false,
            application_child_state_from_poll(poll_fd_is_quiet(pidfd)),
            &observer,
        )
    };
    let frame = surface
        .server_mut()
        .presented_frame()
        .ok_or(BackendError::ProtocolViolation)?;
    if frame.width != FRAME_WIDTH || frame.height != FRAME_HEIGHT {
        return Err(BackendError::ProtocolViolation);
    }
    present_frame(
        console,
        desktop,
        frame,
        login_live,
        &mut surface_live,
        #[cfg(feature = "linux-home-app")]
        None,
    )?;
    super::super::log_pid1_stderr(format_args!("NAGI_DEV_SERVO_DESKTOP_FRAME_COMMITTED"));

    loop {
        if !login_live() || session.check_live().is_err() || !surface_live() {
            return Err(BackendError::Revoked);
        }
        if let DesktopInput::Key(event) = console
            .next_desktop_input(POLL_INTERVAL)
            .map_err(|_| BackendError::Unavailable)?
        {
            if event.event_type == libnagi::INPUT_EVENT_KEY
                && event.value == 1
                && event.code == libnagi::INPUT_KEY_ESCAPE
            {
                return Ok(());
            }
        }
    }
}

fn verify_launch_record(
    pid: u32,
    record: &DevelopmentServoLaunchRecord,
) -> Result<(), BackendError> {
    if record.0 != pid {
        return Err(BackendError::ProtocolViolation);
    }
    Ok(())
}

fn ensure_display_cleared(
    console: &mut BootOwnerConsole,
    cleared: bool,
) -> Result<(), AppLaunchError> {
    if !cleared && clear_surface_view(console).is_err() {
        return Err(AppLaunchError::DisplayUnavailable);
    }
    Ok(())
}
