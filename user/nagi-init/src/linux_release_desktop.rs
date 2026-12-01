//! Product Desktop launch uses the C1 session, installed package and C3 child.

use super::linux_c3_boot_launch::AuthenticatedBootService;
use super::linux_desktop_surface_entry::{C2DesktopSession, C2DesktopSurfaceReaper};
use super::linux_owner_registration_console::{BootOwnerConsole, DesktopInput};
use super::linux_task24_endpoint_launch::{revoke_login_record, BootLoginIssuer};
use super::linux_x86_64_process::LinuxProcessOs;
use super::{
    spawn_with_supervisor, BackendError, C3ApplicationExactReapReceipt,
    C3ApplicationProcessIdentity, ProcessLifecycle,
};
use crate::desktop_shell_model::{AppId, ShellAction, ShellModel};
use crate::profile_volume_notes_owner::AppStorageOwners;
use libnagi::launch::{LaunchPlacement, LaunchRecord};
use nagi_desktop_surface_contract::{
    InputSecurityMode, SurfaceFrame, SurfaceInputKind, SurfaceServer, SurfaceServerError,
};
use nagi_init_package_provider::package_trust::{
    InstalledPackageBlobStore, PackageSecurityProvider, PackageServiceSessionOwner,
    PackageServiceSessionOwnerError,
};
use nagi_service_contract::ServiceId;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(feature = "linux-files-app")]
#[path = "linux_release_files_owner.rs"]
mod files_owner;

#[path = "linux_release_desktop_worker.rs"]
mod worker;

#[cfg(feature = "linux-files-app")]
type AppFilesBroker = Option<files_owner::FilesBroker>;
#[cfg(not(feature = "linux-files-app"))]
type AppFilesBroker = ();

type AppLifecycle = ProcessLifecycle<LinuxProcessOs, ServiceId, LaunchRecord>;

pub(super) struct UserLogout(());

