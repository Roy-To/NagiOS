//! Product Desktop launch uses the C1 session, installed package and C3 child.

use super::linux_c3_boot_launch::AuthenticatedBootService;
use super::linux_desktop_surface_entry::{
    C2DesktopApplicationChannelCloseState, C2DesktopApplicationSurface, C2DesktopRetireError,
    C2DesktopSession, C2DesktopSurfaceReaper,
};
#[cfg(feature = "linux-notification-owner")]
use super::linux_notification_runtime::DesktopNotificationOwner;
use super::linux_owner_registration_console::{BootOwnerConsole, DesktopInput};
use super::linux_task24_endpoint_launch::{revoke_login_record, BootLoginIssuer};
use super::linux_x86_64_process::LinuxProcessOs;
use super::{
    spawn_with_supervisor, BackendError, C3ApplicationExactReapReceipt,
    C3ApplicationProcessIdentity, ProcessLifecycle, ServiceExitStatus,
};
use crate::desktop_shell_model::{AppId, ShellAction, ShellModel};
#[cfg(feature = "linux-home-app")]
use crate::home_notification::{
    presentation_locale, HomeNotification, HomeNotificationSource, STRIP_HEIGHT,
};
use crate::profile_volume_notes_owner::AppStorageOwners;
#[cfg(feature = "linux-home-app")]
use crate::profile_volume_notes_owner::AuthorizedAppStorageSessionGuard;
#[cfg(feature = "linux-settings-surface")]
use crate::settings_store::preferences::ConfirmedSettingsCommit;
use libnagi::launch::{LaunchPlacement, LaunchRecord};
use nagi_desktop_surface_contract::{
    InputSecurityMode, SurfaceFrame, SurfaceInputKind, SurfaceServer, SurfaceServerError,
};
#[cfg(feature = "linux-home-app")]
use nagi_init_package_provider::package_trust::InstalledPackageInventory;
use nagi_init_package_provider::package_trust::{
    InstalledPackageBlobStore, PackageSecurityProvider, PackageServiceSessionOwner,
    PackageServiceSessionOwnerError,
};
use nagi_init_spawn_contract::SpawnedProcessPidfd;
use nagi_service_contract::ServiceId;
use std::collections::VecDeque;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(all(linux_dev_terminal_session_end, not(feature = "linux-terminal-app")))]
compile_error!("linux_dev_terminal_session_end requires linux-terminal-app");

#[derive(Clone)]
struct ApplicationLaunch {
    app: AppId,
    note: Option<nagi_model::ObjectId>,
    #[cfg(all(feature = "linux-home-app", feature = "linux-files-app"))]
    files_item: Option<files_owner::HomeSelection>,
}

impl ApplicationLaunch {
    fn app(app: AppId) -> Self {
        Self {
            app,
            note: None,
            #[cfg(all(feature = "linux-home-app", feature = "linux-files-app"))]
            files_item: None,
        }
    }
}

/// Runs the thread that carries out one app's saves. If the thread cannot be
/// kept out of the Data start reserve, it ends and the app's channel closes.
#[cfg(any(
    feature = "linux-files-app",
    feature = "linux-notes-app",
    feature = "linux-calendar-app",
    feature = "linux-settings-surface"
))]
fn serve_app_saves(serve: impl FnOnce()) {
    if let Err(error) = super::linux_data_start_reserve::serve_app_saves(serve) {
        super::log_pid1_stderr(format_args!(
            "nagi-init: app saves are off; could not protect the Data start reserve ({error})"
        ));
    }
}

const APP_CLOSE_INPUT_DRAIN: Duration = Duration::from_secs(1);
const DISPLAY_CLEAR_RETRY_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Clone, Copy)]
struct SurfaceDispatchInput {
    kind: SurfaceInputKind,
    input_monotonic_ns: Option<u64>,
}

#[derive(Clone, Copy)]
struct DisplayedSurfaceFrame {
    width: u16,
    height: u16,
    frame_id: u64,
    displayed_monotonic_ns: Option<u64>,
}

#[cfg(nagi_dev_servo_media)]
#[path = "linux_release_desktop_servo.rs"]
mod development_servo;

#[path = "linux_release_desktop_pidfd.rs"]
mod pidfd_liveness;
use pidfd_liveness::{application_child_state_from_poll, ApplicationChildState};

#[cfg(feature = "linux-files-app")]
#[path = "linux_release_files_owner.rs"]
mod files_owner;

#[cfg(feature = "linux-files-app")]
#[path = "linux_release_files_confirmation.rs"]
mod files_confirmation;

#[cfg(feature = "linux-notes-app")]
#[path = "linux_release_notes_owner.rs"]
mod notes_owner;

#[cfg(feature = "linux-calendar-app")]
#[path = "linux_release_calendar_owner.rs"]
mod calendar_owner;

#[cfg(feature = "linux-settings-surface")]
#[path = "linux_release_settings_owner.rs"]
mod settings_owner;

#[cfg(feature = "linux-settings-surface")]
#[path = "linux_release_saved_settings.rs"]
mod saved_settings;

#[cfg(feature = "linux-home-app")]
#[path = "linux_release_home_owner.rs"]
mod home_owner;

#[path = "linux_release_pointer.rs"]
mod pointer;

#[path = "linux_release_desktop_worker.rs"]
mod worker;

#[cfg(feature = "linux-files-app")]
type AppFilesBroker = Option<files_owner::FilesBroker>;
#[cfg(not(feature = "linux-files-app"))]
type AppFilesBroker = ();

#[cfg(feature = "linux-notes-app")]
type AppNotesBroker = Option<notes_owner::NotesBroker>;
#[cfg(not(feature = "linux-notes-app"))]
type AppNotesBroker = ();

#[cfg(feature = "linux-calendar-app")]
type AppCalendarBroker = Option<calendar_owner::CalendarBroker>;
#[cfg(not(feature = "linux-calendar-app"))]
type AppCalendarBroker = ();

#[cfg(feature = "linux-settings-surface")]
type AppSettingsBroker = Option<settings_owner::SettingsBroker>;
#[cfg(not(feature = "linux-settings-surface"))]
type AppSettingsBroker = ();
#[cfg(feature = "linux-home-app")]
type AppHomeBroker = Option<home_owner::HomeBroker<ApplicationLaunch>>;
#[cfg(not(feature = "linux-home-app"))]
type AppHomeBroker = ();

/// The apps that this build can start, by the ID of their signed package.
const STARTABLE: &[(AppId, &str)] = &[
    (AppId::Notes, "org.nagi.notes"),
    #[cfg(feature = "linux-files-app")]
    (AppId::Files, "org.nagi.files"),
    #[cfg(any(linux_task24_settings, feature = "linux-settings-surface"))]
    (AppId::Settings, "org.nagi.settings"),
    #[cfg(any(
        all(linux_task24_calendar_app, not(nagi_release_build)),
        feature = "linux-calendar-app"
    ))]
    (AppId::Calendar, "org.nagi.calendar"),
    #[cfg(feature = "linux-home-app")]
    (AppId::Home, "org.nagi.home"),
    #[cfg(feature = "linux-terminal-app")]
    (AppId::Terminal, "org.nagi.terminal"),
];

type AppLifecycle = ProcessLifecycle<LinuxProcessOs, ServiceId, LaunchRecord>;

pub(super) struct UserLogout(());

#[derive(Debug)]
enum AppLaunchError {
    Backend(BackendError),
    DisplayUnavailable,
}

impl From<BackendError> for AppLaunchError {
    fn from(error: BackendError) -> Self {
        Self::Backend(error)
    }
}

#[cfg(all(
    feature = "linux-home-app",
    feature = "linux-notification-owner",
    feature = "linux-settings-surface"
))]
impl HomeNotificationSource for DesktopNotificationOwner {
    fn read_home_notification(
        &self,
        locale: &nagi_i18n::LocaleContext,
    ) -> Result<
        Option<nagi_notification_core::NotificationUiView>,
        nagi_notification_core::NotificationError,
    > {
        DesktopNotificationOwner::read_home_notification(self, locale)
    }

    fn monotonic_now(&self) -> nagi_notification_core::Timestamp {
        DesktopNotificationOwner::monotonic_now(self)
    }
}

pub(super) fn run(
    console: &mut BootOwnerConsole,
    boot: &AuthenticatedBootService<'_>,
    authority: &BootLoginIssuer<'_>,
    login_lease: super::pid1_live_peer_supplier::SessionLease,
    release: &super::linux_task24_endpoint_launch::ReleasePackages<'_>,
    storage: &mut AppStorageOwners,
    #[cfg(nagi_dev_local_ai)] development_model_mount: Option<
        &Arc<super::linux_mount_prerequisites::development_model::DevelopmentModelMount>,
    >,
    #[cfg(nagi_dev_servo_media)] development_servo_media: Option<
        &Arc<development_servo::VerifiedServoWorker>,
    >,
    #[cfg(feature = "linux-notification-owner")] notifications: Option<&DesktopNotificationOwner>,
    locale: nagi_localization::Locale,
    #[cfg(feature = "linux-files-app")]
    login_child: &super::linux_task24_endpoint_launch::RetainedLoginChild,
    mut login_live: impl FnMut() -> bool,
) -> Result<UserLogout, BackendError> {
    eprintln!("nagi-init: release Desktop entered");
    // A mistyped test entry must not pass for a run without one.
    #[cfg(linux_dev_terminal_session_end)]
    crate::terminal_session_end_entry::selected().map_err(|_| BackendError::ProtocolViolation)?;
    let desktop = authority
        .desktop_session(login_lease)
        .map_err(|_| BackendError::IdentityRejected)?;
    #[cfg(all(nagi_dev_local_ai, not(feature = "linux-home-app")))]
    let _ = development_model_mount;
    let mut model = ShellModel::new(locale);
    #[cfg(nagi_dev_servo_media)]
    if development_servo_media.is_some() {
        model.enable_development_servo();
    }
    #[cfg(all(
        feature = "linux-home-app",
        any(feature = "linux-notes-app", feature = "linux-files-app")
    ))]
    let home_search_consent = Arc::new(home_owner::consent::SearchConsent::default());
    #[cfg(feature = "linux-settings-surface")]
    let mut settings = saved_settings::SessionSettings::new(locale);
    #[cfg(feature = "linux-settings-surface")]
    apply_saved_settings(&mut model, &mut settings, authority, login_lease, storage);
    #[cfg(all(
        feature = "linux-notification-owner",
        not(all(feature = "linux-home-app", feature = "linux-settings-surface"))
    ))]
    let _ = notifications;
    let mut pointer = pointer::PointerDevice::open(
        libnagi::SURFACE_WIDTH as u16,
        libnagi::SURFACE_HEIGHT as u16,
    );
    let mut children = AppLifecycle::new(LinuxProcessOs);
    let mut placement_id = 1u64;
    console.begin_desktop_display_observation();
    let initial_frame = render_desktop_if_login_live(console, &desktop, &model, &mut login_live);
    console.finish_desktop_display_observation(initial_frame.is_ok());
    initial_frame?;
    eprintln!("nagi-init: release Desktop initial frame committed");
    #[cfg(nagi_dev_sdk_sample)]
    {
        let sample_session = authority
            .desktop_session_revalidation(login_lease)
            .map_err(|_| BackendError::Revoked)?;
        if let Err(error) = run_development_sdk_sample(
            &mut children,
            &release.installed,
            &release.installed_store,
            sample_session,
            locale,
        ) {
            if children.active_len() != 0 {
                fence_app_cleanup(console, false, children);
            }
            return Err(error);
        }
        placement_id += 1;
    }
    loop {
        check_desktop_liveness(boot, &mut login_live, "before_input")?;
        desktop
            .with_live_session_effect(|_| ())
            .map_err(|_| release_login_revoked("before_input", "session"))?;
        let report = match pointer.as_mut().map(pointer::PointerDevice::read_report) {
            Some(Ok(report)) => report,
            Some(Err(_)) => {
                pointer = None;
                None
            }
            None => None,
        };
        let received_pointer = report.is_some();
        let pointer_action = if let Some(report) = report {
            check_desktop_liveness(boot, &mut login_live, "after_pointer")?;
            desktop
                .with_live_session_effect(|_| shell_pointer_action(&mut model, report))
                .map_err(|_| release_login_revoked("desktop_pointer", "session"))?
        } else {
            ShellAction::Ignored
        };
        let action = if is_desktop_activation(pointer_action) {
            pointer_action
        } else {
            let wait = if received_pointer {
                0
            } else if pointer.is_some() {
                10
            } else {
                50
            };
            let input = console
                .next_desktop_input(Duration::from_millis(wait))
                .map_err(|_| BackendError::Unavailable)?;
            check_desktop_liveness(boot, &mut login_live, "after_input")?;
            match input {
                DesktopInput::Idle | DesktopInput::Other => pointer_action,
                // The shell uses only press edges, so only its focus needs repainting.
                DesktopInput::SyncLost => ShellAction::Redraw,
                DesktopInput::Key(event) => {
                    let key_action = desktop
                        .with_live_session_effect(|_| model.on_key(event.event))
                        .map_err(|_| release_login_revoked("desktop_input", "session"))?;
                    if key_action == ShellAction::Ignored {
                        pointer_action
                    } else {
                        key_action
                    }
                }
            }
        };
        match action {
            ShellAction::Ignored => {}
            ShellAction::Redraw => {
                render_desktop_if_login_live(console, &desktop, &model, &mut login_live)?
            }
            ShellAction::Logout => return Ok(UserLogout(())),
            #[cfg(nagi_dev_servo_media)]
            ShellAction::LaunchDevelopmentServo => {
                let media = development_servo_media.ok_or(BackendError::Unavailable)?;
                let session = authority
                    .desktop_session_revalidation(login_lease)
                    .map_err(|_| BackendError::Revoked)?;
                let outcome = with_application_pointer_route(&mut pointer, |_| {
                    development_servo::run(console, &desktop, media, session, || {
                        check_desktop_liveness(boot, &mut login_live, "servo_surface").is_ok()
                    })
                });
                match outcome {
                    Ok(()) => {}
                    Err(AppLaunchError::Backend(error)) => super::log_pid1_stderr(format_args!(
                        "nagi-init: development Servo stopped ({error:?})"
                    )),
                    Err(AppLaunchError::DisplayUnavailable) => {
                        return Err(BackendError::Unavailable)
                    }
                }
                check_desktop_liveness(boot, &mut login_live, "after_servo")?;
                render_desktop_if_login_live(console, &desktop, &model, &mut login_live)?;
            }
            ShellAction::Launch(app) => {
                let mut open = |requested: ApplicationLaunch| {
                    let app = requested.app;
                    let chosen = with_application_pointer_route(&mut pointer, |pointer| {
                        placement_id = placement_id
                            .checked_add(1)
                            .ok_or(BackendError::Unavailable)?;
                        super::log_pid1_stderr(format_args!(
                            "{}",
                            super::linux_service_lifecycle_log::app_start_line(placement_id)
                        ));
                        #[cfg(all(
                            feature = "linux-home-app",
                            feature = "linux-notification-owner",
                            feature = "linux-settings-surface"
                        ))]
                        let allowed_notifications = notifications
                            .filter(|_| {
                                app == AppId::Home
                                    && settings.home_notifications_enabled()
                                    && settings.home_focus_allows_notifications()
                            })
                            .map(|source| source as &dyn HomeNotificationSource);
                        #[cfg(all(
                            feature = "linux-home-app",
                            not(all(
                                feature = "linux-notification-owner",
                                feature = "linux-settings-surface"
                            ))
                        ))]
                        let allowed_notifications = None;
                        #[cfg(feature = "linux-settings-surface")]
                        let settings_publisher = if requested.app == AppId::Settings {
                            settings.publisher_for_new_owner()
                        } else {
                            settings.publisher()
                        };
                        let chosen = match launch(
                            requested,
                            placement_id,
                            &desktop,
                            authority,
                            login_lease,
                            &release.system,
                            &release.system_store,
                            storage,
                            model.locale(),
                            &mut children,
                            console,
                            pointer,
                            #[cfg(feature = "linux-settings-surface")]
                            settings_publisher,
                            #[cfg(feature = "linux-home-app")]
                            allowed_notifications,
                            #[cfg(all(nagi_dev_local_ai, feature = "linux-home-app"))]
                            development_model_mount,
                            #[cfg(all(
                                feature = "linux-home-app",
                                any(feature = "linux-notes-app", feature = "linux-files-app")
                            ))]
                            Arc::clone(&home_search_consent),
                            #[cfg(feature = "linux-files-app")]
                            login_child,
                            || {
                                login_live()
                                    && matches!(
                                        boot.poll_task24_required_identity_exit(),
                                        Ok(false)
                                    )
                            },
                        ) {
                            Ok(chosen) if children.active_len() == 0 => chosen,
                            Err(AppLaunchError::DisplayUnavailable) => {
                                return Err(BackendError::Unavailable);
                            }
                            Err(AppLaunchError::Backend(error)) if children.active_len() == 0 => {
                                super::log_pid1_stderr(format_args!(
                                    "nagi-init: release application rejected ({error:?})"
                                ));
                                None
                            }
                            _ => fence_app_cleanup(console, false, (&mut children, ())),
                        };
                        Ok(chosen)
                    })?;
                    check_desktop_liveness(boot, &mut login_live, "after_app")?;
                    // Its worker has finished, so this reads the last save.
                    #[cfg(feature = "linux-settings-surface")]
                    if app == AppId::Settings {
                        apply_saved_settings(
                            &mut model,
                            &mut settings,
                            authority,
                            login_lease,
                            storage,
                        );
                    }
                    Ok(chosen)
                };
                // Without Home there is never a second app.
                #[cfg(feature = "linux-home-app")]
                home_owner::launching::open_in_turn(ApplicationLaunch::app(app), &mut open)?;
                #[cfg(not(feature = "linux-home-app"))]
                let _: Option<ApplicationLaunch> = open(ApplicationLaunch::app(app))?;
                render_desktop_if_login_live(console, &desktop, &model, &mut login_live)?;
            }
        }
    }
}

