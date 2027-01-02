//! C2's typed Desktop entry from the attached C1 Session to a C3-owned app
//! surface channel. C2 owns the surface binding and `SurfaceServer`; C3 keeps
//! the exact launch record, pidfd, generation, and reap authority.

use std::io;
use std::net::Shutdown;
use std::num::NonZeroU64;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[cfg(nagi_dev_servo_media)]
use nagi_desktop_surface_contract::DEVELOPMENT_SERVO_SURFACE_APP_ID;
use nagi_desktop_surface_contract::{
    SurfaceClientConfig, SurfaceError, SurfaceOwnerBinding, SurfaceReady, SurfaceServer,
    SurfaceServerError, SurfaceServerIoCancelHandle, DESKTOP_SURFACE_APP_ID,
};
use nagi_identity_session::{C1IssuedInteractiveSession, SessionLeaseRevalidationHandle};
use nagi_sdk::AppId;

static NEXT_SURFACE_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_SURFACE_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Read-only identity view implemented by C3's exact live-child owner token.
/// These values bind the Desktop surface; exact child authorization remains
/// with C3 and its retained launch record.
pub(crate) trait C3DesktopApplicationIdentity {
    /// C3's receipt remains private to its integration module. The adapter
    /// selects the concrete type without exporting the launch-record type.
    type LaunchRecord: Eq;
    type ExactReapReceipt: C3DesktopExactReapReceipt<Self::LaunchRecord>;

    fn process_id(&self) -> u32;
    fn process_generation(&self) -> NonZeroU64;
    fn app_id(&self) -> AppId;
    fn launch_record(&self) -> &Self::LaunchRecord;

    /// A development worker is bound to the exact lease used at launch.
    #[cfg(nagi_dev_servo_media)]
    fn development_servo_session(&self) -> Option<&SessionLeaseRevalidationHandle>;
}

/// Typed field view over C3's private exact-reap receipt. C2 performs the
/// comparisons against the retained owner before retiring its surface lease.
pub(crate) trait C3DesktopExactReapReceipt<LaunchRecord> {
    fn process_id(&self) -> u32;
    fn process_generation(&self) -> NonZeroU64;
    fn launch_record(&self) -> &LaunchRecord;
}

/// PID descriptor carried with the exact C3 handoff. C2 checks that it names
/// the same process before accepting the channel.
pub(crate) trait C3DesktopApplicationPidfd {
    fn process_id(&self) -> u32;
}

mod c3_handoff_sealed {
    pub trait OwnerChannel {}
    pub trait Handoff {}
}

/// App-owner endpoint supplied only by C3's same-child, one-shot handoff.
/// The private supertrait prevents sibling modules from manufacturing a
/// channel adapter for an arbitrary stream.
pub(super) trait C3DesktopApplicationOwnerChannel: c3_handoff_sealed::OwnerChannel {
    fn app_id(&self) -> AppId;
    fn into_stream(self) -> UnixStream;
}

/// Consuming view of C3's private exact-child handoff. This is the only C2
/// entry that can admit an app-owner channel; there is deliberately no raw
/// UnixStream overload for storage endpoints. Its private supertrait keeps
/// concrete adapters inside this module, bound to C3's exact handoff type.
pub(super) trait C3DesktopApplicationHandoff: c3_handoff_sealed::Handoff + Sized {
    type Owner: C3DesktopApplicationIdentity;
    type Pidfd: C3DesktopApplicationPidfd;
    type OwnerChannel: C3DesktopApplicationOwnerChannel;

    fn into_c2_parts(
        self,
    ) -> (
        Self::Owner,
        Self::Pidfd,
        UnixStream,
        Option<Self::OwnerChannel>,
    );
}

/// Seal the bridge to C3's one-shot value. Its producer validates the live
/// child's pid, launch record, generation, surface policy, and transfer state.
#[cfg(all(
    target_os = "linux",
    target_arch = "x86_64",
    feature = "desktop-login",
    not(linux_dev_preview_smoke)
))]
impl c3_handoff_sealed::OwnerChannel for super::C3ApplicationOwnerChannelHandoff {}

#[cfg(all(
    target_os = "linux",
    target_arch = "x86_64",
    feature = "desktop-login",
    not(linux_dev_preview_smoke)
))]
impl C3DesktopApplicationOwnerChannel for super::C3ApplicationOwnerChannelHandoff {
    fn app_id(&self) -> AppId {
        super::C3ApplicationOwnerChannelHandoff::app_id(self)
    }

    fn into_stream(self) -> UnixStream {
        super::C3ApplicationOwnerChannelHandoff::into_stream(self)
    }
}

#[cfg(all(
    target_os = "linux",
    target_arch = "x86_64",
    feature = "desktop-login",
    not(linux_dev_preview_smoke)
))]
impl<Record> c3_handoff_sealed::Handoff for super::C3ApplicationSurfaceHandoff<Record> where
    super::C3ApplicationProcessIdentity<Record>:
        C3DesktopApplicationIdentity<LaunchRecord = Record>
{
}