pub(super) fn run(
    console: &mut BootOwnerConsole,
    boot: &AuthenticatedBootService<'_>,
    authority: &BootLoginIssuer<'_>,
    login_lease: super::pid1_live_peer_supplier::SessionLease,
    packages: &PackageServiceSessionOwner<'_>,
    blobs: &dyn InstalledPackageBlobStore,
    storage: &mut AppStorageOwners,
    locale: nagi_localization::Locale,
    mut login_live: impl FnMut() -> bool,
) -> Result<UserLogout, BackendError> {
    let desktop = authority
        .desktop_session(login_lease)
        .map_err(|_| BackendError::IdentityRejected)?;
    let mut model = ShellModel::new(locale);
    let mut children = AppLifecycle::new(LinuxProcessOs);
    let mut placement_id = 1u64;
    render_desktop(console, &desktop, &model)?;
    loop {
        if !login_live() || !matches!(boot.poll_task24_required_identity_exit(), Ok(false)) {
            return Err(BackendError::Revoked);
        }
        desktop
            .with_live_session_effect(|_| ())
            .map_err(|_| BackendError::Revoked)?;
        let input = console
            .next_desktop_input(Duration::from_millis(50))
            .map_err(|_| BackendError::Unavailable)?;
        if !login_live() || !matches!(boot.poll_task24_required_identity_exit(), Ok(false)) {
            return Err(BackendError::Revoked);
        }
        let event = match input {
            DesktopInput::Idle => continue,
            DesktopInput::SyncLost => {
                // The shell uses only press edges and has no held-key state.
                // Repaint its current focus; the console discards to SYN_REPORT.
                render_desktop(console, &desktop, &model)?;
                continue;
            }
            DesktopInput::Key(event) => event,
        };
        let action = desktop
            .with_live_session_effect(|_| model.on_key(event))
            .map_err(|_| BackendError::Revoked)?;
        match action {
            ShellAction::Ignored => {}
            ShellAction::Redraw => render_desktop(console, &desktop, &model)?,
            ShellAction::Logout => return Ok(UserLogout(())),
            ShellAction::Launch(app) => {
                placement_id = placement_id
                    .checked_add(1)
                    .ok_or(BackendError::Unavailable)?;
                match launch(
                    app,
                    placement_id,
                    &desktop,
                    authority,
                    login_lease,
                    packages,
                    blobs,
                    storage,
                    locale,
                    &mut children,
                    console,
                    || {
                        login_live()
                            && matches!(boot.poll_task24_required_identity_exit(), Ok(false))
                    },
                ) {
                    Ok(()) if children.active_len() == 0 => {}
                    Err(error) if children.active_len() == 0 => {
                        super::log_pid1_stderr(format_args!(
                            "nagi-init: release application rejected ({error:?})"
                        ));
                    }
                    _ => fence(children, ()),
                }
                if !login_live() || !matches!(boot.poll_task24_required_identity_exit(), Ok(false))
                {
                    return Err(BackendError::Revoked);
                }
                render_desktop(console, &desktop, &model)?;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn launch(
    app: AppId,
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
    mut login_live: impl FnMut() -> bool,
) -> Result<(), BackendError> {
    let id: &str = match app {
        AppId::Notes => "org.nagi.notes",
        AppId::Files => "org.nagi.files",
        #[cfg(any(linux_task24_settings, feature = "linux-settings-surface"))]
        AppId::Settings => "org.nagi.settings",
        #[cfg(any(
            all(linux_task24_calendar_app, not(nagi_release_build)),
            feature = "linux-calendar-app"
        ))]
        AppId::Calendar => "org.nagi.calendar",
        #[allow(unreachable_patterns)]
        _ => return Err(BackendError::Unavailable),
    };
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
    let filesystem_policy = if app == AppId::Files {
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
        return Err(BackendError::Unavailable);
    } else {
        let root = match app {
            AppId::Notes => authority
                .request_notes_process_root(login_lease, storage)
                .and_then(|root| root.into_process_storage(app_id)),
            AppId::Files => return Err(BackendError::Unavailable),
            #[cfg(any(linux_task24_settings, feature = "linux-settings-surface"))]
            AppId::Settings => authority
                .request_profile_app_process_root(
                    login_lease,
                    storage,
                    crate::profile_volume_notes_owner::ProfileAppProcessRootKind::Settings,
                )
                .and_then(|root| root.into_process_storage(app_id)),
            #[cfg(any(
                all(linux_task24_calendar_app, not(nagi_release_build)),
                feature = "linux-calendar-app"
            ))]
            AppId::Calendar => authority
                .request_profile_app_process_root(
                    login_lease,
                    storage,
                    crate::profile_volume_notes_owner::ProfileAppProcessRootKind::Calendar,
                )
                .and_then(|root| root.into_process_storage(app_id)),
            #[allow(unreachable_patterns)]
            _ => return Err(BackendError::Unavailable),
        }
        .map_err(|_| BackendError::IdentityRejected)?;

        super::ProcessFilesystemPolicy::Application(root)
    };

    if !login_live() {
        return Err(BackendError::Revoked);
    }
    let worker_session = authority
        .desktop_session_revalidation(login_lease)
        .map_err(|_| BackendError::Revoked)?;
    worker_session
        .check_live()
        .map_err(|_| BackendError::Revoked)?;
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
        Duration::from_secs(3),
        Duration::from_millis(10),
        || !login_live(),
    );
    let (owner, pidfd, stream) = match handoff {
        Ok(handoff) => handoff.into_parts(),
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
            return Err(error);
        }
    };
    let observer = match stream.try_clone().and_then(|observer| {
        observer.set_read_timeout(Some(Duration::from_secs(1)))?;
        observer.set_write_timeout(Some(Duration::from_secs(1)))?;
        Ok(observer)
    }) {
        Ok(observer) => observer,
        Err(_) => {
            let _ = children.reap_application_surface_for_release(&owner, revoke_login_record);
            return Err(BackendError::TransportFailure);
        }
    };
    #[cfg(feature = "linux-files-app")]
    let files_broker_input = match files_owner_channel {
        Some((root, channel)) => match pidfd.duplicate_for_authority() {
            Ok(child) => Some((root, channel, child)),
            Err(_) => {
                let _ = children.reap_application_surface_for_release(&owner, revoke_login_record);
                return Err(BackendError::TransportFailure);
            }
        },
        None => None,
    };
    let mut surface = match desktop.attach_application_surface(
        owner,
        pidfd,
        stream,
        libnagi::SURFACE_WIDTH as u16,
        libnagi::SURFACE_HEIGHT as u16,
    ) {
        Ok(surface) => surface,
        Err(failure) => {
            let _ =
                children.reap_application_surface_for_release(&failure.owner, revoke_login_record);
            return Err(BackendError::IdentityRejected);
        }
    };
    let initialized = surface.initialize().is_ok();
    let (server, mut reaper) = match surface.into_io_worker_parts() {
        Ok(parts) => parts,
        Err((mut surface, _)) => {
            clear_surface_view(console);
            if surface
                .retire_before_worker(
                    |owner, revoke| revoke_and_reap(children, owner, revoke),
                    |_| BackendError::TransportFailure,
                )
                .is_err()
            {
                fence(children, surface);
            }
            return Err(BackendError::TransportFailure);
        }
    };
    if !initialized {
        clear_surface_view(console);
        retire_before_worker(children, reaper, server, ());
        return Err(BackendError::TransportFailure);
    }
    #[cfg(feature = "linux-files-app")]
    let files_broker = match files_broker_input {
        Some((root, channel, child)) => match files_owner::start(root, channel, child) {
            Ok(broker) => Some(broker),
            Err(root) => {
                clear_surface_view(console);
                retire_before_worker(children, reaper, server, root);
                return Err(BackendError::TransportFailure);
            }
        },
        None => None,
    };
    #[cfg(not(feature = "linux-files-app"))]
    let files_broker = ();
    let (input_tx, inputs) = mpsc::sync_channel(16);
    let frames = Arc::new(worker::LatestFrame::new());
    let worker_frames = Arc::clone(&frames);
    let (returned, returned_rx) = mpsc::sync_channel(1);
    let worker = match worker::start_with_input(server, |start| {
        std::thread::Builder::new()
            .name("nagi-app-surface".into())
            .spawn(move || {
                if let Ok(server) = start.recv() {
                    let _ = returned.send(surface_worker(
                        server,
                        observer,
                        &worker_session,
                        inputs,
                        &worker_frames,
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
            clear_surface_view(console);
            if worker.is_some_and(|worker| worker.join().is_err()) {
                fence(children, (reaper, server, files_broker));
            }
            if reaper.cancel_pending_io().is_err() {
                fence(children, (reaper, server, files_broker));
            }
            retire_app(children, reaper, server, files_broker)?;
            return Err(BackendError::TransportFailure);
        }
    };
    let first_frame_deadline = Instant::now() + Duration::from_secs(3);
    let mut displayed_frame = None;
    let mut worker_return = None;
    let mut key_input = worker::AppKeyInput::default();
    while login_live() && reaper.c1_session_is_live().is_ok() {
        match returned_rx.try_recv() {
            Ok(server) => {
                worker_return = Some(server);
                break;
            }
            Err(mpsc::TryRecvError::Disconnected) => break,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if let Some(frame) = frames.take() {
            if !login_live() || present_frame(console, desktop, &frame).is_err() {
                break;
            }
            displayed_frame = Some(frame);
        } else if displayed_frame.is_none() && Instant::now() >= first_frame_deadline {
            break;
        }
        match key_input.flush(&input_tx) {
            Ok(true) => {}
            Ok(false) => {
                // Backpressure the evdev reader without tearing down the app.
                std::thread::park_timeout(Duration::from_millis(10));
                continue;
            }
            Err(_) => break,
        }
        match console.next_desktop_input(Duration::from_millis(10)) {
            Ok(DesktopInput::Key(event)) => {
                if event.code == libnagi::INPUT_KEY_ESCAPE && event.value == 1 {
                    break;
                }
                key_input.queue(worker::AppKey {
                    code: event.code,
                    pressed: event.value == 1,
                });
            }
            Ok(DesktopInput::SyncLost) => {
                key_input.reset_after_sync_loss();
                if let Some(frame) = &displayed_frame {
                    if !login_live() || present_frame(console, desktop, frame).is_err() {
                        break;
                    }
                }
            }
            Ok(DesktopInput::Idle) => {}
            Err(_) => break,
        }
    }

    // Stop acceptance and mark the channel terminal before waiting on I/O or
    // painting the neutral frame. The worker may still be inside a C1 read.
    drop(input_tx);
    #[cfg(feature = "linux-files-app")]
    if let Some(broker) = &files_broker {
        broker.stop();
    }
    let cancelled = reaper.cancel_pending_io().is_ok();
    clear_surface_view(console);
    let (server, outcome) = match worker_return.map(Ok).unwrap_or_else(|| {
        worker::wait_for_return(&returned_rx, Duration::from_secs(2), || {
            super::log_pid1_stderr(format_args!(
                "nagi-init: release app worker still draining after cancellation"
            ));
        })
    }) {
        Ok(result) => result,
        Err(_) => fence(children, (reaper, worker, files_broker)),
    };
    if worker.join().is_err() || (!cancelled && reaper.cancel_pending_io().is_err()) {
        fence(children, (reaper, server, files_broker));
    }
    retire_app(children, reaper, server, files_broker)?;
    outcome?;
    if displayed_frame.is_some() {
        Ok(())
    } else {
        Err(BackendError::Unavailable)
    }
}

pub(super) fn clear_surface_view(console: &mut BootOwnerConsole) {
    console.prepare_session_frame(|painter| {
        painter.fill(
            crate::ui::Rect::new(
                0,
                0,
                libnagi::SURFACE_WIDTH as i32,
                libnagi::SURFACE_HEIGHT as i32,
            ),
            0,
        )
    });
    let _ = console.commit_session_frame();
}

type SurfaceReaper = C2DesktopSurfaceReaper<
    C3ApplicationProcessIdentity<LaunchRecord>,
    nagi_init_spawn_contract::SpawnedProcessPidfd,
>;

fn retire_before_worker(
    children: &mut AppLifecycle,
    mut reaper: SurfaceReaper,
    mut server: SurfaceServer,
    retained: impl Sized,
) {
    if reaper.cancel_pending_io().is_err()
        || retire_surface(children, &mut reaper, &mut server).is_err()
    {
        fence(children, (reaper, server, retained));
    }
}

fn retire_app(
    children: &mut AppLifecycle,
    mut reaper: SurfaceReaper,
    mut server: SurfaceServer,
    files_broker: AppFilesBroker,
) -> Result<(), BackendError> {
    #[cfg(feature = "linux-files-app")]
    let mut files_broker = files_broker;
    #[cfg(feature = "linux-files-app")]
    let result = match files_broker.as_mut() {
        Some(broker) => broker.reap_and_wait(
            || retire_surface(children, &mut reaper, &mut server),
            Duration::from_secs(2),
            || {
                super::log_pid1_stderr(format_args!(
                    "nagi-init: release Files worker still draining after exact child reap"
                ))
            },
        ),
        None => retire_surface(children, &mut reaper, &mut server).map(|()| true),
    };
    #[cfg(not(feature = "linux-files-app"))]
    let result = retire_surface(children, &mut reaper, &mut server).map(|()| true);

    match result {
        Ok(true) => Ok(()),
        Ok(false) => Err(BackendError::TransportFailure),
        Err(_) => fence(children, (reaper, server, files_broker)),
    }
}

fn revoke_and_reap(
    children: &mut AppLifecycle,
    owner: &C3ApplicationProcessIdentity<LaunchRecord>,
    revoke_surface: &mut dyn FnMut() -> Result<(), BackendError>,
) -> Result<C3ApplicationExactReapReceipt<LaunchRecord>, BackendError> {
    revoke_surface()?;
    children.reap_application_surface_for_release(owner, revoke_login_record)
}

fn retire_surface(
    children: &mut AppLifecycle,
    reaper: &mut SurfaceReaper,
    server: &mut SurfaceServer,
) -> Result<(), BackendError> {
    reaper
        .retire_after_worker(
            server,
            |owner, revoke| revoke_and_reap(children, owner, revoke),
            |_| BackendError::TransportFailure,
        )
        .map_err(|_| BackendError::TransportFailure)
}

fn fence<T, U>(owner: T, retained: U) -> ! {
    super::log_pid1_stderr(format_args!(
        "nagi-init: release app ownership retained after uncertain cleanup"
    ));
    super::wait_in_pid1(move || {
        let _retained = (&owner, &retained);
        super::wait_for_pid1_os_event();
    });
}

fn surface_worker(
    mut server: SurfaceServer,
    observer: UnixStream,
    session: &nagi_identity_session::SessionLeaseRevalidationHandle,
    input: Receiver<worker::AppKey>,
    frames: &worker::LatestFrame<SurfaceFrame>,
) -> (SurfaceServer, Result<(), BackendError>) {
    let outcome = (|| {
        if session.check_live().is_err() {
            return Err(BackendError::Revoked);
        }
        server
            .focus(1)
            .map_err(|_| BackendError::TransportFailure)?;
        while session.check_live().is_ok() {
            match input.try_recv() {
                Ok(key) => {
                    let event = SurfaceInputKind::Key {
                        code: key.code,
                        pressed: key.pressed,
                    };
                    // The worker owns all reads and writes on this endpoint.
                    // Set nonblocking only for the bounded input send, then
                    // restore the existing timed frame reads on this socket.
                    let dispatched = worker::with_nonblocking_socket(&observer, || {
                        session.with_live_session_effect(|| {
                            server.dispatch_input(InputSecurityMode::Ordinary, event)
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

fn render_desktop(
    console: &mut BootOwnerConsole,
    desktop: &C2DesktopSession,
    model: &ShellModel,
) -> Result<(), BackendError> {
    console.prepare_session_frame(|painter| model.render(painter));
    commit_session_frame(console, desktop)
}

fn commit_session_frame(
    console: &mut BootOwnerConsole,
    desktop: &C2DesktopSession,
) -> Result<(), BackendError> {
    desktop
        .with_live_session_effect(|_| console.commit_session_frame())
        .map_err(|_| BackendError::Revoked)?
        .map_err(|_| BackendError::Unavailable)
}

fn present_frame(
    console: &mut BootOwnerConsole,
    desktop: &C2DesktopSession,
    frame: &SurfaceFrame,
) -> Result<(), BackendError> {
    let width = usize::from(frame.width);
    console.prepare_session_frame(|painter| {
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
            let color =
                (u32::from(pixel[0]) << 16) | (u32::from(pixel[1]) << 8) | u32::from(pixel[2]);
            painter.fill(
                crate::ui::Rect::new((index % width) as i32, (index / width) as i32, 1, 1),
                color,
            );
        }
    });
    commit_session_frame(console, desktop)
}