#[cfg(feature = "linux-settings-surface")]
fn apply_saved_settings(
    model: &mut ShellModel,
    settings: &mut saved_settings::SessionSettings,
    authority: &BootLoginIssuer<'_>,
    login_lease: super::pid1_live_peer_supplier::SessionLease,
    storage: &mut AppStorageOwners,
) {
    let preferences = settings.refresh(
        || {
            authority
                .request_profile_snapshot(
                    login_lease,
                    storage,
                    crate::profile_volume_notes_owner::ProfileSnapshotKind::Settings,
                )
                .ok()
        },
        || authority.system_locale(),
        |locale| authority.mirror_settings_locale(login_lease, locale),
    );
    model.apply_preferences(preferences);
}

fn reset_pointer_route(pointer: &mut Option<pointer::PointerDevice>) {
    if pointer
        .as_mut()
        .is_some_and(|device| device.reset_route().is_err())
    {
        *pointer = None;
    }
}

fn with_application_pointer_route<T, E>(
    pointer: &mut Option<pointer::PointerDevice>,
    launch: impl FnOnce(&mut Option<pointer::PointerDevice>) -> Result<T, E>,
) -> Result<T, E> {
    reset_pointer_route(pointer);
    let chosen = launch(pointer)?;
    reset_pointer_route(pointer);
    Ok(chosen)
}

/// Close the launch input boundary after painting, before the first report
/// can be delivered to the new surface.
fn prepare_pointer_for_displayed_frame(
    pointer: &mut Option<pointer::PointerDevice>,
    has_displayed_frame: bool,
) {
    if !has_displayed_frame {
        reset_pointer_route(pointer);
    }
}

fn is_desktop_activation(action: ShellAction) -> bool {
    match action {
        ShellAction::Launch(_) | ShellAction::Logout => true,
        #[cfg(nagi_dev_servo_media)]
        ShellAction::LaunchDevelopmentServo => true,
        _ => false,
    }
}

fn shell_pointer_action(model: &mut ShellModel, report: pointer::Report) -> ShellAction {
    if report.reset {
        return ShellAction::Ignored;
    }
    let mut redraw = false;
    for event in report.events {
        let action = match event {
            SurfaceInputKind::PointerMotion { x, y } => model.pointer_motion(x, y),
            SurfaceInputKind::PointerButton {
                button,
                pressed,
                x,
                y,
            } => model.pointer_button(button, pressed, x, y),
            _ => ShellAction::Ignored,
        };
        if is_desktop_activation(action) {
            return action;
        }
        redraw |= action == ShellAction::Redraw;
    }
    if redraw {
        ShellAction::Redraw
    } else {
        ShellAction::Ignored
    }
}

pub(super) fn release_login_revoked(stage: &'static str, cause: &'static str) -> BackendError {
    super::log_pid1_stderr(format_args!(
        "nagi-init: release Login revoked stage={stage} cause={cause}"
    ));
    BackendError::Revoked
}