#[cfg(all(
    target_os = "linux",
    target_arch = "x86_64",
    feature = "desktop-login",
    not(linux_dev_preview_smoke)
))]
impl<Record> C3DesktopApplicationHandoff for super::C3ApplicationSurfaceHandoff<Record>
where
    super::C3ApplicationProcessIdentity<Record>:
        C3DesktopApplicationIdentity<LaunchRecord = Record>,
{
    type Owner = super::C3ApplicationProcessIdentity<Record>;
    type Pidfd = nagi_init_spawn_contract::SpawnedProcessPidfd;
    type OwnerChannel = super::C3ApplicationOwnerChannelHandoff;

    fn into_c2_parts(
        self,
    ) -> (
        Self::Owner,
        Self::Pidfd,
        UnixStream,
        Option<Self::OwnerChannel>,
    ) {
        super::C3ApplicationSurfaceHandoff::into_parts_with_owner_channel(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum C2DesktopApplicationChannelCloseState {
    NotPresent,
    Open,
    Confirmed,
    Unknown,
}

/// One-shot C2-bound owner channel. It can only be created while consuming a
/// C3 handoff that carries the channel for the same child.
pub(super) struct C2DesktopApplicationOwnerChannel {
    app_id: AppId,
    stream: UnixStream,
}

impl C2DesktopApplicationOwnerChannel {
    pub(super) fn app_id(&self) -> AppId {
        self.app_id
    }

    pub(super) fn into_stream(self) -> UnixStream {
        self.stream
    }

    fn shutdown(&self) -> io::Result<()> {
        self.stream.shutdown(Shutdown::Both)
    }
}

impl C3DesktopApplicationPidfd for nagi_init_spawn_contract::SpawnedProcessPidfd {
    fn process_id(&self) -> u32 {
        self.process_id()
    }
}

#[derive(Debug)]
pub(crate) enum C2DesktopSessionError {
    C1BindingMismatch,
    SessionRevoked,
}

#[derive(Debug)]
pub(crate) enum C2DesktopAttachError {
    #[cfg(nagi_dev_servo_media)]
    C1BindingMismatch,
    SessionRevoked,
    PidfdMismatch,
    ApplicationOwnerChannelAppIdMismatch,
    AssignmentExhausted,
    InvalidBinding(SurfaceError),
    InvalidAssignment(SurfaceError),
    StreamClone(io::Error),
    ApplicationOwnerChannelClone(io::Error),
    Surface(SurfaceError),
}

/// A live C1-issued Session paired with its non-serializable C1 revalidation
/// handle. The constructor rejects a mismatched handle; app IDs and surface
/// route fields never stand in for this Session.
pub(crate) struct C2DesktopSession {
    issued: Arc<C1IssuedInteractiveSession>,
    revalidation: Arc<SessionLeaseRevalidationHandle>,
    assignments: SurfaceAssignmentAllocator,
}

impl C2DesktopSession {
    pub(crate) fn from_c1_session(
        issued: Arc<C1IssuedInteractiveSession>,
        revalidation: Arc<SessionLeaseRevalidationHandle>,
    ) -> Result<Self, C2DesktopSessionError> {
        if !issued.matches_revalidation_handle(&revalidation) {
            return Err(C2DesktopSessionError::C1BindingMismatch);
        }
        revalidation
            .check_live()
            .map_err(|_| C2DesktopSessionError::SessionRevoked)?;
        Ok(Self {
            issued,
            revalidation,
            assignments: SurfaceAssignmentAllocator::new(),
        })
    }

    pub(crate) fn issued_session(&self) -> &C1IssuedInteractiveSession {
        &self.issued
    }

    /// Admit one C1-protected Desktop effect on the current thread. Frame-row
    /// writes are deadline-bounded. Bochs pan ioctls run between lease effects:
    /// the display is blanked before pan, and the lease is reacquired before
    /// unblanking so a revoked Session cannot expose a late frame. Do not
    /// spawn/join a worker or call a C1 lifecycle API from `effect`.
    pub(crate) fn with_live_session_effect<T>(
        &self,
        effect: impl FnOnce(&C1IssuedInteractiveSession) -> T,
    ) -> Result<T, C2DesktopSessionError> {
        self.revalidation
            .with_live_session_effect(|| effect(&self.issued))
            .map_err(|_| C2DesktopSessionError::SessionRevoked)
    }

    /// Bind a C3-transferred per-child channel to this exact C1 Session and
    /// Desktop-assigned surface. The exact C3 owner and pidfd remain held in
    /// the returned value for the later revoke/reap sequence.
    pub(crate) fn attach_application_surface<Owner, Pidfd>(
        &self,
        owner: Owner,
        pidfd: Pidfd,
        stream: UnixStream,
        max_width: u16,
        max_height: u16,
    ) -> Result<C2DesktopApplicationSurface<Owner, Pidfd>, C2DesktopAttachFailure<Owner, Pidfd>>
    where
        Owner: C3DesktopApplicationIdentity,
        Pidfd: C3DesktopApplicationPidfd,
    {
        self.attach_application_surface_inner(owner, pidfd, stream, max_width, max_height, false)
    }

    fn attach_application_surface_inner<Owner, Pidfd>(
        &self,
        owner: Owner,
        pidfd: Pidfd,
        stream: UnixStream,
        max_width: u16,
        max_height: u16,
        retain_observer: bool,
    ) -> Result<C2DesktopApplicationSurface<Owner, Pidfd>, C2DesktopAttachFailure<Owner, Pidfd>>
    where
        Owner: C3DesktopApplicationIdentity,
        Pidfd: C3DesktopApplicationPidfd,
    {
        #[cfg(nagi_dev_servo_media)]
        if !surface_launch_lease_matches(
            owner.app_id(),
            owner.development_servo_session(),
            |lease| {
                self.issued.matches_revalidation_handle(lease)
                    && lease.generation() == self.revalidation.generation()
            },
        ) {
            return Err(C2DesktopAttachFailure {
                owner,
                pidfd,
                stream,
                error: C2DesktopAttachError::C1BindingMismatch,
            });
        }

        let assignment = match self.assignments.issue(max_width, max_height) {
            Ok(assignment) => assignment,
            Err(error) => {
                return Err(C2DesktopAttachFailure {
                    owner,
                    pidfd,
                    stream,
                    error,
                });
            }
        };
        let backup_stream = match stream.try_clone() {
            Ok(stream) => stream,
            Err(error) => {
                return Err(C2DesktopAttachFailure {
                    owner,
                    pidfd,
                    stream,
                    error: C2DesktopAttachError::StreamClone(error),
                });
            }
        };

        let binding = match surface_owner_binding(
            self.issued.session_id().as_str(),
            &owner,
            &pidfd,
            assignment,
        ) {
            Ok(binding) => binding,
            Err(error) => {
                return Err(C2DesktopAttachFailure {
                    owner,
                    pidfd,
                    stream,
                    error,
                });
            }
        };
        let config = surface_client_config(&owner, assignment);

        // Surface construction is local and bounded; the C1 gate protects
        // admission, while later blocking I/O belongs to the surface worker
        // and is interrupted through its cancellation handle.
        let server = self.revalidation.with_live_session_effect(|| {
            SurfaceServer::new(stream, binding.clone(), config, assignment.ready)
        });
        let server = match server {
            Ok(Ok(server)) => server,
            Ok(Err(error)) => {
                return Err(C2DesktopAttachFailure {
                    owner,
                    pidfd,
                    stream: backup_stream,
                    error: C2DesktopAttachError::Surface(error),
                });
            }
            Err(_) => {
                return Err(C2DesktopAttachFailure {
                    owner,
                    pidfd,
                    stream: backup_stream,
                    error: C2DesktopAttachError::SessionRevoked,
                });
            }
        };

        let observer = if retain_observer {
            Some(backup_stream)
        } else {
            drop(backup_stream);
            None
        };
        Ok(C2DesktopApplicationSurface {
            issued: Arc::clone(&self.issued),
            revalidation: Arc::clone(&self.revalidation),
            owner,
            pidfd,
            binding,
            server,
            observer,
            application_owner_channel: None,
            application_owner_channel_control: None,
            application_channel_close: C2DesktopApplicationChannelCloseState::NotPresent,
            retired: false,
        })
    }

    /// Consume C3's private handoff once, bind any owner channel to the same
    /// C1 Session and exact child identity, and admit its endpoint to C2's
    /// surface lifecycle. The channel is never accepted as an independent raw
    /// stream.
    pub(super) fn attach_c3_application_handoff<H>(
        &self,
        handoff: H,
        max_width: u16,
        max_height: u16,
    ) -> Result<
        C2DesktopApplicationSurface<H::Owner, H::Pidfd>,
        C2DesktopHandoffAttachFailure<H::Owner, H::Pidfd>,
    >
    where
        H: C3DesktopApplicationHandoff,
    {
        let (owner, pidfd, surface_stream, owner_channel) = handoff.into_c2_parts();
        let owner_app_id = owner.app_id();
        let owner_channel = owner_channel.map(|channel| C2DesktopApplicationOwnerChannel {
            app_id: channel.app_id(),
            stream: channel.into_stream(),
        });

        if owner_channel
            .as_ref()
            .is_some_and(|channel| channel.app_id() != owner_app_id)
        {
            let close_state = close_application_owner_channel(owner_channel.as_ref(), None);
            let _ = surface_stream.shutdown(Shutdown::Both);
            return Err(C2DesktopHandoffAttachFailure {
                owner,
                pidfd,
                error: C2DesktopAttachError::ApplicationOwnerChannelAppIdMismatch,
                application_owner_channel: owner_channel,
                application_channel_close: close_state,
            });
        }

        let owner_channel_control = match owner_channel.as_ref() {
            Some(channel) => match channel.stream.try_clone() {
                Ok(control) => Some(control),
                Err(error) => {
                    let close_state = close_application_owner_channel(owner_channel.as_ref(), None);
                    let _ = surface_stream.shutdown(Shutdown::Both);
                    return Err(C2DesktopHandoffAttachFailure {
                        owner,
                        pidfd,
                        error: C2DesktopAttachError::ApplicationOwnerChannelClone(error),
                        application_owner_channel: owner_channel,
                        application_channel_close: close_state,
                    });
                }
            },
            None => None,
        };

        match self.attach_application_surface_inner(
            owner,
            pidfd,
            surface_stream,
            max_width,
            max_height,
            true,
        ) {
            Ok(mut surface) => {
                surface.application_channel_close = if owner_channel.is_some() {
                    C2DesktopApplicationChannelCloseState::Open
                } else {
                    C2DesktopApplicationChannelCloseState::NotPresent
                };
                surface.application_owner_channel = owner_channel;
                surface.application_owner_channel_control = owner_channel_control;
                Ok(surface)
            }
            Err(failure) => {
                let close_state = close_application_owner_channel(
                    owner_channel.as_ref(),
                    owner_channel_control.as_ref(),
                );
                let _ = failure.stream.shutdown(Shutdown::Both);
                Err(C2DesktopHandoffAttachFailure {
                    owner: failure.owner,
                    pidfd: failure.pidfd,
                    error: failure.error,
                    application_owner_channel: owner_channel,
                    application_channel_close: close_state,
                })
            }
        }
    }
}

#[cfg(nagi_dev_servo_media)]
fn surface_launch_lease_matches(
    app_id: AppId,
    launch_lease: Option<&SessionLeaseRevalidationHandle>,
    matches_desktop: impl FnOnce(&SessionLeaseRevalidationHandle) -> bool,
) -> bool {
    if app_id == DEVELOPMENT_SERVO_SURFACE_APP_ID {
        launch_lease.is_some_and(matches_desktop)
    } else {
        launch_lease.is_none()
    }
}

fn close_application_owner_channel(
    channel: Option<&C2DesktopApplicationOwnerChannel>,
    control: Option<&UnixStream>,
) -> C2DesktopApplicationChannelCloseState {
    let Some(channel) = channel else {
        return C2DesktopApplicationChannelCloseState::NotPresent;
    };
    if control.is_some_and(|control| control.shutdown(Shutdown::Both).is_ok())
        || channel.shutdown().is_ok()
    {
        C2DesktopApplicationChannelCloseState::Confirmed
    } else {
        C2DesktopApplicationChannelCloseState::Unknown
    }
}

/// Recoverable attach failure. The exact C3 owner, pidfd, and usable channel
/// are returned so Integration can run C3's exact cleanup instead of losing
/// the child token on a failed C2 admission.
pub(crate) struct C2DesktopAttachFailure<Owner, Pidfd> {
    pub(crate) owner: Owner,
    pub(crate) pidfd: Pidfd,
    pub(crate) stream: UnixStream,
    pub(crate) error: C2DesktopAttachError,
}

/// Recoverable failure while consuming a C3 handoff. C2 closes the admitted
/// owner endpoint before returning, but retains the typed endpoint and exact
/// owner/pidfd so Integration can continue exact cleanup even if shutdown is
/// uncertain.
pub(super) struct C2DesktopHandoffAttachFailure<Owner, Pidfd> {
    owner: Owner,
    pidfd: Pidfd,
    error: C2DesktopAttachError,
    application_owner_channel: Option<C2DesktopApplicationOwnerChannel>,
    application_channel_close: C2DesktopApplicationChannelCloseState,
}

impl<Owner, Pidfd> C2DesktopHandoffAttachFailure<Owner, Pidfd> {
    pub(super) fn c3_owner(&self) -> &Owner {
        &self.owner
    }

    pub(super) fn c3_pidfd(&self) -> &Pidfd {
        &self.pidfd
    }

    pub(super) fn error(&self) -> &C2DesktopAttachError {
        &self.error
    }

    pub(super) fn application_channel_close_state(&self) -> C2DesktopApplicationChannelCloseState {
        self.application_channel_close
    }

    pub(super) fn retry_application_channel_close(
        &mut self,
    ) -> C2DesktopApplicationChannelCloseState {
        self.application_channel_close =
            close_application_owner_channel(self.application_owner_channel.as_ref(), None);
        self.application_channel_close
    }

    pub(super) fn into_parts(
        self,
    ) -> (
        Owner,
        Pidfd,
        C2DesktopAttachError,
        Option<C2DesktopApplicationOwnerChannel>,
        C2DesktopApplicationChannelCloseState,
    ) {
        (
            self.owner,
            self.pidfd,
            self.error,
            self.application_owner_channel,
            self.application_channel_close,
        )
    }
}

fn surface_owner_binding<Owner, Pidfd>(
    c1_session_id: &str,
    owner: &Owner,
    pidfd: &Pidfd,
    assignment: DesktopSurfaceAssignment,
) -> Result<SurfaceOwnerBinding, C2DesktopAttachError>
where
    Owner: C3DesktopApplicationIdentity,
    Pidfd: C3DesktopApplicationPidfd,
{
    if owner.process_id() != pidfd.process_id() {
        return Err(C2DesktopAttachError::PidfdMismatch);
    }
    assignment
        .ready
        .encode_payload()
        .map_err(C2DesktopAttachError::InvalidAssignment)?;
    SurfaceOwnerBinding::new(
        c1_session_id,
        owner.process_id(),
        owner.process_generation().get(),
        assignment.ready.surface_id,
        assignment.ready.surface_generation,
    )
    .map_err(C2DesktopAttachError::InvalidBinding)
}

/// C2-only surface assignment. The app and C3 can receive the resulting
/// `SurfaceReady`, but only this Desktop owner allocates the route and epochs.
#[derive(Clone, Copy)]
struct DesktopSurfaceAssignment {
    ready: SurfaceReady,
}

struct SurfaceAssignmentAllocator;

impl SurfaceAssignmentAllocator {
    const fn new() -> Self {
        Self
    }

    fn issue(
        &self,
        max_width: u16,
        max_height: u16,
    ) -> Result<DesktopSurfaceAssignment, C2DesktopAttachError> {
        let surface_id =
            take_next_nonzero(&NEXT_SURFACE_ID).ok_or(C2DesktopAttachError::AssignmentExhausted)?;
        let surface_generation = take_next_nonzero(&NEXT_SURFACE_GENERATION)
            .ok_or(C2DesktopAttachError::AssignmentExhausted)?;
        let ready = SurfaceReady {
            surface_id: surface_id.get(),
            surface_generation: surface_generation.get(),
            max_width,
            max_height,
        };
        ready
            .encode_payload()
            .map_err(C2DesktopAttachError::InvalidAssignment)?;
        Ok(DesktopSurfaceAssignment { ready })
    }
}

fn surface_client_config<Owner: C3DesktopApplicationIdentity>(
    owner: &Owner,
    assignment: DesktopSurfaceAssignment,
) -> SurfaceClientConfig {
    SurfaceClientConfig {
        app_id: owner.app_id(),
        desktop_id: DESKTOP_SURFACE_APP_ID,
        correlation_id: assignment.ready.correlation_id(),
    }
}

fn take_next_nonzero(counter: &AtomicU64) -> Option<NonZeroU64> {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = current.checked_add(1)?;
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return NonZeroU64::new(current),
            Err(observed) => current = observed,
        }
    }
}

pub(crate) struct C2DesktopApplicationSurface<Owner, Pidfd> {
    issued: Arc<C1IssuedInteractiveSession>,
    revalidation: Arc<SessionLeaseRevalidationHandle>,
    owner: Owner,
    pidfd: Pidfd,
    binding: SurfaceOwnerBinding,
    server: SurfaceServer,
    observer: Option<UnixStream>,
    application_owner_channel: Option<C2DesktopApplicationOwnerChannel>,
    application_owner_channel_control: Option<UnixStream>,
    application_channel_close: C2DesktopApplicationChannelCloseState,
    retired: bool,
}

impl<Owner, Pidfd> C2DesktopApplicationSurface<Owner, Pidfd> {
    pub(crate) fn owner_binding(&self) -> &SurfaceOwnerBinding {
        &self.binding
    }

    pub(crate) fn c3_owner(&self) -> &Owner {
        &self.owner
    }

    pub(crate) fn c3_pidfd(&self) -> &Pidfd {
        &self.pidfd
    }

    /// Transfer the observer clone of the same admitted Surface FD3. It is
    /// available once so integration does not need a raw stream before C2
    /// verifies the C3 handoff.
    pub(super) fn take_surface_observer(&mut self) -> io::Result<UnixStream> {
        self.observer.take().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "surface observer already transferred",
            )
        })
    }

    pub(super) fn application_channel_close_state(&self) -> C2DesktopApplicationChannelCloseState {
        self.application_channel_close
    }

    /// Retry endpoint shutdown after exact child cleanup succeeded but its
    /// completion could not be confirmed on the first attempt.
    pub(super) fn retry_application_channel_close(
        &mut self,
    ) -> C2DesktopApplicationChannelCloseState {
        self.application_channel_close = close_application_owner_channel_control(
            self.application_owner_channel_control.as_ref(),
        );
        self.application_channel_close
    }

    pub(crate) fn server_mut(&mut self) -> &mut SurfaceServer {
        &mut self.server
    }

    pub(crate) fn initialize(&mut self) -> Result<SurfaceReady, C2DesktopInitializeError> {
        self.revalidation
            .with_live_session_effect(|| self.server.initialize())
            .map_err(|_| C2DesktopInitializeError::SessionRevoked)?
            .map_err(C2DesktopInitializeError::Surface)
    }

    /// Retire a surface whose server is still owned by Desktop, before any
    /// worker has taken it.
    pub(super) fn retire_before_worker<E>(
        &mut self,
        exact_reap: impl FnOnce(
            &Owner,
            &mut dyn FnMut() -> Result<(), E>,
        ) -> Result<Owner::ExactReapReceipt, E>,
        mut map_surface_error: impl FnMut(SurfaceServerError) -> E,
    ) -> Result<(), C2DesktopRetireError<E>>
    where
        Owner: C3DesktopApplicationIdentity,
    {
        if self.retired {
            return Err(C2DesktopRetireError::AlreadyRetired);
        }
        let result = finish_exact_surface_reap(
            &self.owner,
            &mut self.server,
            &self.binding,
            self.application_owner_channel_control.as_ref(),
            &mut self.application_channel_close,
            exact_reap,
            &mut map_surface_error,
        );
        result?;
        self.retired = true;
        if self.application_channel_close == C2DesktopApplicationChannelCloseState::Unknown {
            return Err(C2DesktopRetireError::ApplicationChannelCloseUnconfirmed);
        }
        Ok(())
    }

    /// Move the blocking endpoint into its per-child worker while retaining
    /// C1/C3 ownership and cancellation with the Desktop caller.
    pub(crate) fn into_io_worker_parts(
        self,
    ) -> Result<(SurfaceServer, C2DesktopSurfaceReaper<Owner, Pidfd>), (Self, SurfaceServerError)>
    {
        if self.application_owner_channel.is_some() {
            return Err((
                self,
                SurfaceServerError::Io(io::Error::other(
                    "application owner channel requires the bound worker handoff",
                )),
            ));
        }
        let (server, owner_channel, reaper) = match self.into_io_worker_parts_with_owner_channel() {
            Ok(parts) => parts,
            Err(error) => return Err(error),
        };
        debug_assert!(owner_channel.is_none());
        Ok((server, reaper))
    }

    /// One-shot transfer for integrations that may have an app-owner channel
    /// in the same C3 handoff. The C2 reaper retains the control clone until
    /// exact-child retirement.
    pub(super) fn into_io_worker_parts_with_owner_channel(
        self,
    ) -> Result<
        (
            SurfaceServer,
            Option<C2DesktopApplicationOwnerChannel>,
            C2DesktopSurfaceReaper<Owner, Pidfd>,
        ),
        (Self, SurfaceServerError),
    > {
        if self.retired {
            return Err((
                self,
                SurfaceServerError::Io(io::Error::other(
                    "retired application surface cannot be transferred to a worker",
                )),
            ));
        }
        let cancel = match self.server.io_cancel_handle() {
            Ok(cancel) => cancel,
            Err(error) => return Err((self, error)),
        };
        let Self {
            issued,
            revalidation,
            owner,
            pidfd,
            binding,
            server,
            observer: _,
            application_owner_channel,
            application_owner_channel_control,
            application_channel_close,
            retired: _,
        } = self;
        Ok((
            server,
            application_owner_channel,
            C2DesktopSurfaceReaper {
                issued,
                revalidation,
                owner,
                pidfd,
                binding,
                cancel,
                application_owner_channel_control,
                application_channel_close,
                cancellation_confirmed: false,
                retired: false,
            },
        ))
    }
}