#[cfg(nagi_dev_sdk_sample)]
fn run_development_sdk_sample(
    children: &mut AppLifecycle,
    packages: &PackageServiceSessionOwner<'_>,
    blobs: &dyn InstalledPackageBlobStore,
    session: Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
    locale: nagi_localization::Locale,
) -> Result<(), BackendError> {
    use libnagi::launch::GrantCheck;
    use std::io::{Read, Write};

    const ID: &str = "com.example.hello-nagi";
    const CAPABILITY: &[u8] = b"apps.discover";
    const TIMEOUT: Duration = Duration::from_secs(3);
    const EXIT_CODE: u8 = if cfg!(nagi_dev_optional_child_failure) {
        29
    } else {
        0
    };
    let placement = LaunchPlacement {
        app_session_id: nagi_model::AppSessionId(1),
        node_id: nagi_model::NodeId(1),
        workspace_id: None,
    };
    let app_id = nagi_sdk::HELLO_APP_ID;
    let bytes = packages
        .read_installed_system_service_package(ID.as_bytes(), blobs)
        .map_err(|_| BackendError::IdentityRejected)?;
    let snapshot = packages
        .capture_for_system_service(&bytes, ID.as_bytes())
        .map_err(|_| BackendError::IdentityRejected)?;
    let generation = packages
        .lease_for_system_service_dispatch(&snapshot)
        .map_err(|_| BackendError::IdentityRejected)?;
    let key = super::linux_boot_package_inputs::boot_catalog_public_key()
        .map_err(|_| BackendError::IdentityRejected)?;
    let security = PackageSecurityProvider::new(Some(key), generation.inventory());
    let filesystem_policy = super::ProcessFilesystemPolicy::DevelopmentSdkSample(
        crate::profile_volume_notes_owner::AuthorizedAppStorageSessionGuard::without_storage(
            Arc::clone(&session),
        ),
    );
    let handoff = match spawn_with_supervisor(
        children,
        &security,
        &bytes,
        ServiceId::new(ID).map_err(|_| BackendError::ProtocolViolation)?,
        app_id,
        false,
        placement,
        &[],
        filesystem_policy,
        locale,
        None,
        false, // open_home_item
        false, // development_local_ai
        TIMEOUT,
        Duration::from_millis(10),
        || session.check_live().is_err(),
    ) {
        Ok(handoff) => handoff,
        Err(error) => {
            super::task24_login_cancellation::wait_for_release_child_cleanup(|| {
                if children.shutdown(revoke_login_record).is_ok() && children.active_len() == 0 {
                    super::task24_login_cancellation::LoginCleanupPoll::Complete
                } else {
                    super::task24_login_cancellation::LoginCleanupPoll::Pending
                }
            });
            return Err(error);
        }
    };
    let (owner, pidfd, mut stream, owner_channel) = handoff.into_parts_with_owner_channel();
    let outcome = (|| {
        if owner_channel.is_some() {
            return Err(BackendError::ProtocolViolation);
        }
        stream
            .set_read_timeout(Some(TIMEOUT))
            .map_err(|_| BackendError::TransportFailure)?;
        let mut actual = [0; 8];
        stream
            .read_exact(&mut actual)
            .map_err(|_| BackendError::TransportFailure)?;
        if u64::from_le_bytes(actual) != app_id.0 {
            return Err(BackendError::IdentityRejected);
        }
        // Acknowledge under the same lease that checks the launch and grant.
        // A blocked test stream must not keep the Session lease active.
        stream
            .set_nonblocking(true)
            .map_err(|_| BackendError::TransportFailure)?;
        session
            .with_live_session_effect(|| {
                if crate::supervisor::resolve(owner.process_id()) != Some(*owner.launch_record())
                    || crate::supervisor::check_grant(app_id, placement.app_session_id, CAPABILITY)
                        != GrantCheck::NotDeclared
                {
                    return Err(BackendError::IdentityRejected);
                }
                stream
                    .write_all(&[EXIT_CODE])
                    .map_err(|_| BackendError::TransportFailure)
            })
            .map_err(|_| BackendError::Revoked)??;
        stream
            .set_nonblocking(false)
            .map_err(|_| BackendError::TransportFailure)?;
        if stream
            .read(&mut [0])
            .map_err(|_| BackendError::TransportFailure)?
            != 0
        {
            return Err(BackendError::ProtocolViolation);
        }
        Ok(())
    })();
    drop(stream);
    drop(owner_channel);
    drop(pidfd);
    if outcome.is_ok() {
        let deadline = Instant::now() + TIMEOUT;
        while owner.exact_reap_receipt().is_none() && Instant::now() < deadline {
            if children.poll(revoke_login_record).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let exit = children.reap_application_surface_for_release(&owner, revoke_login_record)?;
    outcome?;
    if exit.exit_status()
        != (ServiceExitStatus {
            exit_code: Some(i32::from(EXIT_CODE)),
            signal: None,
        })
        || crate::supervisor::check_grant(app_id, placement.app_session_id, CAPABILITY)
            != GrantCheck::NotLive
    {
        return Err(BackendError::IdentityRejected);
    }
    #[cfg(nagi_dev_optional_child_failure)]
    {
        session.check_live().map_err(|_| BackendError::Revoked)?;
        super::log_pid1_stderr(format_args!(
            "nagi-init: development optional child exact reap exit=29"
        ));
        Ok(())
    }

    #[cfg(not(nagi_dev_optional_child_failure))]
    {
        let executable: String = snapshot
            .executable_sha256()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        super::log_pid1_stderr(format_args!(
        "nagi-init: development SDK sample exact reap generation={} executable_sha256={} no_undeclared_grant=true retired=true",
        snapshot.generation(), executable
    ));
        Ok(())
    }
}

fn check_desktop_liveness(
    boot: &AuthenticatedBootService<'_>,
    login_live: &mut impl FnMut() -> bool,
    stage: &'static str,
) -> Result<(), BackendError> {
    if !login_live() {
        return Err(release_login_revoked(stage, "login_child"));
    }
    match boot.poll_task24_required_identity_exit() {
        Ok(false) => Ok(()),
        Ok(true) => Err(release_login_revoked(stage, "identity_exited")),
        Err(_) => Err(release_login_revoked(stage, "identity_monitor")),
    }
}

/// Runs one app until it ended and its screen was cleared. The result is the
/// app that the user chose in Home, and `None` for every other app.
#[allow(clippy::too_many_arguments)]
fn launch(
    requested: ApplicationLaunch,
    placement_id: u64,
    desktop: &C2DesktopSession,
    authority: &BootLoginIssuer<'_>,
    login_lease: super::pid1_live_peer_supplier::SessionLease,
    packages: &PackageServiceSessionOwner<'_>,
    blobs: &dyn InstalledPackageBlobStore,
    storage: &mut AppStorageOwners,
    locale: nagi_localization::Locale,
    children: &mut AppLifecycle,
    console: &mut BootOwnerConsole,
    pointer: &mut Option<pointer::PointerDevice>,
    #[cfg(feature = "linux-settings-surface")] settings_publisher: mpsc::SyncSender<
        ConfirmedSettingsCommit,
    >,
    #[cfg(feature = "linux-home-app")] home_notifications: Option<&dyn HomeNotificationSource>,
    #[cfg(all(nagi_dev_local_ai, feature = "linux-home-app"))] development_model_mount: Option<
        &Arc<super::linux_mount_prerequisites::development_model::DevelopmentModelMount>,
    >,
    #[cfg(all(
        feature = "linux-home-app",
        any(feature = "linux-notes-app", feature = "linux-files-app")
    ))]
    home_search_consent: Arc<home_owner::consent::SearchConsent>,
    #[cfg(feature = "linux-files-app")]
    login_child: &super::linux_task24_endpoint_launch::RetainedLoginChild,
    mut login_live: impl FnMut() -> bool,
) -> Result<Option<ApplicationLaunch>, AppLaunchError> {
    let app = requested.app;
    let id = STARTABLE
        .iter()
        .find_map(|(startable, id)| (*startable == app).then_some(*id))
        .ok_or(BackendError::Unavailable)?;
    let app_id = nagi_sdk::AppId::from_identifier(id.as_bytes());
    let bytes = packages
        .read_installed_system_service_package(id.as_bytes(), blobs)
        .map_err(|error| match error {
            PackageServiceSessionOwnerError::NotInstalled => BackendError::Unavailable,
            _ => BackendError::IdentityRejected,
        })?;
    let snapshot = packages
        .capture_for_system_service(&bytes, id.as_bytes())
        .map_err(|_| BackendError::IdentityRejected)?;
    let generation = packages
        .lease_for_system_service_dispatch(&snapshot)
        .map_err(|_| BackendError::IdentityRejected)?;
    let product_key = super::linux_boot_package_inputs::boot_catalog_public_key()
        .map_err(|_| BackendError::IdentityRejected)?;
    let package_security = PackageSecurityProvider::new(Some(product_key), generation.inventory());
    #[cfg(feature = "linux-files-app")]
    let mut files_owner_channel = None;
    #[cfg(feature = "linux-notes-app")]
    let mut notes_attachment = None;
    #[cfg(all(feature = "linux-home-app", feature = "linux-notes-app"))]
    let mut home_activity = None;
    #[cfg(all(feature = "linux-home-app", feature = "linux-notes-app"))]
    let mut home_notes = None;
    #[cfg(all(feature = "linux-home-app", feature = "linux-files-app"))]
    let mut home_files = None;
    #[cfg(all(
        feature = "linux-home-app",
        any(feature = "linux-notes-app", feature = "linux-files-app")
    ))]
    let mut home_policy = None;
    #[cfg(feature = "linux-calendar-app")]
    let mut calendar_snapshot = None;
    #[cfg(feature = "linux-settings-surface")]
    let mut settings_snapshot = None;
    #[cfg(all(feature = "linux-home-app", feature = "linux-files-app"))]
    let home_selection = requested.files_item;
    #[cfg(not(all(feature = "linux-home-app", feature = "linux-files-app")))]
    let home_selection: Option<()> = None;
    let open_home_item = home_selection.is_some();
    #[cfg(all(feature = "linux-home-app", feature = "linux-files-app"))]
    if open_home_item
        && (app != AppId::Files
            || !home_search_consent.allows(nagi_home_owner_channel::SearchTarget::Files))
    {
        return Err(BackendError::Revoked.into());
    }
    let filesystem_policy = match app {
        AppId::Files => {
            #[cfg(feature = "linux-files-app")]
            {
                let owner = authority
                    .request_files_root(login_lease, storage)
                    .map_err(|_| BackendError::IdentityRejected)?;
                let session = owner.broker_session_guard();
                let (channel, child_endpoint) =
                    UnixStream::pair().map_err(|_| BackendError::TransportFailure)?;
                files_owner_channel = Some((owner, channel));
                super::ProcessFilesystemPolicy::BrokeredFiles {
                    child_endpoint,
                    session,
                }
            }
            #[cfg(not(feature = "linux-files-app"))]
            return Err(BackendError::Unavailable.into());
        }
        #[cfg(feature = "linux-notes-app")]
        AppId::Notes => {
            let attachment = authority
                .request_notes_attachment(login_lease, storage)
                .map_err(|_| BackendError::IdentityRejected)?
                .0;
            let attachment = Arc::new(attachment);
            if let Some(target) = requested.note {
                if !notes_owner::has_live_note(&attachment, target) {
                    return Err(BackendError::Unavailable.into());
                }
            }
            let session = attachment.broker_session_guard();
            session
                .with_live_session_effect(|| ())
                .map_err(|_| BackendError::Revoked)?;
            let activity = authority
                .request_profile_snapshot(
                    login_lease,
                    storage,
                    crate::profile_volume_notes_owner::ProfileSnapshotKind::Activity,
                )
                .ok();
            let logical_sessions = authority
                .request_profile_snapshot(
                    login_lease,
                    storage,
                    crate::profile_volume_notes_owner::ProfileSnapshotKind::LogicalSessions,
                )
                .ok();
            notes_attachment = Some((Arc::clone(&attachment), session, activity, logical_sessions));
            super::ProcessFilesystemPolicy::brokered_notes_with_owner_channel(attachment)
                .map_err(|_| BackendError::TransportFailure)?
        }
        #[cfg(not(feature = "linux-notes-app"))]
        AppId::Notes => {
            let root = authority
                .request_notes_process_root(login_lease, storage)
                .and_then(|root| root.into_process_storage(app_id))
                .map_err(|_| BackendError::IdentityRejected)?;
            super::ProcessFilesystemPolicy::Application(root)
        }
        #[cfg(any(linux_task24_settings, feature = "linux-settings-surface"))]
        AppId::Settings => {
            let root = authority
                .request_profile_app_process_root(
                    login_lease,
                    storage,
                    crate::profile_volume_notes_owner::ProfileAppProcessRootKind::Settings,
                )
                .and_then(|root| root.into_process_storage(app_id))
                .map_err(|_| BackendError::IdentityRejected)?;
            #[cfg(feature = "linux-settings-surface")]
            {
                settings_snapshot = Some(
                    authority
                        .request_profile_snapshot(
                            login_lease,
                            storage,
                            crate::profile_volume_notes_owner::ProfileSnapshotKind::Settings,
                        )
                        .map_err(|_| BackendError::IdentityRejected)?,
                );
                super::ProcessFilesystemPolicy::brokered_settings_with_owner_channel(root)
                    .map_err(|_| BackendError::TransportFailure)?
            }
            #[cfg(not(feature = "linux-settings-surface"))]
            super::ProcessFilesystemPolicy::Application(root)
        }
        #[cfg(any(
            all(linux_task24_calendar_app, not(nagi_release_build)),
            feature = "linux-calendar-app"
        ))]
        AppId::Calendar => {
            let root = authority
                .request_profile_app_process_root(
                    login_lease,
                    storage,
                    crate::profile_volume_notes_owner::ProfileAppProcessRootKind::Calendar,
                )
                .and_then(|root| root.into_process_storage(app_id))
                .map_err(|_| BackendError::IdentityRejected)?;
            #[cfg(feature = "linux-calendar-app")]
            {
                calendar_snapshot = Some(
                    authority
                        .request_profile_snapshot(
                            login_lease,
                            storage,
                            crate::profile_volume_notes_owner::ProfileSnapshotKind::Calendar,
                        )
                        .map_err(|_| BackendError::IdentityRejected)?,
                );
                super::ProcessFilesystemPolicy::brokered_calendar_with_owner_channel(root)
                    .map_err(|_| BackendError::TransportFailure)?
            }
            #[cfg(not(feature = "linux-calendar-app"))]
            super::ProcessFilesystemPolicy::Application(root)
        }
        #[cfg(feature = "linux-terminal-app")]
        AppId::Terminal => {
            if storage.terminal_is_refused() {
                super::log_pid1_stderr(format_args!(
                    "nagi-init: Terminal was not opened: its storage could not be closed at an earlier sign-out; restart to use it"
                ));
                return Err(BackendError::Unavailable.into());
            }
            let root = authority
                .request_profile_app_process_root(
                    login_lease,
                    storage,
                    crate::profile_volume_notes_owner::ProfileAppProcessRootKind::Terminal,
                )
                .and_then(|root| root.into_process_storage(app_id))
                .map_err(|_| BackendError::IdentityRejected)?;
            super::ProcessFilesystemPolicy::Application(root)
        }
        #[cfg(feature = "linux-home-app")]
        AppId::Home => {
            #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
            {
                home_policy = authority
                    .request_permission_policy(login_lease, storage)
                    .ok();
            }
            #[cfg(feature = "linux-files-app")]
            if home_search_consent.allows(nagi_home_owner_channel::SearchTarget::Files) {
                home_files = authority.request_files_root(login_lease, storage).ok();
            }
            #[cfg(feature = "linux-notes-app")]
            {
                if let Ok((notes, _, _)) = authority.request_notes_attachment(login_lease, storage)
                {
                    let notes = Arc::new(notes);
                    home_activity = authority
                        .request_profile_snapshot(
                            login_lease,
                            storage,
                            crate::profile_volume_notes_owner::ProfileSnapshotKind::Activity,
                        )
                        .ok()
                        .map(|snapshot| {
                            notes_owner::HomeNotesActivity::new(snapshot, Arc::clone(&notes))
                        });
                    home_notes = Some(notes_owner::HomeNotesSearch::new(notes));
                }
            }
            let session = authority
                .desktop_session_revalidation(login_lease)
                .map(AuthorizedAppStorageSessionGuard::without_storage)
                .map_err(|_| BackendError::Revoked)?;
            super::ProcessFilesystemPolicy::brokered_home_with_owner_channel(session)
                .map_err(|_| BackendError::TransportFailure)?
        }
        #[allow(unreachable_patterns)]
        _ => return Err(BackendError::Unavailable.into()),
    };

    if !login_live() {
        return Err(BackendError::Revoked.into());
    }
    let worker_session = authority
        .desktop_session_revalidation(login_lease)
        .map_err(|_| BackendError::Revoked)?;
    worker_session
        .check_live()
        .map_err(|_| BackendError::Revoked)?;
    #[cfg(all(nagi_dev_local_ai, feature = "linux-home-app"))]
    let development_local_ai = app == AppId::Home && development_model_mount.is_some();
    #[cfg(not(all(nagi_dev_local_ai, feature = "linux-home-app")))]
    let development_local_ai = false;
    let handoff = spawn_with_supervisor(
        children,
        &package_security,
        &bytes,
        ServiceId::new(id).map_err(|_| BackendError::ProtocolViolation)?,
        app_id,
        false,
        LaunchPlacement {
            app_session_id: nagi_model::AppSessionId(placement_id),
            node_id: nagi_model::NodeId(1),
            workspace_id: None,
        },
        &[],
        filesystem_policy,
        locale,
        requested.note,
        open_home_item,
        development_local_ai,
        Duration::from_secs(3),
        Duration::from_millis(10),
        || !login_live(),
    );
    let handoff = match handoff {
        Ok(handoff) => handoff,
        Err(error) => {
            use super::task24_login_cancellation::{
                wait_for_release_child_cleanup, LoginCleanupPoll,
            };
            if children.active_len() != 0 {
                wait_for_release_child_cleanup(|| {
                    let _ = children.shutdown(revoke_login_record);
                    if children.active_len() == 0 {
                        LoginCleanupPoll::Complete
                    } else {
                        LoginCleanupPoll::Pending
                    }
                });
            }
            return Err(error.into());
        }
    };
    #[cfg(feature = "linux-home-app")]
    let home_notifications = home_notifications.filter(|_| app == AppId::Home);
    #[cfg(feature = "linux-home-app")]
    let notification_locale = home_notifications.map(|_| presentation_locale(locale));
    let surface_height = libnagi::SURFACE_HEIGHT as u16;
    #[cfg(feature = "linux-home-app")]
    let surface_height = if home_notifications.is_some() {
        surface_height - STRIP_HEIGHT
    } else {
        surface_height
    };
    let mut surface = match desktop.attach_c3_application_handoff(
        handoff,
        libnagi::SURFACE_WIDTH as u16,
        surface_height,
    ) {
        Ok(surface) => surface,
        Err(mut failure) => {
            if failure.application_channel_close_state()
                == C2DesktopApplicationChannelCloseState::Unknown
            {
                failure.retry_application_channel_close();
            }
            let mut display_cleared = clear_surface_view(console).is_ok();
            let reaped = children.reap_application_surface_for_release_with_pending_clear(
                failure.c3_owner(),
                revoke_login_record,
                pending_display_clear(console, &mut display_cleared),
            );
            if reaped.is_err() {
                fence_app_cleanup(console, display_cleared, (children, failure));
            }
            if failure.application_channel_close_state()
                == C2DesktopApplicationChannelCloseState::Unknown
                && failure.retry_application_channel_close()
                    == C2DesktopApplicationChannelCloseState::Unknown
            {
                fence_app_cleanup(console, display_cleared, (children, failure));
            }
            if !display_cleared && clear_surface_view(console).is_err() {
                return Err(AppLaunchError::DisplayUnavailable);
            }
            return Err(BackendError::IdentityRejected.into());
        }
    };
    let observer = match surface.take_surface_observer().and_then(|observer| {
        observer.set_read_timeout(Some(Duration::from_secs(1)))?;
        observer.set_write_timeout(Some(Duration::from_secs(1)))?;
        Ok(observer)
    }) {
        Ok(observer) => Arc::new(observer),
        Err(_) => return Err(abort_surface_setup(console, children, surface)),
    };
    #[cfg(feature = "linux-files-app")]
    let files_broker_input = match files_owner_channel {
        Some((root, channel)) => match surface.c3_pidfd().duplicate_for_authority() {
            Ok(child) => Some((root, channel, child, *surface.c3_owner().launch_record())),
            Err(_) => {
                drop(channel);
                return Err(abort_surface_setup(console, children, surface));
            }
        },
        None => None,
    };
    #[cfg(feature = "linux-notes-app")]
    let notes_broker_input = match notes_attachment {
        Some((attachment, session, activity, logical_sessions)) => {
            match surface.c3_pidfd().duplicate_for_authority() {
                Ok(child) => Some((
                    attachment,
                    session,
                    child,
                    *surface.c3_owner().launch_record(),
                    activity,
                    logical_sessions,
                )),
                Err(_) => return Err(abort_surface_setup(console, children, surface)),
            }
        }
        None => None,
    };
    #[cfg(feature = "linux-calendar-app")]
    let calendar_broker_input = match calendar_snapshot {
        Some(snapshot) => match surface.c3_pidfd().duplicate_for_authority() {
            Ok(child) => Some((snapshot, child)),
            Err(_) => return Err(abort_surface_setup(console, children, surface)),
        },
        None => None,
    };
    #[cfg(feature = "linux-settings-surface")]
    let settings_broker_input = match settings_snapshot {
        Some(snapshot) => match surface.c3_pidfd().duplicate_for_authority() {
            Ok(child) => Some((snapshot, child)),
            Err(_) => return Err(abort_surface_setup(console, children, surface)),
        },
        None => None,
    };
    #[cfg(feature = "linux-home-app")]
    let home_broker_input = if app == AppId::Home {
        match surface.c3_pidfd().duplicate_for_authority() {
            Ok(child) => Some((*surface.c3_owner().launch_record(), child)),
            Err(_) => return Err(abort_surface_setup(console, children, surface)),
        }
    } else {
        None
    };
    if surface.initialize().is_err() {
        return Err(abort_surface_setup(console, children, surface));
    }
    let (server, owner_channel, mut reaper) =
        match surface.into_io_worker_parts_with_owner_channel() {
            Ok(parts) => parts,
            Err((surface, _)) => return Err(abort_surface_setup(console, children, surface)),
        };
    let expects_owner_channel = match app {
        AppId::Notes => cfg!(feature = "linux-notes-app"),
        #[cfg(feature = "linux-calendar-app")]
        AppId::Calendar => true,
        #[cfg(feature = "linux-settings-surface")]
        AppId::Settings => true,
        #[cfg(feature = "linux-home-app")]
        AppId::Home => true,
        _ => false,
    };
    if owner_channel.is_some() != expects_owner_channel {
        let mut display_cleared = clear_surface_view(console).is_ok();
        retire_before_worker(
            console,
            &mut display_cleared,
            children,
            reaper,
            server,
            owner_channel,
        );
        if !display_cleared && clear_surface_view(console).is_err() {
            return Err(AppLaunchError::DisplayUnavailable);
        }
        return Err(BackendError::IdentityRejected.into());
    }
    #[cfg(feature = "linux-files-app")]
    let mut files_consent = None;
    #[cfg(feature = "linux-files-app")]
    let (files_delete_tx, files_delete_rx) = mpsc::sync_channel(1);
    #[cfg(feature = "linux-files-app")]
    let files_broker = match files_broker_input {
        Some((root, channel, child, record)) => {
            let consent = Arc::new(files_owner::SearchConsent::new(record));
            files_consent = Some(Arc::clone(&consent));
            match files_owner::start(
                root,
                channel,
                child,
                consent,
                files_delete_tx,
                #[cfg(feature = "linux-home-app")]
                home_selection,
            ) {
                Ok(broker) => Some(broker),
                Err(root) => {
                    let mut display_cleared = clear_surface_view(console).is_ok();
                    retire_before_worker(
                        console,
                        &mut display_cleared,
                        children,
                        reaper,
                        server,
                        root,
                    );
                    if !display_cleared {
                        display_cleared = clear_surface_view(console).is_ok();
                    }
                    if !display_cleared {
                        return Err(AppLaunchError::DisplayUnavailable);
                    }
                    return Err(BackendError::TransportFailure.into());
                }
            }
        }
        None => None,
    };
    #[cfg(not(feature = "linux-files-app"))]
    let files_broker = ();
    #[cfg(feature = "linux-calendar-app")]
    let (calendar_broker, owner_channel) = match calendar_broker_input {
        Some((snapshot, child)) => {
            let Some(channel) = owner_channel else {
                let mut display_cleared = clear_surface_view(console).is_ok();
                retire_before_worker(
                    console,
                    &mut display_cleared,
                    children,
                    reaper,
                    server,
                    (snapshot, child),
                );
                if !display_cleared && clear_surface_view(console).is_err() {
                    return Err(AppLaunchError::DisplayUnavailable);
                }
                return Err(BackendError::IdentityRejected.into());
            };
            match calendar_owner::start(
                snapshot,
                Arc::clone(&worker_session),
                channel.into_stream(),
                child,
            ) {
                Ok(broker) => (Some(broker), None),
                Err(owner) => {
                    let mut display_cleared = clear_surface_view(console).is_ok();
                    retire_before_worker(
                        console,
                        &mut display_cleared,
                        children,
                        reaper,
                        server,
                        owner,
                    );
                    if !display_cleared && clear_surface_view(console).is_err() {
                        return Err(AppLaunchError::DisplayUnavailable);
                    }
                    return Err(BackendError::TransportFailure.into());
                }
            }
        }
        None => (None, owner_channel),
    };
    #[cfg(not(feature = "linux-calendar-app"))]
    let calendar_broker = ();
    #[cfg(feature = "linux-settings-surface")]
    let (settings_broker, settings_mirrors, owner_channel) = match settings_broker_input {
        Some((snapshot, child)) => {
            let Some(channel) = owner_channel else {
                let mut display_cleared = clear_surface_view(console).is_ok();
                retire_before_worker(
                    console,
                    &mut display_cleared,
                    children,
                    reaper,
                    server,
                    (snapshot, child),
                );
                if !display_cleared && clear_surface_view(console).is_err() {
                    return Err(AppLaunchError::DisplayUnavailable);
                }
                return Err(BackendError::IdentityRejected.into());
            };
            match settings_owner::start(
                snapshot,
                Arc::clone(&worker_session),
                channel.into_stream(),
                child,
                settings_publisher,
            ) {
                Ok((broker, mirrors)) => (Some(broker), Some(mirrors), None),
                Err(owner) => {
                    let mut display_cleared = clear_surface_view(console).is_ok();
                    retire_before_worker(
                        console,
                        &mut display_cleared,
                        children,
                        reaper,
                        server,
                        owner,
                    );
                    if !display_cleared && clear_surface_view(console).is_err() {
                        return Err(AppLaunchError::DisplayUnavailable);
                    }
                    return Err(BackendError::TransportFailure.into());
                }
            }
        }
        None => (None, None, owner_channel),
    };
    #[cfg(not(feature = "linux-settings-surface"))]
    let settings_broker = ();
    #[cfg(feature = "linux-home-app")]
    let home_choice = Arc::new(home_owner::choice::Choice::new());
    #[cfg(all(
        feature = "linux-home-app",
        any(feature = "linux-notes-app", feature = "linux-files-app")
    ))]
    let home_denials = Arc::new(home_owner::denials::SavedDenials::new(home_policy));
    #[cfg(feature = "linux-home-app")]
    let home_record = home_broker_input.as_ref().map(|(record, _)| *record);
    #[cfg(feature = "linux-home-app")]
    let home_manifest = home_record.and_then(|_| {
        nagi_package::PackageView::parse(&bytes)
            .ok()
            .map(|view| view.manifest())
    });
    #[cfg(feature = "linux-home-app")]
    let (home_broker, owner_channel) = match (home_broker_input, owner_channel) {
        (Some((record, child)), Some(channel)) => {
            let apps = home_manifest.and_then(|home| installed_apps(&package_security, home));
            if apps.is_none() {
                super::log_pid1_stderr(format_args!(
                    "nagi-init: release Home app list unavailable"
                ));
            }
            match home_owner::start(
                apps,
                record,
                Arc::clone(&home_choice),
                Arc::clone(&worker_session),
                channel.into_stream(),
                child,
                #[cfg(nagi_dev_local_ai)]
                development_model_mount.cloned(),
                #[cfg(feature = "linux-notes-app")]
                home_activity,
                #[cfg(feature = "linux-notes-app")]
                home_notes,
                #[cfg(feature = "linux-files-app")]
                home_files,
                #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
                Arc::clone(&home_search_consent),
                #[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
                Arc::clone(&home_denials),
            ) {
                Ok(broker) => (Some(broker), None),
                Err(owner) => {
                    let mut display_cleared = clear_surface_view(console).is_ok();
                    retire_before_worker(
                        console,
                        &mut display_cleared,
                        children,
                        reaper,
                        server,
                        owner,
                    );
                    if !display_cleared && clear_surface_view(console).is_err() {
                        return Err(AppLaunchError::DisplayUnavailable);
                    }
                    return Err(BackendError::TransportFailure.into());
                }
            }
        }
        (_, owner_channel) => (None, owner_channel),
    };
    #[cfg(not(feature = "linux-home-app"))]
    let home_broker = ();
    #[cfg(feature = "linux-notes-app")]
    let notes_broker = match notes_broker_input.zip(owner_channel) {
        Some(((attachment, session, child, record, activity, logical_sessions), channel)) => {
            match notes_owner::start(
                attachment,
                session,
                channel.into_stream(),
                child,
                record,
                activity,
                logical_sessions,
            ) {
                Ok(broker) => Some(broker),
                Err(owner) => {
                    let mut display_cleared = clear_surface_view(console).is_ok();
                    retire_before_worker(
                        console,
                        &mut display_cleared,
                        children,
                        reaper,
                        server,
                        owner,
                    );
                    if !display_cleared && clear_surface_view(console).is_err() {
                        return Err(AppLaunchError::DisplayUnavailable);
                    }
                    return Err(BackendError::TransportFailure.into());
                }
            }
        }
        None => None,
    };
    #[cfg(not(feature = "linux-notes-app"))]
    let notes_broker = ();
    let (input_tx, inputs) = mpsc::sync_channel::<SurfaceDispatchInput>(16);
    let frames = Arc::new(worker::LatestFrame::new());
    let worker_frames = Arc::clone(&frames);
    let displayed_frame_state = Arc::new(Mutex::new(None));
    let worker_displayed_frame_state = Arc::clone(&displayed_frame_state);
    let worker_observer = Arc::clone(&observer);
    let (returned, returned_rx) = mpsc::sync_channel(1);
    #[cfg(feature = "linux-files-app")]
    let confirmation_session = Arc::clone(&worker_session);
    let worker = match worker::start_with_input(server, |start| {
        std::thread::Builder::new()
            .name("nagi-app-surface".into())
            .spawn(move || {
                if let Ok(server) = start.recv() {
                    let _ = returned.send(surface_worker(
                        server,
                        worker_observer,
                        &worker_session,
                        inputs,
                        &worker_frames,
                        &worker_displayed_frame_state,
                    ));
                }
            })
    }) {
        Ok(worker) => worker,
        Err((server, worker)) => {
            #[cfg(feature = "linux-files-app")]
            if let Some(broker) = &files_broker {
                broker.stop();
            }
            #[cfg(feature = "linux-notes-app")]
            if let Some(broker) = &notes_broker {
                broker.stop();
            }
            #[cfg(feature = "linux-calendar-app")]
            if let Some(broker) = &calendar_broker {
                broker.stop();
            }
            #[cfg(feature = "linux-settings-surface")]
            if let Some(broker) = &settings_broker {
                broker.stop();
            }
            #[cfg(feature = "linux-home-app")]
            if let Some(broker) = &home_broker {
                broker.stop();
            }
            let mut display_cleared = clear_surface_view(console).is_ok();
            if worker.is_some_and(|worker| worker.join().is_err()) {
                fence_app_cleanup(
                    console,
                    display_cleared,
                    (
                        children,
                        reaper,
                        server,
                        files_broker,
                        notes_broker,
                        calendar_broker,
                        settings_broker,
                        home_broker,
                    ),
                );
            }
            if reaper.cancel_pending_io().is_err() {
                fence_app_cleanup(
                    console,
                    display_cleared,
                    (
                        children,
                        reaper,
                        server,
                        files_broker,
                        notes_broker,
                        calendar_broker,
                        settings_broker,
                        home_broker,
                    ),
                );
            }
            let retired = retire_app(
                console,
                &mut display_cleared,
                children,
                reaper,
                server,
                files_broker,
                notes_broker,
                calendar_broker,
                settings_broker,
                home_broker,
            );
            if !display_cleared {
                display_cleared = clear_surface_view(console).is_ok();
            }
            if !display_cleared {
                return Err(AppLaunchError::DisplayUnavailable);
            }
            retired?;
            return Err(BackendError::TransportFailure.into());
        }
    };
    let first_frame_deadline = Instant::now() + Duration::from_secs(3);
    let mut displayed_frame = None;
    let mut worker_return = None;
    let mut key_input = worker::AppKeyInput::default();
    let mut pointer_pending: VecDeque<SurfaceDispatchInput> = VecDeque::new();
    let mut close_deadline = None;
    #[cfg(all(
        feature = "linux-home-app",
        feature = "linux-notes-app",
        feature = "linux-files-app"
    ))]
    let mut pending_home_search_permission = None;
    let mut keyboard_sync_losses = 0u64;
    #[cfg(feature = "linux-home-app")]
    let mut notice = HomeNotification::default();
    #[cfg(linux_dev_terminal_session_end)]
    let mut test_revocation = crate::terminal_session_end_entry::RevokeWhileOpen::new(
        crate::terminal_session_end_entry::selected().ok().flatten(),
        app == AppId::Terminal,
    );
    let mut surface_live = || {
        application_surface_is_live(
            frames.is_terminal(),
            application_child_state(&reaper),
            &observer,
        )
    };
    // Only a definitively live pidfd permits continued presentation/input.
    // Exited and Unknown both close this path; the exact reaper remains the
    // authority for child retirement.
    while login_live()
        && reaper.c1_session_is_live().is_ok()
        && application_child_state(&reaper) == ApplicationChildState::Live
        && !frames.is_terminal()
    {
        match returned_rx.try_recv() {
            Ok(server) => {
                worker_return = Some(server);
                break;
            }
            Err(mpsc::TryRecvError::Disconnected) => break,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if let Some(deadline) = close_deadline {
            if Instant::now() >= deadline {
                break;
            }
            match key_input.flush_with(|key| send_app_key(&input_tx, key)) {
                Ok(false) => {
                    std::thread::park_timeout(
                        deadline
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(10)),
                    );
                    continue;
                }
                Ok(true) | Err(_) => break,
            }
        }
        // The login screen's locale copy needs the login authority, which only
        // this thread holds.
        #[cfg(feature = "linux-settings-surface")]
        if let Some(request) = settings_mirrors
            .as_ref()
            .and_then(|mirrors| mirrors.try_recv().ok())
        {
            request.complete(|locale| authority.mirror_settings_locale(login_lease, locale));
        }
        // `false` closes the app.
        let show_frame = || {
            let next_frame = frames.take();
            #[cfg(feature = "linux-home-app")]
            let has_notice_source = home_notifications.is_some();
            #[cfg(not(feature = "linux-home-app"))]
            let has_notice_source = false;
            if next_frame.is_none() && !has_notice_source {
                return displayed_frame.is_some() || Instant::now() < first_frame_deadline;
            }
            if !login_live()
                || reaper.c1_session_is_live().is_err()
                || application_child_state(&reaper) != ApplicationChildState::Live
                || frames.is_terminal()
            {
                frames.mark_terminal();
                return false;
            }
            #[cfg(not(feature = "linux-home-app"))]
            let repaint_notice = false;
            #[cfg(feature = "linux-home-app")]
            let repaint_notice = home_notifications
                .zip(notification_locale.as_ref())
                .is_some_and(|(source, locale)| notice.poll(source, locale, Instant::now()));
            let cached_frame = if repaint_notice {
                displayed_frame.as_ref()
            } else {
                None
            };
            let Some(frame) = next_frame.as_ref().or(cached_frame) else {
                return displayed_frame.is_some() || Instant::now() < first_frame_deadline;
            };
            {
                // Publish frame identity and dimensions only after the
                // framebuffer commit succeeded. Input is dispatched under
                // this same lock so its context names the actually visible
                // frame rather than the latest received app frame.
                let Ok(mut displayed) = displayed_frame_state.lock() else {
                    return false;
                };
                *displayed = None;
                if present_frame(
                    console,
                    desktop,
                    frame,
                    &mut login_live,
                    &mut surface_live,
                    #[cfg(feature = "linux-home-app")]
                    home_notifications.map(|source| (&notice, source)),
                )
                .is_err()
                {
                    return false;
                }
                *displayed = Some(DisplayedSurfaceFrame {
                    width: frame.width,
                    height: frame.height,
                    frame_id: frame.frame_id,
                    displayed_monotonic_ns: monotonic_clock_ns(),
                });
            }
            if application_child_state(&reaper) != ApplicationChildState::Live
                || frames.is_terminal()
            {
                frames.mark_terminal();
                return false;
            }
            if let Some(frame) = next_frame {
                prepare_pointer_for_displayed_frame(pointer, displayed_frame.is_some());
                displayed_frame = Some(frame);
            }
            true
        };
        // Once an app is held, Home gets no more keys and shows no new frame.
        // Other apps never ask, so their frames and keys are not affected.
        #[cfg(feature = "linux-home-app")]
        let Some(sent) = home_owner::launching::take_turn(
            &home_choice,
            |destination| {
                use home_owner::choice::Destination;

                let id = match destination {
                    Destination::App(id) => id.as_str(),
                    #[cfg(feature = "linux-notes-app")]
                    Destination::Note(_) => "org.nagi.notes",
                    #[cfg(feature = "linux-files-app")]
                    Destination::FilesItem(_) => "org.nagi.files",
                };
                let record = home_record.as_ref()?;
                #[cfg(feature = "linux-files-app")]
                if matches!(destination, Destination::FilesItem(_))
                    && !home_owner::grants::launch_may_request_resource_search(record)
                {
                    return None;
                }
                let app = openable(id, record, &package_security, home_manifest?)?;
                let mut requested = ApplicationLaunch::app(app);
                match destination {
                    Destination::App(_) => {}
                    #[cfg(feature = "linux-notes-app")]
                    Destination::Note(target) => requested.note = Some(*target),
                    #[cfg(feature = "linux-files-app")]
                    Destination::FilesItem(target) => requested.files_item = Some(target.clone()),
                }
                Some(requested)
            },
            show_frame,
            || key_input.flush_with(|key| send_app_key(&input_tx, key)),
        ) else {
            break;
        };
        #[cfg(not(feature = "linux-home-app"))]
        let sent = {
            let mut show_frame = show_frame;
            if !show_frame() {
                break;
            }
            key_input.flush_with(|key| send_app_key(&input_tx, key))
        };
        match sent {
            Ok(true) => {}
            Ok(false) => {
                // Backpressure the evdev reader without tearing down the app.
                std::thread::park_timeout(Duration::from_millis(10));
                continue;
            }
            Err(_) => break,
        }
        #[cfg(feature = "linux-files-app")]
        if let Some(frame) = &displayed_frame {
            if let Ok(prompt) = files_delete_rx.try_recv() {
                let mut owner_live = || login_live() && surface_live();
                let label = files_confirmation_display_label(&prompt.label);
                let decision = observe_files_confirmation(
                    console,
                    desktop,
                    locale,
                    pointer,
                    &confirmation_session,
                    FilesConfirmation::Delete(&label),
                    prompt.deadline,
                    &mut owner_live,
                );
                let _ = prompt
                    .answer
                    .try_send(matches!(decision, Ok(files_confirmation::Choice::Confirm)));
                key_input.reset_after_sync_loss();
                reset_pointer_route(pointer);
                if decision.is_err()
                    || present_frame(
                        console,
                        desktop,
                        frame,
                        &mut login_live,
                        &mut surface_live,
                        #[cfg(feature = "linux-home-app")]
                        None,
                    )
                    .is_err()
                {
                    break;
                }
                continue;
            }
        }
        #[cfg(feature = "linux-files-app")]
        if let Some(consent) = files_consent.as_ref().filter(|consent| consent.pending()) {
            if let Some(frame) = &displayed_frame {
                let mut owner_live = || login_live() && surface_live();
                let allow = match observe_files_confirmation(
                    console,
                    desktop,
                    locale,
                    pointer,
                    &confirmation_session,
                    FilesConfirmation::Search,
                    Instant::now() + Duration::from_secs(30),
                    &mut owner_live,
                ) {
                    Ok(choice) => choice == files_confirmation::Choice::Confirm,
                    Err(_) => {
                        consent.dismiss();
                        break;
                    }
                };
                // The full Login check can enter Supervisor. The consent commit
                // checks both launch records and polls the retained children itself.
                if !allow
                    || !login_live()
                    || consent
                        .allow_once(&confirmation_session, login_child, &mut surface_live)
                        .is_err()
                {
                    consent.dismiss();
                }
                key_input.reset_after_sync_loss();
                reset_pointer_route(pointer);
                if present_frame(
                    console,
                    desktop,
                    frame,
                    &mut login_live,
                    &mut surface_live,
                    #[cfg(feature = "linux-home-app")]
                    None,
                )
                .is_err()
                {
                    break;
                }
                continue;
            }
        }
        // Keys already read precede the next pointer report. Do not read
        // another keyboard or pointer batch while this report is pending.
        let pointer_reset = if pointer_pending.is_empty() {
            if let (Some(device), Some(_)) = (pointer.as_mut(), displayed_frame.as_ref()) {
                match device.read_report() {
                    Ok(Some(report)) => {
                        pointer_pending.extend(
                            report
                                .events
                                .into_iter()
                                .zip(report.event_monotonic_ns)
                                .map(|(kind, input_monotonic_ns)| SurfaceDispatchInput {
                                    kind,
                                    input_monotonic_ns,
                                }),
                        );
                        report.reset
                    }
                    Ok(None) => false,
                    Err(_) => {
                        *pointer = None;
                        break;
                    }
                }
            } else {
                false
            }
        } else {
            false
        };
        match flush_pointer(&mut pointer_pending, &input_tx) {
            Ok(true) => {}
            Ok(false) if !pointer_reset => continue,
            // A release after synchronization loss must reach the worker or
            // this surface is retired. It must not retain a pressed button.
            Ok(false) | Err(_) => break,
        }
        // A frame can take longer to paint than several keys take to type.
        // Read everything that queued up meanwhile, or the kernel's bounded
        // buffer overflows and drops it.
        #[cfg(all(
            feature = "linux-home-app",
            feature = "linux-notes-app",
            feature = "linux-files-app"
        ))]
        let mut home_search_prompt = None;
        let batch = key_input.read_batch(
            Duration::from_millis(10),
            |key| escape_closes_application(app, key.code, i32::from(key.pressed)),
            |wait| {
                Ok(match console.next_desktop_input(wait)? {
                    DesktopInput::Idle => worker::KeyRecord::Quiet,
                    DesktopInput::Other => worker::KeyRecord::Other,
                    #[cfg(linux_dev_terminal_session_end)]
                    DesktopInput::Key(event)
                        if test_revocation.takes_key(event.event.code, event.event.value == 1) =>
                    {
                        worker::KeyRecord::Quiet
                    }
                    #[cfg(all(
                        feature = "linux-home-app",
                        feature = "linux-notes-app",
                        feature = "linux-files-app"
                    ))]
                    DesktopInput::Key(event)
                        if app == AppId::Home
                            && matches!(
                                event.event.code,
                                HOME_NOTES_PERMISSION_KEY | HOME_FILES_PERMISSION_KEY
                            ) =>
                    {
                        home_search_prompt = home_search_permission_key(
                            app,
                            displayed_frame.is_some(),
                            event.event.code,
                            event.event.value,
                        );
                        if home_search_prompt.is_some() {
                            worker::KeyRecord::Quiet
                        } else {
                            worker::KeyRecord::Other
                        }
                    }
                    DesktopInput::Key(event) => app_key_record(
                        app,
                        displayed_frame.is_some(),
                        worker::AppKey {
                            code: event.event.code,
                            pressed: event.event.value == 1,
                            monotonic_ns: event.monotonic_ns,
                        },
                    ),
                    DesktopInput::SyncLost => worker::KeyRecord::SyncLost,
                })
            },
        );
        #[cfg(all(
            feature = "linux-home-app",
            feature = "linux-notes-app",
            feature = "linux-files-app"
        ))]
        if let Some(target) = home_search_prompt {
            let prompt = HomeSearchPrompt::select(
                home_denials.saved(target),
                home_search_consent.allows(target),
            );
            if let (Some(frame), Some(record)) = (&displayed_frame, &home_record) {
                use files_confirmation::Choice;
                use home_owner::grants::launch_may_request_resource_search;

                let admitted = || !prompt.loosens() || launch_may_request_resource_search(record);
                if admitted() {
                    let mut owner_live = || login_live() && surface_live();
                    let mut ask = |prompt, owner_live: &mut dyn FnMut() -> bool| {
                        observe_files_confirmation(
                            console,
                            desktop,
                            locale,
                            pointer,
                            &confirmation_session,
                            FilesConfirmation::HomeSearch { target, prompt },
                            Instant::now() + Duration::from_secs(30),
                            &mut || owner_live(),
                        )
                    };
                    let mut decision = ask(prompt, &mut owner_live);
                    let mut change = None;
                    if matches!(decision, Ok(Choice::Confirm | Choice::AlwaysDeny))
                        && owner_live()
                        && confirmation_session.check_live().is_ok()
                        && admitted()
                    {
                        let saved = match (prompt, &decision) {
                            (_, Ok(Choice::AlwaysDeny)) => {
                                // Saved before Home is retired, so a failure
                                // there cannot lose the user's refusal.
                                change = (prompt == HomeSearchPrompt::Revoke).then_some(false);
                                home_choice.cancel();
                                // The refusal holds while a failure is shown. Home
                                // stays open for that notice and is retired after it.
                                home_search_consent.refuse(target, || home_denials.deny(target))
                            }
                            (HomeSearchPrompt::LiftDenial, _) => {
                                // Lifting must never bring back an allow that
                                // this Session still held.
                                home_search_consent.set(target, false);
                                home_denials.lift(target)
                            }
                            _ => {
                                change = Some(prompt == HomeSearchPrompt::Allow);
                                true
                            }
                        };
                        if !saved {
                            decision = ask(HomeSearchPrompt::NotSaved, &mut owner_live);
                        }
                    }
                    key_input.reset_after_sync_loss();
                    reset_pointer_route(pointer);
                    if let Some(allow) = change {
                        // Stop deliveries immediately. The decision itself is recorded
                        // only after the old broker and displayed surface are gone.
                        pending_home_search_permission = Some((target, allow));
                        home_choice.cancel();
                        if let Some(broker) = &home_broker {
                            broker.stop();
                        }
                        break;
                    }
                    if decision.is_err()
                        || present_frame(
                            console,
                            desktop,
                            frame,
                            &mut login_live,
                            &mut surface_live,
                            home_notifications.map(|source| (&notice, source)),
                        )
                        .is_err()
                    {
                        break;
                    }
                }
            }
            continue;
        }
        match batch {
            worker::KeyBatchEnd::Close | worker::KeyBatchEnd::Failed => {
                close_deadline = Some(Instant::now() + APP_CLOSE_INPUT_DRAIN);
            }
            worker::KeyBatchEnd::SyncLost => {
                keyboard_sync_losses = keyboard_sync_losses.saturating_add(1);
                if let Some(frame) = &displayed_frame {
                    if !login_live()
                        || reaper.c1_session_is_live().is_err()
                        || application_child_state(&reaper) != ApplicationChildState::Live
                        || frames.is_terminal()
                    {
                        frames.mark_terminal();
                        break;
                    }
                    if present_frame(
                        console,
                        desktop,
                        frame,
                        &mut login_live,
                        &mut surface_live,
                        #[cfg(feature = "linux-home-app")]
                        home_notifications.map(|source| (&notice, source)),
                    )
                    .is_err()
                    {
                        break;
                    }
                    if application_child_state(&reaper) != ApplicationChildState::Live
                        || frames.is_terminal()
                    {
                        frames.mark_terminal();
                        break;
                    }
                }
            }
            worker::KeyBatchEnd::Quiet | worker::KeyBatchEnd::Limit => {}
        }
        // Nothing else here reacts to it: the loop condition must notice.
        #[cfg(linux_dev_terminal_session_end)]
        if test_revocation.run(|| {
            authority
                .finish_release_session(
                    login_lease,
                    super::linux_initial_login_c2::ReleaseSessionEnd::Revoked,
                )
                .is_ok()
        }) {
            super::log_pid1_stderr(format_args!("NAGI_DEV_TERMINAL_SESSION_REVOKED"));
        }
    }

    // Never carry a copied app frame past its worker or child lifetime.
    frames.mark_terminal();
    let displayed_any_frame = displayed_frame.take().is_some();
    // While Home exits by itself, neither its channel nor its screen is cut off.
    // Without a held app this returns at once.
    #[cfg(feature = "linux-home-app")]
    let home_exited = home_owner::launching::wait_for_exit(
        &home_choice,
        || login_live() && reaper.c1_session_is_live().is_ok(),
        || application_child_state(&reaper),
        || {
            console
                .next_desktop_input(Duration::from_millis(10))
                .is_ok()
        },
    );

    // Stop acceptance and mark the channel terminal before waiting on I/O or
    // painting the neutral frame. The worker may still be inside a C1 read.
    drop(input_tx);
    #[cfg(feature = "linux-files-app")]
    if let Some(broker) = &files_broker {
        broker.stop();
    }
    #[cfg(feature = "linux-notes-app")]
    if let Some(broker) = &notes_broker {
        broker.stop();
    }
    #[cfg(feature = "linux-calendar-app")]
    if let Some(broker) = &calendar_broker {
        broker.stop();
    }
    #[cfg(feature = "linux-settings-surface")]
    if let Some(broker) = &settings_broker {
        broker.stop();
    }
    #[cfg(feature = "linux-home-app")]
    if let Some(broker) = &home_broker {
        broker.stop();
    }
    let cancelled = reaper.cancel_pending_io().is_ok();
    let mut display_cleared = clear_surface_view(console).is_ok();
    // Only the count: never which keys were typed or lost.
    super::log_pid1_stderr(format_args!(
        "nagi-init: release app keyboard sync losses={keyboard_sync_losses}"
    ));
    let (server, outcome) = match worker_return.map(Ok).unwrap_or_else(|| {
        worker::wait_for_return_while_retrying(
            &returned_rx,
            Duration::from_secs(2),
            || {
                super::log_pid1_stderr(format_args!(
                    "nagi-init: release app worker still draining after cancellation"
                ));
            },
            || {
                if !display_cleared {
                    display_cleared = clear_surface_view(console).is_ok();
                }
            },
        )
    }) {
        Ok(result) => result,
        Err(_) => fence_app_cleanup(
            console,
            display_cleared,
            (
                children,
                reaper,
                worker,
                files_broker,
                notes_broker,
                calendar_broker,
                settings_broker,
                home_broker,
            ),
        ),
    };
    if worker.join().is_err() || (!cancelled && reaper.cancel_pending_io().is_err()) {
        fence_app_cleanup(
            console,
            display_cleared,
            (
                children,
                reaper,
                server,
                files_broker,
                notes_broker,
                calendar_broker,
                settings_broker,
                home_broker,
            ),
        );
    }
    let finish_retirement = || -> Result<_, AppLaunchError> {
        let retired = retire_app(
            console,
            &mut display_cleared,
            children,
            reaper,
            server,
            files_broker,
            notes_broker,
            calendar_broker,
            settings_broker,
            home_broker,
        );
        if !display_cleared {
            display_cleared = clear_surface_view(console).is_ok();
        }
        if let Ok(Some(status)) = &retired {
            super::log_pid1_stderr(format_args!(
                "{}",
                super::linux_service_lifecycle_log::app_exit_line(
                    placement_id,
                    status.exit_code,
                    status.signal,
                )
            ));
        }
        if !display_cleared {
            return Err(AppLaunchError::DisplayUnavailable);
        }
        Ok(retired?)
    };
    #[cfg(all(
        feature = "linux-home-app",
        feature = "linux-notes-app",
        feature = "linux-files-app"
    ))]
    if let Some((target, allow)) = pending_home_search_permission {
        home_search_consent.change_after_retirement(
            target,
            allow,
            || -> Result<(), AppLaunchError> {
                finish_retirement()?;
                if !login_live() || confirmation_session.check_live().is_err() {
                    return Err(BackendError::Revoked.into());
                }
                Ok(())
            },
        )?;
        return Ok(None);
    }
    let exit_status = finish_retirement()?;
    // Home may close its screen with a key still unread, which the surface
    // worker reports as an error. How Home exited decides instead.
    #[cfg(feature = "linux-home-app")]
    if let Some(status) = exit_status.filter(|_| home_exited) {
        if let Some(chosen) = home_choice.take(status.exit_code) {
            return Ok(Some(chosen));
        }
    }
    #[cfg(not(feature = "linux-home-app"))]
    let _ = exit_status;
    outcome?;
    if displayed_any_frame {
        Ok(None)
    } else {
        Err(BackendError::Unavailable.into())
    }
}