#[derive(Debug)]
pub(crate) enum C2DesktopInitializeError {
    SessionRevoked,
    Surface(SurfaceServerError),
}

pub(crate) struct C2DesktopSurfaceReaper<Owner, Pidfd> {
    // Keep the C1 Session and C3 pidfd alive through exact cleanup.
    issued: Arc<C1IssuedInteractiveSession>,
    revalidation: Arc<SessionLeaseRevalidationHandle>,
    owner: Owner,
    pidfd: Pidfd,
    binding: SurfaceOwnerBinding,
    cancel: SurfaceServerIoCancelHandle,
    application_owner_channel_control: Option<UnixStream>,
    application_channel_close: C2DesktopApplicationChannelCloseState,
    cancellation_confirmed: bool,
    retired: bool,
}

impl<Owner, Pidfd> C2DesktopSurfaceReaper<Owner, Pidfd> {
    pub(crate) fn cancel_pending_io(&mut self) -> io::Result<()> {
        let result = self.cancel.cancel_pending_io();
        self.cancellation_confirmed = result.is_ok();
        result
    }

    pub(crate) fn c1_session(&self) -> &C1IssuedInteractiveSession {
        &self.issued
    }

    pub(crate) fn c1_session_is_live(&self) -> Result<(), C2DesktopSessionError> {
        self.revalidation
            .check_live()
            .map_err(|_| C2DesktopSessionError::SessionRevoked)
    }