/// The apps that Home may show and open: installed, and startable by this
/// build. `None` when the installed list cannot be read. `home` is Home's own
/// verified package.
#[cfg(feature = "linux-home-app")]
fn installed_apps<Inventory: InstalledPackageInventory>(
    packages: &PackageSecurityProvider<'_, Inventory>,
    home: nagi_package::PackageManifest,
) -> Option<Vec<nagi_home_owner_channel::HomeApp>> {
    let placeholder = nagi_package::InstalledPackage {
        manifest: home,
        generation: 0,
    };
    let mut installed = [placeholder; nagi_package::MAX_SLOTS];
    let count = packages.list_installed(&mut installed).ok()?;
    Some(home_owner::listed_apps(
        installed[..count]
            .iter()
            .map(|package| (package.manifest.id(), package.manifest.name())),
        |id| startable(id).is_some(),
    ))
}

#[cfg(feature = "linux-home-app")]
fn startable(id: &str) -> Option<AppId> {
    STARTABLE
        .iter()
        .find_map(|(app, startable)| (*startable == id).then_some(*app))
}

/// Checks an app at the moment Home asks for it. An earlier list proves nothing.
#[cfg(feature = "linux-home-app")]
fn openable<Inventory: InstalledPackageInventory>(
    id: &str,
    home: &LaunchRecord,
    packages: &PackageSecurityProvider<'_, Inventory>,
    home_package: nagi_package::PackageManifest,
) -> Option<AppId> {
    use home_owner::grants;

    let check = crate::supervisor::check_grant(home.app_id, home.app_session_id, grants::LAUNCH);
    let listed = grants::permitted(home.app_id, grants::LAUNCH, check)
        && installed_apps(packages, home_package)?
            .iter()
            .any(|app| app.id == id);
    if !listed {
        // The ID came from Home, so it stays out of the log.
        super::log_pid1_stderr(format_args!(
            "nagi-init: release Home open refused ({check:?})"
        ));
        return None;
    }
    startable(id)
}