    pub(crate) fn c3_owner(&self) -> &Owner {
        &self.owner
    }

    pub(crate) fn c3_pidfd(&self) -> &Pidfd {
        &self.pidfd
    }

    pub(super) fn application_channel_close_state(&self) -> C2DesktopApplicationChannelCloseState {
        self.application_channel_close
    }

    /// Retry endpoint shutdown after exact reap and worker drain. This does
    /// not repeat the already-confirmed reap.
    pub(super) fn retry_application_channel_close(
        &mut self,
    ) -> C2DesktopApplicationChannelCloseState {
        self.application_channel_close = close_application_owner_channel_control(
            self.application_owner_channel_control.as_ref(),
        );
        self.application_channel_close
    }

    /// Call only after the worker has returned its `SurfaceServer`. C3's
    /// exact-reap callback must invoke `revoke_surface` before terminating or
    /// reaping its retained exact child, then return C3's typed receipt. C2
    /// compares that receipt with the retained owner before retiring pixels.
    /// Errors or a mismatch preserve this owner and server for fail-closed
    /// reconciliation/retry.
    pub(crate) fn retire_after_worker<E>(
        &mut self,
        server: &mut SurfaceServer,
        exact_reap: impl FnOnce(
            &Owner,
            &mut dyn FnMut() -> Result<(), E>,
        ) -> Result<Owner::ExactReapReceipt, E>,
        mut map_surface_error: impl FnMut(SurfaceServerError) -> E,
    ) -> Result<(), C2DesktopRetireError<E>>
    where
        Owner: C3DesktopApplicationIdentity,
    {
        if self.retired {
            return Err(C2DesktopRetireError::AlreadyRetired);
        }
        if !self.cancellation_confirmed {
            return Err(C2DesktopRetireError::CancellationNotConfirmed);
        }
        finish_exact_surface_reap(
            &self.owner,
            server,
            &self.binding,
            self.application_owner_channel_control.as_ref(),
            &mut self.application_channel_close,
            exact_reap,
            &mut map_surface_error,
        )?;
        self.retired = true;
        if self.application_channel_close == C2DesktopApplicationChannelCloseState::Unknown {
            return Err(C2DesktopRetireError::ApplicationChannelCloseUnconfirmed);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) enum C2DesktopRetireError<E> {
    AlreadyRetired,
    CancellationNotConfirmed,
    ApplicationChannelCloseUnconfirmed,
    SurfaceOwnerMismatch,
    ExactReap(E),
    ReceiptMismatch,
    Surface(SurfaceServerError),
}

fn finish_exact_surface_reap<Owner, E>(
    owner: &Owner,
    server: &mut SurfaceServer,
    binding: &SurfaceOwnerBinding,
    application_owner_channel_control: Option<&UnixStream>,
    application_channel_close: &mut C2DesktopApplicationChannelCloseState,
    exact_reap: impl FnOnce(
        &Owner,
        &mut dyn FnMut() -> Result<(), E>,
    ) -> Result<Owner::ExactReapReceipt, E>,
    map_surface_error: &mut impl FnMut(SurfaceServerError) -> E,
) -> Result<(), C2DesktopRetireError<E>>
where
    Owner: C3DesktopApplicationIdentity,
{
    if !server.matches_owner_binding(binding)
        || owner.process_id() != binding.process_id()
        || owner.process_generation().get() != binding.c3_process_generation()
    {
        return Err(C2DesktopRetireError::SurfaceOwnerMismatch);
    }
    *application_channel_close =
        close_application_owner_channel_control(application_owner_channel_control);
    let mut revoke_surface = || server.revoke().map_err(&mut *map_surface_error);
    let receipt =
        exact_reap(owner, &mut revoke_surface).map_err(C2DesktopRetireError::ExactReap)?;
    if receipt.process_id() != owner.process_id()
        || receipt.process_generation() != owner.process_generation()
        || receipt.launch_record() != owner.launch_record()
    {
        return Err(C2DesktopRetireError::ReceiptMismatch);
    }
    server
        .confirm_exact_reap(binding)
        .map_err(C2DesktopRetireError::Surface)
}

fn close_application_owner_channel_control(
    control: Option<&UnixStream>,
) -> C2DesktopApplicationChannelCloseState {
    let Some(control) = control else {
        return C2DesktopApplicationChannelCloseState::NotPresent;
    };
    if control.shutdown(Shutdown::Both).is_ok() {
        C2DesktopApplicationChannelCloseState::Confirmed
    } else {
        C2DesktopApplicationChannelCloseState::Unknown
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::num::NonZeroU64;
    use std::os::unix::net::UnixStream;

    use nagi_sdk::{app_contract::CorrelationId, AppId};

    use super::*;
    use nagi_desktop_surface_contract::SurfaceLeaseState;

    struct TestChild {
        process_id: u32,
        generation: NonZeroU64,
        launch_record: u32,
    }

    #[derive(Clone, Copy)]
    struct TestReceipt {
        process_id: u32,
        generation: NonZeroU64,
        launch_record: u32,
    }

    impl C3DesktopApplicationIdentity for TestChild {
        type LaunchRecord = u32;
        type ExactReapReceipt = TestReceipt;

        fn process_id(&self) -> u32 {
            self.process_id
        }

        fn process_generation(&self) -> NonZeroU64 {
            self.generation
        }

        fn app_id(&self) -> AppId {
            AppId::from_identifier(b"org.nagi.notes")
        }

        fn launch_record(&self) -> &Self::LaunchRecord {
            &self.launch_record
        }

        #[cfg(nagi_dev_servo_media)]
        fn development_servo_session(&self) -> Option<&SessionLeaseRevalidationHandle> {
            None
        }
    }

    impl C3DesktopExactReapReceipt<u32> for TestReceipt {
        fn process_id(&self) -> u32 {
            self.process_id
        }

        fn process_generation(&self) -> NonZeroU64 {
            self.generation
        }

        fn launch_record(&self) -> &u32 {
            &self.launch_record
        }
    }

    fn test_child() -> TestChild {
        TestChild {
            process_id: 41,
            generation: NonZeroU64::new(9).unwrap(),
            launch_record: 17,
        }
    }

    fn receipt_for(child: &TestChild) -> TestReceipt {
        TestReceipt {
            process_id: child.process_id,
            generation: child.generation,
            launch_record: child.launch_record,
        }
    }

    struct TestPidfd(u32);

    impl C3DesktopApplicationPidfd for TestPidfd {
        fn process_id(&self) -> u32 {
            self.0
        }
    }

    fn assignment() -> SurfaceReady {
        SurfaceReady {
            surface_id: 3,
            surface_generation: 5,
            max_width: 32,
            max_height: 24,
        }
    }

    fn test_server() -> (SurfaceServer, SurfaceOwnerBinding) {
        let binding = SurfaceOwnerBinding::new("c1-session-private-test", 41, 9, 3, 5).unwrap();
        let (desktop, _app) = UnixStream::pair().unwrap();
        let config = SurfaceClientConfig {
            app_id: AppId::from_identifier(b"org.nagi.notes"),
            desktop_id: AppId::from_identifier(b"org.nagi.desktop"),
            correlation_id: CorrelationId([4; 16]),
        };
        let server = SurfaceServer::new(desktop, binding.clone(), config, assignment()).unwrap();
        (server, binding)
    }

    #[cfg(nagi_dev_servo_media)]
    #[test]
    fn only_development_servo_requires_a_launch_lease_at_surface_attachment() {
        assert!(!surface_launch_lease_matches(
            DEVELOPMENT_SERVO_SURFACE_APP_ID,
            None,
            |_| panic!("an absent lease cannot be checked")
        ));
        assert!(surface_launch_lease_matches(
            AppId::from_identifier(b"org.nagi.test.surface"),
            None,
            |_| panic!("a regular surface has no development lease")
        ));
    }

    #[test]
    fn c1_session_and_exact_c3_identity_bind_the_assigned_surface() {
        let child = test_child();
        let pidfd = TestPidfd(41);
        let binding = surface_owner_binding(
            "c1-session-private-test",
            &child,
            &pidfd,
            DesktopSurfaceAssignment {
                ready: assignment(),
            },
        )
        .unwrap();
        assert_eq!(binding.session_id(), "c1-session-private-test");
        assert_eq!(binding.process_id(), 41);
        assert_eq!(binding.c3_process_generation(), 9);
        assert_eq!(binding.surface_id(), 3);
        assert_eq!(binding.surface_generation(), 5);
        assert!(!format!("{binding:?}").contains("c1-session-private-test"));
    }

    #[test]
    fn mismatched_c3_pidfd_is_rejected_before_server_creation() {
        let child = test_child();
        let error = surface_owner_binding(
            "c1-session-private-test",
            &child,
            &TestPidfd(42),
            DesktopSurfaceAssignment {
                ready: assignment(),
            },
        )
        .unwrap_err();
        assert!(matches!(error, C2DesktopAttachError::PidfdMismatch));
    }

    #[test]
    fn desktop_assignment_allocator_never_reuses_surface_or_generation() {
        let first = SurfaceAssignmentAllocator::new()
            .issue(32, 24)
            .unwrap()
            .ready;
        let second = SurfaceAssignmentAllocator::new()
            .issue(32, 24)
            .unwrap()
            .ready;
        assert_ne!(first.surface_id, second.surface_id);
        assert_ne!(first.surface_generation, second.surface_generation);
    }

    #[test]
    fn surface_client_route_uses_c3_package_identity_and_desktop_owned_correlation() {
        let child = test_child();
        let ready = SurfaceAssignmentAllocator::new().issue(32, 24).unwrap();
        let config = surface_client_config(&child, ready);
        let mut expected_correlation = [0; 16];
        expected_correlation[..8].copy_from_slice(&ready.ready.surface_id.to_be_bytes());
        expected_correlation[8..].copy_from_slice(&ready.ready.surface_generation.to_be_bytes());
        assert_eq!(config.app_id, AppId::from_identifier(b"org.nagi.notes"));
        assert_eq!(
            config.desktop_id,
            AppId::from_identifier(b"org.nagi.desktop")
        );
        assert_eq!(config.correlation_id.0, expected_correlation);
    }

    #[test]
    fn exact_surface_reap_revokes_before_retiring_pixels() {
        let (mut server, binding) = test_server();
        let owner = test_child();
        let (owner_channel_control, mut app_channel) = UnixStream::pair().unwrap();
        app_channel.set_nonblocking(true).unwrap();
        let mut application_channel_close = C2DesktopApplicationChannelCloseState::Open;
        let mut revoke_called = false;
        let mut c3_reaped = false;
        let result = finish_exact_surface_reap(
            &owner,
            &mut server,
            &binding,
            Some(&owner_channel_control),
            &mut application_channel_close,
            |owner, revoke_surface| {
                let mut byte = [0; 1];
                assert_eq!(app_channel.read(&mut byte).unwrap(), 0);
                revoke_surface().unwrap();
                revoke_called = true;
                c3_reaped = true;
                Ok::<_, ()>(receipt_for(owner))
            },
            &mut |_| (),
        );
        assert!(result.is_ok());
        assert_eq!(
            application_channel_close,
            C2DesktopApplicationChannelCloseState::Confirmed
        );
        assert!(revoke_called && c3_reaped);
        assert_eq!(server.state(), SurfaceLeaseState::Retired);
    }

    #[test]
    fn mismatched_surface_or_c3_owner_is_rejected_before_exact_reap() {
        let expected = SurfaceOwnerBinding::new("c1-session-private-test", 41, 9, 3, 5).unwrap();
        let returned = SurfaceOwnerBinding::new("another-session", 41, 9, 3, 5).unwrap();
        let (desktop, _app) = UnixStream::pair().unwrap();
        let config = SurfaceClientConfig {
            app_id: AppId::from_identifier(b"org.nagi.notes"),
            desktop_id: AppId::from_identifier(b"org.nagi.desktop"),
            correlation_id: CorrelationId([4; 16]),
        };
        let mut server = SurfaceServer::new(desktop, returned, config, assignment()).unwrap();
        let owner = test_child();
        let mut c3_reaped = false;
        let mut application_channel_close = C2DesktopApplicationChannelCloseState::NotPresent;

        let result = finish_exact_surface_reap(
            &owner,
            &mut server,
            &expected,
            None,
            &mut application_channel_close,
            |owner, _revoke_surface| {
                c3_reaped = true;
                Ok::<_, ()>(receipt_for(owner))
            },
            &mut |_| (),
        );

        assert!(matches!(
            result,
            Err(C2DesktopRetireError::SurfaceOwnerMismatch)
        ));
        assert!(!c3_reaped);
        assert_eq!(server.state(), SurfaceLeaseState::Active);

        let (mut server, matching_binding) = test_server();
        let mut foreign_owner = test_child();
        foreign_owner.process_id += 1;
        let result = finish_exact_surface_reap(
            &foreign_owner,
            &mut server,
            &matching_binding,
            None,
            &mut application_channel_close,
            |owner, _revoke_surface| {
                c3_reaped = true;
                Ok::<_, ()>(receipt_for(owner))
            },
            &mut |_| (),
        );
        assert!(matches!(
            result,
            Err(C2DesktopRetireError::SurfaceOwnerMismatch)
        ));
        assert!(!c3_reaped);
        assert_eq!(server.state(), SurfaceLeaseState::Active);
    }

    #[test]
    fn failed_exact_reap_keeps_revoked_surface_unretired() {
        let (mut server, binding) = test_server();
        let owner = test_child();
        let mut application_channel_close = C2DesktopApplicationChannelCloseState::NotPresent;
        let result = finish_exact_surface_reap(
            &owner,
            &mut server,
            &binding,
            None,
            &mut application_channel_close,
            |_, revoke_surface| {
                revoke_surface().unwrap();
                Err::<TestReceipt, _>("exact child reap uncertain")
            },
            &mut |_| "surface error",
        );
        assert!(matches!(
            result,
            Err(C2DesktopRetireError::ExactReap(
                "exact child reap uncertain"
            ))
        ));
        assert_eq!(server.state(), SurfaceLeaseState::RevokedAwaitingExactReap);

        let retried = finish_exact_surface_reap(
            &owner,
            &mut server,
            &binding,
            None,
            &mut application_channel_close,
            |owner, revoke_surface| {
                revoke_surface().unwrap();
                Ok::<_, &str>(receipt_for(owner))
            },
            &mut |_| "surface error",
        );
        assert!(retried.is_ok());
        assert_eq!(server.state(), SurfaceLeaseState::Retired);
    }

    #[test]
    fn c3_success_without_surface_revoke_cannot_retire_the_lease() {
        let (mut server, binding) = test_server();
        let owner = test_child();
        let mut application_channel_close = C2DesktopApplicationChannelCloseState::NotPresent;
        let result = finish_exact_surface_reap(
            &owner,
            &mut server,
            &binding,
            None,
            &mut application_channel_close,
            |owner, _revoke_surface| Ok::<_, ()>(receipt_for(owner)),
            &mut |_| (),
        );
        assert!(matches!(result, Err(C2DesktopRetireError::Surface(_))));
        assert_eq!(server.state(), SurfaceLeaseState::Active);
    }

    #[test]
    fn mismatched_c3_receipt_cannot_retire_the_surface() {
        let owner = test_child();
        let exact = receipt_for(&owner);
        let mut mismatched_pid = exact;
        mismatched_pid.process_id += 1;
        let mut mismatched_generation = exact;
        mismatched_generation.generation = NonZeroU64::new(10).unwrap();
        let mut mismatched_record = exact;
        mismatched_record.launch_record += 1;

        for receipt in [mismatched_pid, mismatched_generation, mismatched_record] {
            let (mut server, binding) = test_server();
            let mut application_channel_close = C2DesktopApplicationChannelCloseState::NotPresent;
            let result = finish_exact_surface_reap(
                &owner,
                &mut server,
                &binding,
                None,
                &mut application_channel_close,
                |_, revoke_surface| {
                    revoke_surface().unwrap();
                    Ok::<_, ()>(receipt)
                },
                &mut |_| (),
            );
            assert!(matches!(result, Err(C2DesktopRetireError::ReceiptMismatch)));
            assert_eq!(server.state(), SurfaceLeaseState::RevokedAwaitingExactReap);
        }
    }
}