pub(super) fn clear_surface_view(console: &mut BootOwnerConsole) -> io::Result<()> {
    console.clear_session_frame()
}

type SurfaceReaper =
    C2DesktopSurfaceReaper<C3ApplicationProcessIdentity<LaunchRecord>, SpawnedProcessPidfd>;

fn poll_fd_is_quiet(fd: RawFd) -> io::Result<bool> {
    pidfd_liveness::poll_fd_is_quiet_with(|| {
        let mut descriptor = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let result = unsafe { libc::poll(&mut descriptor, 1, 0) };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        if result == 0 && descriptor.revents == 0 {
            return Ok(true);
        }
        if result > 0 && descriptor.revents & libc::POLLIN != 0 {
            return Ok(false);
        }
        Err(io::Error::other("pidfd poll returned an unexpected state"))
    })
}

fn application_child_state(reaper: &SurfaceReaper) -> ApplicationChildState {
    match reaper.c3_pidfd().as_raw_fd() {
        Ok(fd) => application_child_state_from_poll(poll_fd_is_quiet(fd)),
        Err(_) => ApplicationChildState::Unknown,
    }
}

fn application_surface_is_live(
    terminal: bool,
    child: ApplicationChildState,
    observer: &UnixStream,
) -> bool {
    if child != ApplicationChildState::Live || terminal {
        return false;
    }

    // Only observe peer shutdown. An unread frame must not count as a closed
    // channel. POLLHUP, POLLERR and POLLNVAL are reported without requesting them.
    pidfd_liveness::poll_fd_is_quiet_with(|| {
        let mut descriptor = libc::pollfd {
            fd: observer.as_raw_fd(),
            events: libc::POLLRDHUP,
            revents: 0,
        };
        // The shared observer keeps the descriptor live during this zero-timeout poll.
        let result = unsafe { libc::poll(&mut descriptor, 1, 0) };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(result == 0 && descriptor.revents == 0)
    })
    .unwrap_or(false)
}

#[cfg(all(
    feature = "linux-home-app",
    feature = "linux-notes-app",
    feature = "linux-files-app"
))]
const HOME_NOTES_PERMISSION_KEY: u16 = 65; // Linux evdev KEY_F7.

#[cfg(all(
    feature = "linux-home-app",
    feature = "linux-notes-app",
    feature = "linux-files-app"
))]
const HOME_FILES_PERMISSION_KEY: u16 = 66; // Linux evdev KEY_F8.

#[cfg(all(
    feature = "linux-home-app",
    feature = "linux-notes-app",
    feature = "linux-files-app"
))]
fn home_search_permission_key(
    app: AppId,
    displayed: bool,
    code: u16,
    value: i32,
) -> Option<nagi_home_owner_channel::SearchTarget> {
    use nagi_home_owner_channel::SearchTarget;

    if app != AppId::Home || !displayed || value != 1 {
        return None;
    }
    match code {
        HOME_NOTES_PERMISSION_KEY => Some(SearchTarget::Notes),
        HOME_FILES_PERMISSION_KEY => Some(SearchTarget::Files),
        _ => None,
    }
}

fn app_key_record(app: AppId, displayed: bool, key: worker::AppKey) -> worker::KeyRecord {
    // Filter on the Desktop thread that commits the frame, before the
    // surface worker can queue a key whose delivery might be delayed.
    #[cfg(feature = "linux-home-app")]
    if app == AppId::Home && !displayed && !(key.code == libnagi::INPUT_KEY_ESCAPE && key.pressed) {
        return worker::KeyRecord::Other;
    }
    let _ = (app, displayed);
    worker::KeyRecord::Key(key)
}

fn escape_closes_application(app: AppId, code: u16, value: i32) -> bool {
    if code != libnagi::INPUT_KEY_ESCAPE || value != 1 {
        return false;
    }
    #[cfg(any(nagi_release_build, feature = "linux-files-desktop"))]
    if app == AppId::Files {
        return false;
    }
    #[cfg(feature = "linux-notes-app")]
    if app == AppId::Notes {
        return false;
    }
    #[cfg(feature = "linux-calendar-app")]
    if app == AppId::Calendar {
        return false;
    }
    // Escape closes Home's search before it closes Home.
    #[cfg(feature = "linux-home-app")]
    if app == AppId::Home {
        return false;
    }
    let _ = app;
    true
}

fn abort_surface_setup(
    console: &mut BootOwnerConsole,
    children: &mut AppLifecycle,
    mut surface: C2DesktopApplicationSurface<
        C3ApplicationProcessIdentity<LaunchRecord>,
        SpawnedProcessPidfd,
    >,
) -> AppLaunchError {
    let mut display_cleared = clear_surface_view(console).is_ok();
    let result = surface.retire_before_worker(
        |owner, revoke| {
            revoke_and_reap(
                children,
                owner,
                revoke,
                pending_display_clear(console, &mut display_cleared),
            )
        },
        |_| BackendError::TransportFailure,
    );
    let cleanup_confirmed = match result {
        Ok(()) => true,
        Err(C2DesktopRetireError::ApplicationChannelCloseUnconfirmed) => {
            surface.retry_application_channel_close()
                == C2DesktopApplicationChannelCloseState::Confirmed
        }
        Err(_) => false,
    };
    if !cleanup_confirmed {
        fence_app_cleanup(console, display_cleared, (children, surface));
    }
    if !display_cleared && clear_surface_view(console).is_err() {
        AppLaunchError::DisplayUnavailable
    } else {
        BackendError::TransportFailure.into()
    }
}

fn retire_before_worker(
    console: &mut BootOwnerConsole,
    display_cleared: &mut bool,
    children: &mut AppLifecycle,
    mut reaper: SurfaceReaper,
    mut server: SurfaceServer,
    retained: impl Sized,
) {
    let cleanup_confirmed = reaper.cancel_pending_io().is_ok()
        && match retire_surface(
            children,
            &mut reaper,
            &mut server,
            pending_display_clear(console, display_cleared),
        ) {
            Ok(()) => true,
            Err(C2DesktopRetireError::ApplicationChannelCloseUnconfirmed) => {
                reaper.retry_application_channel_close()
                    == C2DesktopApplicationChannelCloseState::Confirmed
            }
            Err(_) => false,
        };
    if !cleanup_confirmed {
        fence_app_cleanup(
            console,
            *display_cleared,
            (children, reaper, server, retained),
        );
    }
}

fn retire_app(
    console: &mut BootOwnerConsole,
    display_cleared: &mut bool,
    children: &mut AppLifecycle,
    mut reaper: SurfaceReaper,
    mut server: SurfaceServer,
    files_broker: AppFilesBroker,
    notes_broker: AppNotesBroker,
    calendar_broker: AppCalendarBroker,
    settings_broker: AppSettingsBroker,
    home_broker: AppHomeBroker,
) -> Result<Option<ServiceExitStatus>, BackendError> {
    #[cfg(feature = "linux-files-app")]
    let mut files_broker = files_broker;
    #[cfg(feature = "linux-notes-app")]
    let mut notes_broker = notes_broker;
    #[cfg(feature = "linux-calendar-app")]
    let mut calendar_broker = calendar_broker;
    #[cfg(feature = "linux-settings-surface")]
    let mut settings_broker = settings_broker;
    #[cfg(feature = "linux-home-app")]
    let mut home_broker = home_broker;
    let result = (|| {
        // C3 polling and the owner worker drain share one retry cadence.
        let retry_clear = std::cell::RefCell::new(pending_display_clear(console, display_cleared));
        let mut reap = || {
            match retire_surface(children, &mut reaper, &mut server, || {
                retry_clear.borrow_mut()()
            }) {
                // C3 reap and Surface retirement are already confirmed. Let
                // the owner worker drain before retrying only the channel.
                Ok(()) | Err(C2DesktopRetireError::ApplicationChannelCloseUnconfirmed) => Ok(()),
                Err(error) => Err(error),
            }
        };
        // Each launch has at most one app-specific owner channel.
        #[cfg(feature = "linux-home-app")]
        if let Some(broker) = home_broker.as_mut() {
            return broker.reap_and_wait(
                reap,
                Duration::from_secs(2),
                || {
                    super::log_pid1_stderr(format_args!(
                        "nagi-init: release Home worker still draining after exact child reap"
                    ))
                },
                || {
                    retry_clear.borrow_mut()();
                },
            );
        }
        #[cfg(feature = "linux-calendar-app")]
        if let Some(broker) = calendar_broker.as_mut() {
            return broker.reap_and_wait(
                reap,
                Duration::from_secs(2),
                || {
                    super::log_pid1_stderr(format_args!(
                        "nagi-init: release Calendar worker still draining after exact child reap"
                    ))
                },
                || {
                    retry_clear.borrow_mut()();
                },
            );
        }
        #[cfg(feature = "linux-settings-surface")]
        if let Some(broker) = settings_broker.as_mut() {
            return broker.reap_and_wait(
                reap,
                Duration::from_secs(2),
                || {
                    super::log_pid1_stderr(format_args!(
                        "nagi-init: release Settings worker still draining after exact child reap"
                    ))
                },
                || {
                    retry_clear.borrow_mut()();
                },
            );
        }
        #[cfg(feature = "linux-notes-app")]
        if let Some(broker) = notes_broker.as_mut() {
            return broker.reap_and_wait(
                reap,
                Duration::from_secs(2),
                || {
                    super::log_pid1_stderr(format_args!(
                        "nagi-init: release Notes worker still draining after exact child reap"
                    ))
                },
                || {
                    retry_clear.borrow_mut()();
                },
            );
        }
        #[cfg(feature = "linux-files-app")]
        if let Some(broker) = files_broker.as_mut() {
            return broker.reap_and_wait(
                reap,
                Duration::from_secs(2),
                || {
                    super::log_pid1_stderr(format_args!(
                        "nagi-init: release Files worker still draining after exact child reap"
                    ))
                },
                || {
                    retry_clear.borrow_mut()();
                },
            );
        }
        reap().map(|()| true)
    })();

    let close_unconfirmed = result.is_ok()
        && reaper.application_channel_close_state()
            == C2DesktopApplicationChannelCloseState::Unknown
        && reaper.retry_application_channel_close()
            == C2DesktopApplicationChannelCloseState::Unknown;
    match result {
        Ok(true) if !close_unconfirmed => Ok(reaper
            .c3_owner()
            .exact_reap_receipt()
            .map(|receipt| receipt.exit_status())),
        Ok(false) if !close_unconfirmed => Err(BackendError::TransportFailure),
        _ => fence_app_cleanup(
            console,
            *display_cleared,
            (
                children,
                reaper,
                server,
                files_broker,
                notes_broker,
                calendar_broker,
                settings_broker,
                home_broker,
            ),
        ),
    }
}

fn fence_app_cleanup<T>(console: &mut BootOwnerConsole, display_cleared: bool, retained: T) -> ! {
    super::log_pid1_stderr(format_args!(
        "nagi-init: release app ownership retained after uncertain cleanup"
    ));
    if !display_cleared {
        super::log_pid1_stderr(format_args!(
            "nagi-init: release display clear remains unconfirmed; retrying while ownership is retained"
        ));
    }
    super::wait_in_pid1(move || {
        let _retained = &retained;
        let _ = clear_surface_view(console);
        std::thread::park_timeout(DISPLAY_CLEAR_RETRY_INTERVAL);
    });
}

fn pending_display_clear<'a>(
    console: &'a mut BootOwnerConsole,
    display_cleared: &'a mut bool,
) -> impl FnMut() -> bool + 'a {
    let mut next_attempt = Instant::now() + DISPLAY_CLEAR_RETRY_INTERVAL;
    move || {
        if !*display_cleared && Instant::now() >= next_attempt {
            *display_cleared = clear_surface_view(console).is_ok();
            next_attempt = Instant::now() + DISPLAY_CLEAR_RETRY_INTERVAL;
        }
        *display_cleared
    }
}

fn revoke_and_reap(
    children: &mut AppLifecycle,
    owner: &C3ApplicationProcessIdentity<LaunchRecord>,
    revoke_surface: &mut dyn FnMut() -> Result<(), BackendError>,
    retry_clear: impl FnMut() -> bool,
) -> Result<C3ApplicationExactReapReceipt<LaunchRecord>, BackendError> {
    revoke_surface()?;
    children.reap_application_surface_for_release_with_pending_clear(
        owner,
        revoke_login_record,
        retry_clear,
    )
}

fn retire_surface(
    children: &mut AppLifecycle,
    reaper: &mut SurfaceReaper,
    server: &mut SurfaceServer,
    retry_clear: impl FnMut() -> bool,
) -> Result<(), C2DesktopRetireError<BackendError>> {
    reaper.retire_after_worker(
        server,
        |owner, revoke| revoke_and_reap(children, owner, revoke, retry_clear),
        |_| BackendError::TransportFailure,
    )
}

#[derive(Default)]
struct AppPointerRoute {
    held: u8,
}

impl AppPointerRoute {
    fn route(
        &mut self,
        event: SurfaceInputKind,
        bounds: Option<(u16, u16)>,
    ) -> Option<SurfaceInputKind> {
        if matches!(event, SurfaceInputKind::Key { .. }) {
            return Some(event);
        }
        let (width, height) = bounds?;
        self.map(event, width, height)
    }

    fn map(
        &mut self,
        event: SurfaceInputKind,
        width: u16,
        height: u16,
    ) -> Option<SurfaceInputKind> {
        match event {
            SurfaceInputKind::PointerButton {
                button,
                pressed,
                x,
                y,
            } if (1..=3).contains(&button) => {
                let bit = 1 << (button - 1);
                if pressed {
                    if x >= width || y >= height {
                        return None;
                    }
                    self.held |= bit;
                    Some(event)
                } else if self.held & bit != 0 {
                    self.held &= !bit;
                    // A held button released outside the image still needs
                    // its release on the same surface to avoid sticking.
                    Some(SurfaceInputKind::PointerButton {
                        button,
                        pressed,
                        x: x.min(width.saturating_sub(1)),
                        y: y.min(height.saturating_sub(1)),
                    })
                } else {
                    None
                }
            }
            SurfaceInputKind::PointerMotion { x, y }
            | SurfaceInputKind::PointerWheel { x, y, .. }
                if x < width && y < height =>
            {
                Some(event)
            }
            _ => None,
        }
    }
}

fn send_app_key(
    sender: &mpsc::SyncSender<SurfaceDispatchInput>,
    key: worker::AppKey,
) -> Result<bool, mpsc::SendError<SurfaceDispatchInput>> {
    let input = SurfaceDispatchInput {
        kind: SurfaceInputKind::Key {
            code: key.code,
            pressed: key.pressed,
        },
        input_monotonic_ns: key.monotonic_ns,
    };
    Ok(worker::flush_input(&mut Some(input), sender)?.is_some())
}

fn monotonic_clock_ns() -> Option<u64> {
    let mut time = std::mem::MaybeUninit::<libc::timespec>::zeroed();
    // SAFETY: clock_gettime initializes the timespec on success.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, time.as_mut_ptr()) } != 0 {
        return None;
    }
    let time = unsafe { time.assume_init() };
    if time.tv_sec < 0 || !(0..1_000_000_000).contains(&time.tv_nsec) {
        return None;
    }
    u64::try_from(time.tv_sec)
        .ok()?
        .checked_mul(1_000_000_000)?
        .checked_add(u64::try_from(time.tv_nsec).ok()?)
}

fn flush_pointer(
    events: &mut VecDeque<SurfaceDispatchInput>,
    sender: &mpsc::SyncSender<SurfaceDispatchInput>,
) -> Result<bool, mpsc::SendError<SurfaceDispatchInput>> {
    while let Some(event) = events.front().copied() {
        if worker::flush_input(&mut Some(event), sender)?.is_none() {
            return Ok(false);
        }
        events.pop_front();
    }
    Ok(true)
}

fn surface_worker(
    mut server: SurfaceServer,
    observer: Arc<UnixStream>,
    session: &nagi_identity_session::SessionLeaseRevalidationHandle,
    input: Receiver<SurfaceDispatchInput>,
    frames: &worker::LatestFrame<SurfaceFrame>,
    displayed_frame_state: &Mutex<Option<DisplayedSurfaceFrame>>,
) -> (SurfaceServer, Result<(), BackendError>) {
    let _terminal = worker::LatestFrameTerminalGuard::new(frames);
    let outcome = (|| {
        if session.check_live().is_err() {
            return Err(BackendError::Revoked);
        }
        server
            .focus(1)
            .map_err(|_| BackendError::TransportFailure)?;
        let mut pointer_route = AppPointerRoute::default();
        while !frames.is_terminal() && session.check_live().is_ok() {
            match input.try_recv() {
                Ok(input) => {
                    let displayed = displayed_frame_state
                        .lock()
                        .map_err(|_| BackendError::Unavailable)?;
                    // The worker owns all reads and writes on this endpoint.
                    // Set nonblocking only for the bounded input send, then
                    // restore the existing timed frame reads on this socket.
                    let dispatched = worker::with_nonblocking_socket(&observer, || {
                        session.with_live_session_effect(|| {
                            frames
                                .dispatch_if_current(|| {
                                    let bounds =
                                        displayed.as_ref().map(|frame| (frame.width, frame.height));
                                    let Some(event) = pointer_route.route(input.kind, bounds)
                                    else {
                                        return Ok(false);
                                    };
                                    let presented = displayed.as_ref().and_then(|frame| {
                                        frame
                                            .displayed_monotonic_ns
                                            .map(|at| (frame.frame_id, Some(at)))
                                    });
                                    server.dispatch_input_with_context(
                                        InputSecurityMode::Ordinary,
                                        event,
                                        input.input_monotonic_ns,
                                        presented,
                                    )
                                })
                                .unwrap_or(Ok(false))
                        })
                    })
                    .map_err(|_| BackendError::TransportFailure)?
                    .map_err(|_| BackendError::Revoked)?;
                    match dispatched {
                        Ok(_) => {}
                        Err(
                            SurfaceServerError::ChannelPoisoned | SurfaceServerError::PeerClosed,
                        ) => {
                            break;
                        }
                        Err(_) => return Err(BackendError::TransportFailure),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
            let mut fd = libc::pollfd {
                fd: observer.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // The worker owns an open duplicate for polling only. All protocol
            // reads and writes remain with SurfaceServer.
            let observed = unsafe { libc::poll(&mut fd, 1, 10) };
            if observed < 0 || fd.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
                return Err(BackendError::TransportFailure);
            }
            // A closed peer may leave its final bytes readable alongside
            // POLLHUP. Treat the lifetime end as terminal and discard them.
            if observed > 0 && fd.revents & libc::POLLHUP != 0 {
                break;
            }
            if observed > 0 {
                match server.receive_frame() {
                    Ok(Some(true)) => {
                        if session.check_live().is_err() {
                            break;
                        }
                        if let Some(frame) = server.presented_frame() {
                            frames.publish(frame.clone());
                        }
                    }
                    Ok(_) => {}
                    Err(SurfaceServerError::ChannelPoisoned | SurfaceServerError::PeerClosed) => {
                        break
                    }
                    Err(_) => return Err(BackendError::TransportFailure),
                }
            }
        }
        Ok(())
    })();
    (server, outcome)
}

fn render_desktop_if_login_live(
    console: &mut BootOwnerConsole,
    desktop: &C2DesktopSession,
    model: &ShellModel,
    login_live: &mut impl FnMut() -> bool,
) -> Result<(), BackendError> {
    if !login_live() {
        return Err(release_login_revoked("before_render", "login_child"));
    }
    console.prepare_session_frame(|painter| model.render(painter));
    console.observe_desktop_frame_before_commit("desktop_before_initial_frame_commit");
    if !login_live() {
        return Err(release_login_revoked("before_commit", "login_child"));
    }
    commit_session_frame(console, desktop, login_live)?;
    if !login_live() {
        clear_surface_view(console).map_err(|_| BackendError::Unavailable)?;
        return Err(release_login_revoked("after_commit", "login_child"));
    }
    Ok(())
}

fn commit_prepared_desktop_frame(
    login_live: &mut impl FnMut() -> bool,
    commit: impl FnOnce() -> Result<(), BackendError>,
) -> Result<(), BackendError> {
    if !login_live() {
        return Err(BackendError::Revoked);
    }
    commit()
}

fn commit_session_frame(
    console: &mut BootOwnerConsole,
    desktop: &C2DesktopSession,
    owner_live: &mut impl FnMut() -> bool,
) -> Result<(), BackendError> {
    if !console.uses_bochs_session_pan() {
        console.observe_desktop_display_phase("desktop_before_nonbochs_frame_commit");
        desktop
            .with_live_session_effect(|_| {
                commit_prepared_desktop_frame(owner_live, || {
                    console
                        .commit_nonbochs_session_frame()
                        .map_err(|_| BackendError::Unavailable)
                })
            })
            .map_err(|_| release_login_revoked("frame_commit", "session"))??;
        console.observe_desktop_display_phase("desktop_after_nonbochs_frame_commit");
        return Ok(());
    }

    // Stage the bounded frame and request blanking while the exact C1 lease is
    // held. The synchronous Bochs pan can itself reactivate scanout, so it
    // must wait until the final callback has revalidated both the C1 session
    // and the C2 owner. Keep that validation, pan, and unblank in one effect.
    console.observe_desktop_display_phase("desktop_before_bochs_write_and_blank");
    desktop
        .with_live_session_effect(|_| {
            commit_prepared_desktop_frame(owner_live, || {
                console
                    .prepare_bochs_session_frame()
                    .map_err(|_| BackendError::Unavailable)
            })
        })
        .map_err(|_| release_login_revoked("frame_commit", "session"))??;
    console.observe_desktop_display_phase("desktop_after_bochs_blank");

    desktop
        .with_live_session_effect(|_| {
            commit_prepared_desktop_frame(owner_live, || {
                console
                    .sync_bochs_session_frame()
                    .map_err(|_| BackendError::Unavailable)?;
                console.observe_desktop_display_phase("desktop_after_bochs_pan_before_unblank");
                console
                    .finish_bochs_session_frame()
                    .map_err(|_| BackendError::Unavailable)
            })
        })
        .map_err(|_| release_login_revoked("frame_commit", "session"))??;
    console.observe_desktop_display_phase("desktop_after_bochs_unblank");
    Ok(())
}

fn present_frame(
    console: &mut BootOwnerConsole,
    desktop: &C2DesktopSession,
    frame: &SurfaceFrame,
    login_live: &mut impl FnMut() -> bool,
    surface_live: &mut impl FnMut() -> bool,
    #[cfg(feature = "linux-home-app")] notice: Option<(
        &HomeNotification,
        &dyn HomeNotificationSource,
    )>,
) -> Result<(), BackendError> {
    let mut _painted_notice = None;
    console.prepare_session_frame(|painter| {
        _painted_notice = paint_application_frame(
            painter,
            frame,
            #[cfg(feature = "linux-home-app")]
            notice,
        );
    });
    // Both the login owner and app surface must remain live before staging
    // and again immediately before the Bochs pan/unblank effect.
    let mut owners_live = || login_live() && surface_live();
    commit_session_frame(console, desktop, &mut owners_live)?;
    #[cfg(all(nagi_dev_home_focus_witness, feature = "linux-home-app"))]
    if let Some(id) = _painted_notice {
        use sha2::{Digest, Sha256};

        super::log_pid1_stderr(format_args!(
            "NAGI_DEV_HOME_FOCUS_PAINT id_sha256={:x}",
            Sha256::digest(id),
        ));
    }
    Ok(())
}

fn paint_application_frame(
    painter: &mut crate::ui::Painter<'_>,
    frame: &SurfaceFrame,
    #[cfg(feature = "linux-home-app")] notice: Option<(
        &HomeNotification,
        &dyn HomeNotificationSource,
    )>,
) -> Option<[u8; 16]> {
    let width = usize::from(frame.width);
    painter.fill(
        crate::ui::Rect::new(
            0,
            0,
            libnagi::SURFACE_WIDTH as i32,
            libnagi::SURFACE_HEIGHT as i32,
        ),
        0,
    );
    for (index, pixel) in frame.pixels.chunks_exact(4).enumerate() {
        let color = painter_pixel_from_rgba([pixel[0], pixel[1], pixel[2], pixel[3]]);
        painter.fill(
            crate::ui::Rect::new((index % width) as i32, (index / width) as i32, 1, 1),
            color,
        );
    }
    #[cfg(feature = "linux-home-app")]
    if let Some((notice, source)) = notice {
        return notice
            .paint(
                painter,
                libnagi::SURFACE_HEIGHT as u16 - STRIP_HEIGHT,
                libnagi::SURFACE_WIDTH as u16,
                source.monotonic_now(),
            )
            .map(|id| *id.as_bytes());
    }
    None
}

#[cfg(feature = "linux-files-app")]
const FILES_SEARCH_DENY: crate::ui::Rect = crate::ui::Rect::new(28, 105, 116, 24);
#[cfg(feature = "linux-files-app")]
const FILES_SEARCH_ALLOW: crate::ui::Rect = crate::ui::Rect::new(156, 105, 116, 24);
#[cfg(all(
    feature = "linux-home-app",
    feature = "linux-notes-app",
    feature = "linux-files-app"
))]
const HOME_SEARCH_ALWAYS_DENY: crate::ui::Rect = crate::ui::Rect::new(28, 137, 244, 24);

#[cfg(all(
    feature = "linux-home-app",
    feature = "linux-notes-app",
    feature = "linux-files-app"
))]
/// What Desktop asks about one Home search.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HomeSearchPrompt {
    Allow,
    Revoke,
    /// The user saved a refusal. Undoing it only brings `Allow` back.
    LiftDenial,
    /// The saved choices cannot be read, so the search is refused.
    Unreadable,
    /// The last choice was not confirmed as saved.
    NotSaved,
}

#[cfg(all(
    feature = "linux-home-app",
    feature = "linux-notes-app",
    feature = "linux-files-app"
))]
impl HomeSearchPrompt {
    /// `denied` is the saved state, `None` when it cannot be read.
    fn select(denied: Option<bool>, allowed: bool) -> Self {
        match (denied, allowed) {
            (None, _) => Self::Unreadable,
            (Some(true), _) => Self::LiftDenial,
            (Some(false), true) => Self::Revoke,
            (Some(false), false) => Self::Allow,
        }
    }

    /// Whether confirming it could lead to more access, which needs the live
    /// launch to hold the declared capability.
    fn loosens(self) -> bool {
        matches!(self, Self::Allow | Self::LiftDenial)
    }

    fn choices(self) -> &'static [files_confirmation::Choice] {
        use files_confirmation::Choice::{AlwaysDeny, Confirm, Deny};
        match self {
            Self::Allow | Self::Revoke => &[Deny, Confirm, AlwaysDeny],
            Self::LiftDenial => &[Deny, Confirm],
            Self::Unreadable | Self::NotSaved => &[Deny],
        }
    }

    fn confirm_label(self) -> &'static str {
        match self {
            Self::Revoke => "consent.home_notes.revoke",
            Self::LiftDenial => "consent.home_search.lift",
            _ => "consent.dialog.allow_once",
        }
    }
}

#[cfg(feature = "linux-files-app")]
enum FilesConfirmation<'a> {
    Search,
    #[cfg(all(
        feature = "linux-home-app",
        feature = "linux-notes-app",
        feature = "linux-files-app"
    ))]
    HomeSearch {
        target: nagi_home_owner_channel::SearchTarget,
        prompt: HomeSearchPrompt,
    },
    Delete(&'a str),
}

#[cfg(feature = "linux-files-app")]
impl FilesConfirmation<'_> {
    fn button(&self, choice: files_confirmation::Choice, paginated: bool) -> crate::ui::Rect {
        use crate::ui::Rect;
        use files_confirmation::Choice;

        if paginated {
            let x = match choice {
                Choice::Deny => 16,
                Choice::Previous => 90,
                Choice::Next => 164,
                Choice::Confirm => 238,
                Choice::AlwaysDeny => unreachable!("paginated confirmation"),
            };
            return Rect::new(x, 163, 66, 24);
        }
        match (self, choice) {
            (Self::Search, Choice::Deny) => FILES_SEARCH_DENY,
            (Self::Search, Choice::Confirm) => FILES_SEARCH_ALLOW,
            #[cfg(all(
                feature = "linux-home-app",
                feature = "linux-notes-app",
                feature = "linux-files-app"
            ))]
            (Self::HomeSearch { .. }, Choice::Deny) => FILES_SEARCH_DENY,
            #[cfg(all(
                feature = "linux-home-app",
                feature = "linux-notes-app",
                feature = "linux-files-app"
            ))]
            (Self::HomeSearch { .. }, Choice::Confirm) => FILES_SEARCH_ALLOW,
            #[cfg(all(
                feature = "linux-home-app",
                feature = "linux-notes-app",
                feature = "linux-files-app"
            ))]
            (Self::HomeSearch { .. }, Choice::AlwaysDeny) => HOME_SEARCH_ALWAYS_DENY,
            (Self::Delete(_), Choice::Deny) => Rect::new(28, 163, 116, 24),
            (Self::Delete(_), Choice::Confirm) => Rect::new(156, 163, 116, 24),
            (_, Choice::AlwaysDeny | Choice::Previous | Choice::Next) => {
                unreachable!("choice not offered by this confirmation")
            }
        }
    }
}

#[cfg(feature = "linux-files-app")]
fn files_confirmation_display_label(label: &str) -> String {
    let mut visible = String::new();
    for character in label.chars() {
        if character == '\\' {
            visible.push_str("\\\\");
        } else if character.is_control() || !crate::font::has_glyph(character) {
            visible.extend(character.escape_unicode());
        } else {
            visible.push(character);
        }
    }
    visible
}

#[cfg(feature = "linux-files-app")]
fn files_confirmation_lines(text: &str) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut width = 0;
    for character in text.chars() {
        let advance = crate::font::advance_for_char(character);
        if width + advance > 280 {
            lines.push(String::new());
            width = 0;
        }
        lines.last_mut().expect("one line exists").push(character);
        width += advance;
    }
    lines
}

#[cfg(feature = "linux-files-app")]
#[allow(clippy::too_many_arguments)]
fn observe_files_confirmation(
    console: &mut BootOwnerConsole,
    desktop: &C2DesktopSession,
    locale: nagi_localization::Locale,
    pointer: &mut Option<pointer::PointerDevice>,
    session: &nagi_identity_session::SessionLeaseRevalidationHandle,
    confirmation: FilesConfirmation<'_>,
    deadline: Instant,
    owner_live: &mut impl FnMut() -> bool,
) -> Result<files_confirmation::Choice, BackendError> {
    use files_confirmation::{Choice, ConfirmationInput, ConfirmationPages, InputResult};

    let mut input = ConfirmationInput::default();
    let mut pointer_position = None;
    if Instant::now() >= deadline {
        return Ok(Choice::Deny);
    }
    let rows = match &confirmation {
        FilesConfirmation::Search => Vec::new(),
        #[cfg(all(
            feature = "linux-home-app",
            feature = "linux-notes-app",
            feature = "linux-files-app"
        ))]
        FilesConfirmation::HomeSearch { .. } => Vec::new(),
        FilesConfirmation::Delete(label) => {
            if label.chars().any(char::is_control) {
                return Ok(Choice::Deny);
            }
            files_confirmation_lines(label)
        }
    };
    let mut pages = match &confirmation {
        #[cfg(all(
            feature = "linux-home-app",
            feature = "linux-notes-app",
            feature = "linux-files-app"
        ))]
        FilesConfirmation::HomeSearch { prompt, .. } => ConfirmationPages::single(prompt.choices()),
        _ => ConfirmationPages::new(rows.len()),
    };
    render_files_confirmation(
        console,
        desktop,
        locale,
        input.focused(),
        pointer_position,
        &confirmation,
        &pages,
        &rows,
        owner_live,
    )?;
    if !admit_files_confirmation_input(console, pointer) {
        return Ok(Choice::Deny);
    }

    let still_live = |owner_live: &mut dyn FnMut() -> bool| {
        Instant::now() < deadline && owner_live() && session.check_live().is_ok()
    };
    while still_live(owner_live) {
        let mut redraw = false;
        let mut page_changed = false;
        if let Some(device) = pointer.as_mut() {
            match device.read_report() {
                Ok(Some(report)) if !report.reset => {
                    for event in report.events {
                        if let SurfaceInputKind::PointerMotion { x, y } = event {
                            redraw |= pointer_position != Some((x, y));
                            pointer_position = Some((x, y));
                            continue;
                        }
                        let SurfaceInputKind::PointerButton {
                            button: 1,
                            pressed,
                            x,
                            y,
                        } = event
                        else {
                            continue;
                        };
                        let hit = pages.choices().iter().copied().find(|choice| {
                            confirmation
                                .button(*choice, pages.progress().is_some())
                                .contains(x.into(), y.into())
                        });
                        if let InputResult::Answer(choice) = input.pointer(pressed, hit) {
                            match pages.choose(choice) {
                                InputResult::Answer(answer) => {
                                    return Ok(if still_live(owner_live) {
                                        answer
                                    } else {
                                        Choice::Deny
                                    });
                                }
                                InputResult::Redraw => {
                                    page_changed = true;
                                    // Remaining clicks in this report predate the new page.
                                    break;
                                }
                                InputResult::Ignore => {}
                            }
                        }
                    }
                }
                Ok(None) => {}
                Ok(Some(_)) | Err(_) => return Ok(Choice::Deny),
            }
        }
        // Present any new page before accepting additional keyboard input.
        if !page_changed {
            match console.next_desktop_input(Duration::from_millis(10)) {
                Ok(DesktopInput::Key(event)) => {
                    let result = input.key(event.event.code, event.event.value, pages.choices());
                    match result {
                        InputResult::Answer(choice) => match pages.choose(choice) {
                            InputResult::Answer(answer) => {
                                return Ok(if still_live(owner_live) {
                                    answer
                                } else {
                                    Choice::Deny
                                });
                            }
                            InputResult::Redraw => {
                                page_changed = true;
                            }
                            InputResult::Ignore => {}
                        },
                        InputResult::Redraw => redraw = true,
                        InputResult::Ignore => {}
                    }
                }
                Ok(DesktopInput::Idle | DesktopInput::Other) => {}
                Ok(DesktopInput::SyncLost) | Err(_) => return Ok(Choice::Deny),
            }
        }
        if page_changed {
            input = ConfirmationInput::default();
        }
        if redraw || page_changed {
            render_files_confirmation(
                console,
                desktop,
                locale,
                input.focused(),
                pointer_position,
                &confirmation,
                &pages,
                &rows,
                owner_live,
            )?;
        }
        if page_changed && !admit_files_confirmation_input(console, pointer) {
            return Ok(Choice::Deny);
        }
    }
    Ok(Choice::Deny)
}

#[cfg(feature = "linux-files-app")]
fn admit_files_confirmation_input(
    console: &mut BootOwnerConsole,
    pointer: &mut Option<pointer::PointerDevice>,
) -> bool {
    use files_confirmation::QueuedInput;

    reset_pointer_route(pointer);
    files_confirmation::discard_queued_input(|| match console.next_desktop_input(Duration::ZERO) {
        Ok(DesktopInput::Idle) => QueuedInput::Idle,
        Ok(DesktopInput::Key(_) | DesktopInput::Other) => QueuedInput::Pending,
        Ok(DesktopInput::SyncLost) | Err(_) => QueuedInput::SyncLost,
    })
}

#[cfg(all(
    feature = "linux-home-app",
    feature = "linux-notes-app",
    feature = "linux-files-app"
))]
fn home_search_permission_lines(
    target: nagi_home_owner_channel::SearchTarget,
    prompt: HomeSearchPrompt,
) -> [(i32, Option<&'static str>); 4] {
    use nagi_home_owner_channel::SearchTarget::{Files, Notes};
    use HomeSearchPrompt::{Allow, LiftDenial, NotSaved, Revoke, Unreadable};

    let (question, detail, effect) = match (prompt, target) {
        (Allow, Files) => (
            "consent.home_files.allow_prompt",
            Some("consent.home_notes.duration"),
            "consent.home_notes.reopen",
        ),
        (Allow, Notes) => (
            "consent.home_notes.allow_prompt",
            Some("consent.home_notes.duration"),
            "consent.home_notes.reopen",
        ),
        (Revoke, Files) => (
            "consent.home_files.revoke_prompt",
            None,
            "consent.home_notes.reopen",
        ),
        (Revoke, Notes) => (
            "consent.home_notes.revoke_prompt",
            None,
            "consent.home_notes.reopen",
        ),
        (LiftDenial, Files) => (
            "consent.home_files.lift_prompt",
            Some("consent.home_search.saved"),
            "consent.home_search.lift_effect",
        ),
        (LiftDenial, Notes) => (
            "consent.home_notes.lift_prompt",
            Some("consent.home_search.saved"),
            "consent.home_search.lift_effect",
        ),
        (Unreadable, _) => (
            "consent.home_search.unreadable",
            None,
            "consent.home_search.unavailable",
        ),
        (NotSaved, _) => (
            "consent.home_search.not_saved",
            None,
            "consent.home_search.unavailable",
        ),
    };
    [
        (29, Some("consent.dialog.title")),
        (49, Some(question)),
        (65, detail),
        (81, Some(effect)),
    ]
}

#[cfg(feature = "linux-files-app")]
#[allow(clippy::too_many_arguments)]
fn render_files_confirmation(
    console: &mut BootOwnerConsole,
    desktop: &C2DesktopSession,
    locale: nagi_localization::Locale,
    focused: files_confirmation::Choice,
    pointer_position: Option<(u16, u16)>,
    confirmation: &FilesConfirmation<'_>,
    pages: &files_confirmation::ConfirmationPages,
    rows: &[String],
    owner_live: &mut impl FnMut() -> bool,
) -> Result<(), BackendError> {
    use crate::ui::Rect;
    use files_confirmation::Choice;
    use nagi_ui::{color, ColorRole, ThemeMode};

    let pixel = |role| color(ThemeMode::Light, role).to_pixel();
    console.prepare_session_frame(|painter| {
        painter.fill(
            Rect::new(
                0,
                0,
                libnagi::SURFACE_WIDTH as i32,
                libnagi::SURFACE_HEIGHT as i32,
            ),
            pixel(ColorRole::Surface),
        );
        let files_locale = match locale {
            nagi_localization::Locale::JaJp => nagi_files::localization::Locale::JaJp,
            _ => nagi_files::localization::Locale::EnUs,
        };
        let files_label =
            |key, fallback| nagi_files::localization::text(files_locale, key).unwrap_or(fallback);
        let confirm_label = match confirmation {
            FilesConfirmation::Search => {
                for (y, text) in [
                    (29, nagi_localization::text(locale, "consent.dialog.title")),
                    (48, nagi_localization::text(locale, "desktop.files.title")),
                    (
                        63,
                        nagi_localization::text(locale, "desktop.files.search.label"),
                    ),
                    (80, "search.query + files.search"),
                ] {
                    painter.text(28, y, text.as_bytes(), pixel(ColorRole::TextPrimary));
                }
                nagi_localization::text(locale, "consent.dialog.allow_once")
            }
            #[cfg(all(
                feature = "linux-home-app",
                feature = "linux-notes-app",
                feature = "linux-files-app"
            ))]
            FilesConfirmation::HomeSearch { target, prompt } => {
                for (y, key) in home_search_permission_lines(*target, *prompt) {
                    if let Some(key) = key {
                        let line = nagi_localization::text(locale, key);
                        painter.text(28, y, line.as_bytes(), pixel(ColorRole::TextPrimary));
                    }
                }
                nagi_localization::text(locale, prompt.confirm_label())
            }
            FilesConfirmation::Delete(_) => {
                let caption = files_label(
                    "files.confirm.permanent_delete",
                    "Permanently delete this item?",
                );
                for (index, row) in files_confirmation_lines(caption).iter().enumerate() {
                    painter.text(
                        18,
                        8 + 13 * index as i32,
                        row.as_bytes(),
                        pixel(ColorRole::TextPrimary),
                    );
                }
                for (index, row) in pages.visible_rows(rows).iter().enumerate() {
                    painter.text(
                        18,
                        43 + 13 * index as i32,
                        row.as_bytes(),
                        pixel(ColorRole::TextPrimary),
                    );
                }
                if let Some((current, total)) = pages.progress() {
                    let progress = format!("{current} / {total}");
                    painter.text(18, 149, progress.as_bytes(), pixel(ColorRole::TextPrimary));
                }
                files_label("files.pointer.permanent_delete", "Erase")
            }
        };
        for &choice in pages.choices() {
            let bounds = confirmation.button(choice, pages.progress().is_some());
            let label = match choice {
                #[cfg(all(
                    feature = "linux-home-app",
                    feature = "linux-notes-app",
                    feature = "linux-files-app"
                ))]
                Choice::Deny if matches!(confirmation, FilesConfirmation::HomeSearch { .. }) => {
                    nagi_localization::text(locale, "consent.home_notes.cancel")
                }
                Choice::Deny => nagi_localization::text(locale, "consent.dialog.deny"),
                Choice::AlwaysDeny => {
                    nagi_localization::text(locale, "consent.home_search.deny_always")
                }
                Choice::Confirm => confirm_label,
                Choice::Previous => files_label("files.pointer.previous_page", "Prev"),
                Choice::Next => files_label("files.pointer.next_page", "Next"),
            };
            painter.fill(bounds, pixel(ColorRole::SurfaceRaised));
            if choice == focused {
                painter.frame(bounds, pixel(ColorRole::Focus));
            }
            painter.text(
                bounds.x + 6,
                bounds.y + 7,
                label.as_bytes(),
                pixel(ColorRole::TextPrimary),
            );
        }
        if let Some((x, y)) = pointer_position {
            let (x, y) = (i32::from(x), i32::from(y));
            let ink = pixel(ColorRole::TextPrimary);
            painter.fill(Rect::new(x, y, 2, 9), ink);
            painter.fill(Rect::new(x, y, 7, 2), ink);
        }
    });
    commit_session_frame(console, desktop, owner_live)
}

fn painter_pixel_from_rgba(pixel: [u8; 4]) -> u32 {
    u32::from_le_bytes(pixel)
}

#[cfg(test)]
mod tests {
    use super::{
        commit_prepared_desktop_frame, escape_closes_application, painter_pixel_from_rgba,
        BackendError, SurfaceDispatchInput,
    };
    use crate::desktop_shell_model::AppId;
    use std::cell::Cell;

    #[test]
    fn shell_pointer_report_stops_at_sign_out() {
        use super::{pointer, shell_pointer_action};
        use crate::desktop_shell_model::{ShellAction, ShellModel};
        use nagi_desktop_surface_contract::SurfaceInputKind;
        use nagi_localization::Locale;

        let mut model = ShellModel::new(Locale::EnUs);
        let press = SurfaceInputKind::PointerButton {
            button: 1,
            pressed: true,
            x: 281,
            y: 10,
        };
        let report = |reset| pointer::Report {
            events: vec![press, SurfaceInputKind::PointerMotion { x: 100, y: 100 }],
            event_monotonic_ns: vec![None, None],
            reset,
        };

        assert_eq!(
            shell_pointer_action(&mut model, report(true)),
            ShellAction::Ignored
        );
        assert_eq!(
            shell_pointer_action(&mut model, report(false)),
            ShellAction::Logout
        );
        // The motion after Sign out must not update the closed route's pointer.
        assert_eq!(model.pointer_motion(100, 100), ShellAction::Redraw);
    }

    #[cfg(all(feature = "linux-home-app", feature = "linux-files-app"))]
    #[test]
    fn installed_apps_lists_only_current_startable_packages() {
        use super::installed_apps;
        use nagi_init_package_provider::package_trust::{
            InstalledPackageInventory, InventoryReadError, PackageSecurityProvider,
        };
        use nagi_package::{InstalledPackage, PackageManifest};

        fn manifest(id: &str, name: &str) -> PackageManifest {
            PackageManifest::parse(
                format!("id={id}\nname={name}\nversion=1.0.0\nentry=app\nsurfaces=compact\n")
                    .as_bytes(),
            )
            .unwrap()
        }

        struct Inventory(Vec<InstalledPackage>);

        impl InstalledPackageInventory for Inventory {
            fn list_inventory(
                &self,
                entries: &mut [Option<InstalledPackage>],
            ) -> Result<usize, InventoryReadError> {
                for (slot, record) in entries.iter_mut().zip(&self.0) {
                    *slot = Some(*record);
                }
                Ok(self.0.len())
            }
        }

        let home = manifest("org.nagi.home", "Home");
        let files = manifest("org.nagi.files", "Files");
        let notes = manifest("org.nagi.notes", "Notes");
        let other = manifest("com.example.other", "Other");
        let inventory = |entries: &[(PackageManifest, u64)]| {
            Inventory(
                entries
                    .iter()
                    .map(|&(manifest, generation)| InstalledPackage {
                        manifest,
                        generation,
                    })
                    .collect(),
            )
        };
        let first = inventory(&[(home, 1), (files, 2), (notes, 3), (other, 4)]);
        let first_apps = installed_apps(&PackageSecurityProvider::new(None, &first), home).unwrap();
        assert_eq!(
            first_apps
                .iter()
                .map(|app| (app.id.as_str(), app.name.as_str()))
                .collect::<Vec<_>>(),
            [("org.nagi.files", "Files"), ("org.nagi.notes", "Notes")]
        );

        let updated_notes = manifest("org.nagi.notes", "Notes updated");
        let next = inventory(&[(home, 1), (other, 4), (updated_notes, 5)]);
        let new_apps = installed_apps(&PackageSecurityProvider::new(None, &next), home).unwrap();
        assert_eq!(
            new_apps
                .iter()
                .map(|app| (app.id.as_str(), app.name.as_str()))
                .collect::<Vec<_>>(),
            [("org.nagi.notes", "Notes updated")]
        );
    }

    #[test]
    fn app_pointer_reevaluates_a_backpressured_report_after_frame_shrinks() {
        use super::{flush_pointer, AppPointerRoute, SurfaceInputKind::*};
        use std::{collections::VecDeque, sync::mpsc};

        let (sender, receiver) = mpsc::sync_channel(1);
        let fill = Key {
            code: 7,
            pressed: true,
        };
        sender
            .try_send(SurfaceDispatchInput {
                kind: fill,
                input_monotonic_ns: None,
            })
            .unwrap();
        let stale_click = PointerButton {
            button: 1,
            pressed: true,
            x: 70,
            y: 20,
        };
        let stale_wheel = PointerWheel {
            x: 70,
            y: 20,
            horizontal: 0,
            vertical: -120,
        };
        let mut pending = VecDeque::from([
            SurfaceDispatchInput {
                kind: stale_click,
                input_monotonic_ns: None,
            },
            SurfaceDispatchInput {
                kind: stale_wheel,
                input_monotonic_ns: None,
            },
        ]);
        let mut route = AppPointerRoute::default();
        assert!(route.route(stale_click, Some((100, 50))).is_some());
        assert!(!flush_pointer(&mut pending, &sender).unwrap());
        assert_eq!(receiver.recv().unwrap().kind, fill);

        let shrunk = Some((40, 15));
        for _ in 0..2 {
            flush_pointer(&mut pending, &sender).unwrap();
            assert_eq!(route.route(receiver.recv().unwrap().kind, shrunk), None);
        }
        assert!(pending.is_empty());
        assert_eq!(
            route.route(
                PointerButton {
                    button: 1,
                    pressed: false,
                    x: 70,
                    y: 20
                },
                shrunk
            ),
            Some(PointerButton {
                button: 1,
                pressed: false,
                x: 39,
                y: 14
            }),
        );
        let new_click = PointerButton {
            button: 1,
            pressed: true,
            x: 3,
            y: 4,
        };
        assert_eq!(route.route(new_click, shrunk), Some(new_click));
    }

    #[test]
    fn app_pointer_ignores_off_surface_clicks_and_preserves_a_drag_release() {
        use super::{AppPointerRoute, SurfaceInputKind::*};
        let mut route = AppPointerRoute::default();
        assert_eq!(
            route.map(
                PointerButton {
                    button: 1,
                    pressed: true,
                    x: 20,
                    y: 1
                },
                20,
                10
            ),
            None
        );
        assert_eq!(
            route.map(
                PointerButton {
                    button: 1,
                    pressed: false,
                    x: 1,
                    y: 1
                },
                20,
                10
            ),
            None
        );
        let press = PointerButton {
            button: 1,
            pressed: true,
            x: 1,
            y: 1,
        };
        assert_eq!(route.map(press, 20, 10), Some(press));
        assert_eq!(
            route.map(
                PointerButton {
                    button: 1,
                    pressed: false,
                    x: 32,
                    y: 10
                },
                20,
                10
            ),
            Some(PointerButton {
                button: 1,
                pressed: false,
                x: 19,
                y: 9
            })
        );
        assert_eq!(
            route.map(
                PointerWheel {
                    x: 20,
                    y: 1,
                    horizontal: 0,
                    vertical: 120
                },
                20,
                10
            ),
            None
        );
    }

    #[test]
    fn login_exit_after_frame_preparation_prevents_commit() {
        let committed = Cell::new(false);
        let mut login_live = || false;
        let result = commit_prepared_desktop_frame(&mut login_live, || {
            committed.set(true);
            Ok(())
        });
        assert!(matches!(result, Err(BackendError::Revoked)));
        assert!(!committed.get());
    }

    #[test]
    fn app_surface_lost_before_frame_commit_does_not_publish() {
        use super::{application_surface_is_live, ApplicationChildState};
        use std::io::Write;
        use std::net::Shutdown;
        use std::os::unix::net::UnixStream;

        let (observer, mut peer) = UnixStream::pair().unwrap();
        peer.write_all(b"pending frame").unwrap();
        let committed = Cell::new(0);
        let commit = || {
            committed.set(committed.get() + 1);
            Ok(())
        };
        let try_commit = |child, terminal| {
            commit_prepared_desktop_frame(
                &mut || application_surface_is_live(terminal, child, &observer),
                commit,
            )
        };

        assert!(try_commit(ApplicationChildState::Live, false).is_ok());
        assert!(matches!(
            try_commit(ApplicationChildState::Exited, false),
            Err(BackendError::Revoked)
        ));
        assert!(matches!(
            try_commit(ApplicationChildState::Unknown, false),
            Err(BackendError::Revoked)
        ));
        assert!(matches!(
            try_commit(ApplicationChildState::Live, true),
            Err(BackendError::Revoked)
        ));
        // A half-closed peer may still have buffered bytes on the socket.
        peer.shutdown(Shutdown::Write).unwrap();
        assert!(matches!(
            try_commit(ApplicationChildState::Live, false),
            Err(BackendError::Revoked)
        ));
        assert_eq!(committed.get(), 1);
    }

    #[test]
    fn rgba_pixels_preserve_all_channels_in_painter_byte_order() {
        assert_eq!(
            painter_pixel_from_rgba([0x11, 0x27, 0xa3, 0xf4]),
            0xf4a32711
        );
    }

    #[cfg(feature = "linux-home-app")]
    #[test]
    fn cached_home_frame_repaint_erases_revoked_notice_without_changing_child_pixels() {
        use super::{
            paint_application_frame, presentation_locale, HomeNotification, HomeNotificationSource,
            SurfaceFrame, STRIP_HEIGHT,
        };
        use crate::ui::Painter;
        use nagi_i18n::LocaleContext;
        use nagi_localization::Locale;
        use nagi_notification_core::{
            LifecycleState, NotificationError, NotificationId, NotificationUiView, Priority,
            ReadState, Severity, SourceKind, Timestamp,
        };
        use std::time::{Duration, Instant};

        struct Owner(Cell<bool>);
        impl HomeNotificationSource for Owner {
            fn read_home_notification(
                &self,
                _: &LocaleContext,
            ) -> Result<Option<NotificationUiView>, NotificationError> {
                if !self.0.get() {
                    return Err(NotificationError::SourceRejected);
                }
                Ok(Some(NotificationUiView {
                    id: NotificationId::new([1; 16]).unwrap(),
                    source_kind: SourceKind::Application,
                    source_attribution: "Notes".into(),
                    title: "Saved".into(),
                    body: "A notice".into(),
                    priority: Priority::Normal,
                    severity: Severity::Success,
                    created_at: Timestamp(1),
                    expires_at: None,
                    read_state: ReadState::Unread,
                    lifecycle: LifecycleState::Active,
                    grouping_key: None,
                    actions: vec![],
                }))
            }

            fn monotonic_now(&self) -> Timestamp {
                Timestamp(2)
            }
        }

        let width = libnagi::SURFACE_WIDTH as usize;
        let height = libnagi::SURFACE_HEIGHT as usize;
        let child_height = height - usize::from(STRIP_HEIGHT);
        let mut pixels = vec![0; width * height];
        let child_pixel = [0x11, 0x27, 0xa3, 0xf4];
        let frame = SurfaceFrame {
            frame_id: 1,
            width: width as u16,
            height: child_height as u16,
            pixels: child_pixel.repeat(width * child_height),
        };
        let owner = Owner(Cell::new(true));
        let mut notice = HomeNotification::default();
        let locale = presentation_locale(Locale::EnUs);
        let start = Instant::now();
        assert!(notice.poll(&owner, &locale, start));
        assert_eq!(
            paint_application_frame(
                &mut Painter::new(&mut pixels),
                &frame,
                Some((&notice, &owner)),
            ),
            Some([1; 16])
        );
        let strip_start = width * child_height;
        assert!(pixels[strip_start..].iter().any(|pixel| *pixel != 0));

        owner.0.set(false);
        assert!(notice.poll(&owner, &locale, start + Duration::from_secs(1)));
        // Reuse both the cached child frame and the previously painted buffer.
        assert_eq!(
            paint_application_frame(
                &mut Painter::new(&mut pixels),
                &frame,
                Some((&notice, &owner)),
            ),
            None
        );
        assert!(pixels[..strip_start]
            .iter()
            .all(|pixel| *pixel == u32::from_le_bytes(child_pixel)));
        assert!(pixels[strip_start..].iter().all(|pixel| *pixel == 0));
    }

    #[cfg(all(
        feature = "linux-home-app",
        feature = "linux-notes-app",
        feature = "linux-files-app"
    ))]
    #[test]
    fn notes_permission_shortcut_belongs_to_desktop_after_home_first_paint() {
        use super::{
            home_search_permission_key, HOME_FILES_PERMISSION_KEY, HOME_NOTES_PERMISSION_KEY,
        };
        use nagi_home_owner_channel::SearchTarget;

        for (key, target) in [
            (HOME_NOTES_PERMISSION_KEY, SearchTarget::Notes),
            (HOME_FILES_PERMISSION_KEY, SearchTarget::Files),
        ] {
            assert_eq!(
                home_search_permission_key(AppId::Home, true, key, 1),
                Some(target)
            );
            assert_eq!(home_search_permission_key(AppId::Home, false, key, 1), None);
            assert_eq!(home_search_permission_key(AppId::Notes, true, key, 1), None);
            assert_eq!(home_search_permission_key(AppId::Home, true, key, 0), None);
            assert_eq!(home_search_permission_key(AppId::Home, true, key, 2), None);
        }
        assert_eq!(
            home_search_permission_key(AppId::Home, true, libnagi::INPUT_KEY_ENTER, 1),
            None
        );
    }

    #[cfg(all(
        feature = "linux-home-app",
        feature = "linux-notes-app",
        feature = "linux-files-app"
    ))]
    #[test]
    fn home_notes_permission_labels_fit_and_have_complete_glyphs() {
        use super::files_confirmation::Choice;
        use super::HomeSearchPrompt::{self, Allow, LiftDenial, NotSaved, Revoke, Unreadable};
        use super::{home_search_permission_lines, FILES_SEARCH_DENY, HOME_SEARCH_ALWAYS_DENY};
        use nagi_home_owner_channel::SearchTarget;
        use nagi_localization::{text, Locale};

        let mut labels = vec![
            ("consent.home_notes.cancel", 104),
            (
                "consent.home_search.deny_always",
                HOME_SEARCH_ALWAYS_DENY.width - 12,
            ),
        ];
        let prompts = [Allow, Revoke, LiftDenial, Unreadable, NotSaved];
        labels.extend(prompts.map(|prompt| (prompt.confirm_label(), 104)));
        for (target, prompt) in [SearchTarget::Files, SearchTarget::Notes]
            .into_iter()
            .flat_map(|target| prompts.map(|prompt| (target, prompt)))
        {
            let mut previous_row = None;
            for (y, key) in home_search_permission_lines(target, prompt) {
                let Some(key) = key else { continue };
                if let Some(previous) = previous_row {
                    assert!(y - previous >= 12);
                }
                assert!(y + 12 <= FILES_SEARCH_DENY.y);
                previous_row = Some(y);
                labels.push((key, 264));
            }
        }

        // A saved refusal wins over this Session's allow, and an unreadable one
        // offers nothing to confirm. Only the two that could lead to more
        // access need the launch's declared capability.
        for (denied, allowed, expected) in [
            (Some(false), false, Allow),
            (Some(false), true, Revoke),
            (Some(true), false, LiftDenial),
            (Some(true), true, LiftDenial),
            (None, false, Unreadable),
            (None, true, Unreadable),
        ] {
            assert_eq!(HomeSearchPrompt::select(denied, allowed), expected);
        }
        for prompt in prompts {
            let offers = |choice| prompt.choices().contains(&choice);
            assert_eq!(prompt.choices()[0], Choice::Deny);
            assert_eq!(offers(Choice::AlwaysDeny), matches!(prompt, Allow | Revoke));
            assert_eq!(
                offers(Choice::Confirm),
                !matches!(prompt, Unreadable | NotSaved)
            );
            assert_eq!(prompt.loosens(), matches!(prompt, Allow | LiftDenial));
        }

        for locale in [Locale::EnUs, Locale::JaJp] {
            for &(key, available_width) in &labels {
                let label = text(locale, key);
                assert!(
                    label.chars().all(crate::font::has_glyph),
                    "{locale:?} {key}"
                );
                assert!(
                    label
                        .chars()
                        .map(crate::font::advance_for_char)
                        .sum::<i32>()
                        <= available_width,
                    "{locale:?} {key}"
                );
            }
        }
    }

    #[cfg(feature = "linux-home-app")]
    #[test]
    fn home_startup_keys_are_discarded_before_the_worker_can_receive_them() {
        use super::{app_key_record, worker};

        let key = |code, pressed| worker::AppKey {
            code,
            pressed,
            monotonic_ns: None,
        };
        let escape = key(libnagi::INPUT_KEY_ESCAPE, true);
        let down = key(libnagi::INPUT_KEY_DOWN, true);
        let enter = key(libnagi::INPUT_KEY_ENTER, true);
        let mut queue = worker::AppKeyInput::default();
        let mut received = Vec::new();
        for (displayed, keys) in [
            (
                false,
                vec![
                    down,
                    enter,
                    key(enter.code, false),
                    key(escape.code, false),
                    escape,
                ],
            ),
            (true, vec![down, enter]),
        ] {
            let mut edges = keys.into_iter();
            assert_eq!(
                queue.read_batch(
                    std::time::Duration::ZERO,
                    |_| false,
                    |_| Ok(edges.next().map_or(worker::KeyRecord::Quiet, |edge| {
                        app_key_record(AppId::Home, displayed, edge)
                    })),
                ),
                worker::KeyBatchEnd::Quiet,
            );
            // The worker may not receive the first batch until the frame is visible.
            assert!(queue
                .flush_with(|edge| {
                    received.push(edge);
                    Ok::<_, std::convert::Infallible>(true)
                })
                .unwrap());
        }
        assert_eq!(received, [escape, down, enter]);
        assert_eq!(
            app_key_record(AppId::Notes, false, enter),
            worker::KeyRecord::Key(enter)
        );
    }

    #[test]
    fn escape_reaches_app_surfaces_that_handle_their_own_close() {
        let escape = libnagi::INPUT_KEY_ESCAPE;
        assert!(!escape_closes_application(AppId::Notes, escape, 0));
        assert!(!escape_closes_application(AppId::Notes, escape, 2));
        assert_eq!(
            escape_closes_application(AppId::Notes, escape, 1),
            !cfg!(feature = "linux-notes-app")
        );
        #[cfg(feature = "linux-calendar-app")]
        assert!(!escape_closes_application(AppId::Calendar, escape, 1));
        #[cfg(feature = "linux-home-app")]
        assert!(!escape_closes_application(AppId::Home, escape, 1));
        #[cfg(any(nagi_release_build, feature = "linux-files-desktop"))]
        assert!(!escape_closes_application(AppId::Files, escape, 1));
    }

    #[test]
    fn application_fd_liveness_requires_a_nonready_pidfd() {
        use super::poll_fd_is_quiet;
        use std::io::Write;
        use std::os::fd::AsRawFd;
        use std::os::unix::net::UnixStream;

        let (monitor, mut peer) = UnixStream::pair().unwrap();
        assert!(poll_fd_is_quiet(monitor.as_raw_fd()).unwrap());
        peer.write_all(b"ready").unwrap();
        assert!(!poll_fd_is_quiet(monitor.as_raw_fd()).unwrap());
    }
}
