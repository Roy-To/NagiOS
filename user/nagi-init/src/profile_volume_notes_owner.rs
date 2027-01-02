//! Startup-side wrapper for the shared opaque Notes attachment contract.
//!
//! PID 1 retains the selected Data root and invokes the Volume Manager
//! producer after C1 attaches the authenticated interactive Session.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use crate::VerifiedDataRoot;
use nagi_linux_account_verifier::LinuxAccountVerifier;
use rustix::fs::{openat2, Mode, OFlags, ResolveFlags};
use sha2::{Digest, Sha256};

#[cfg(linux_task24_initial_login_runtime)]
use nagi_identity_session::{
    C1AuthenticatedInteractiveCaller, CallerContextId, PrincipalId, ProfileId,
    ProfileRootAuthorizer, ResolvedIdentity, SessionId, SessionKind, StorageRootFailure,
    TrustedCallerContext, UserId,
};

pub(crate) use nagi_profile_volume_notes_owner::{
    ProfileVolumeNotesBundle, ProfileVolumeNotesOwnerError, ProfileVolumeNotesOwnerStatus,
    CALENDAR_APP_GID, CALENDAR_APP_UID, NOTES_APP_GID, NOTES_APP_UID, SETTINGS_APP_GID,
    SETTINGS_APP_UID, TERMINAL_APP_GID, TERMINAL_APP_UID, USER_FILES_APP_GID, USER_FILES_APP_UID,
};

#[cfg(linux_task24_initial_login_runtime)]
use nagi_profile_volume_notes_owner::{
    AppStorageKind, NotesObject, ProfileVolumeAppProcessRoot, ProfileVolumeNotesAppProcessRoot,
    CALENDAR_APP_ID, SETTINGS_APP_ID, TERMINAL_APP_ID,
};

/// Data root selected by the trusted volume owner. Opening a directory
/// through this root proves containment on the same mount. Profile
/// authorization and Notes ObjectId reservation are supplied separately.
pub(crate) struct SelectedDataRoot {
    directory: File,
}

impl SelectedDataRoot {
    pub(crate) fn from_selected_volume(directory: File) -> io::Result<Self> {
        Self::from_owner(directory, 0)
    }

    fn from_owner(directory: File, expected_uid: u32) -> io::Result<Self> {
        let metadata = directory.metadata()?;
        if !metadata.is_dir() || metadata.uid() != expected_uid || metadata.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "selected Data root is not an owner-controlled directory",
            ));
        }
        Ok(Self { directory })
    }

    pub(crate) fn as_fd(&self) -> BorrowedFd<'_> {
        self.directory.as_fd()
    }

    pub(crate) fn sync_all(&self) -> io::Result<()> {
        self.directory.sync_all()
    }

    /// Build the verifier once from the selected Data volume's protected
    /// account directory. A and C1 must retain this same verifier instance.
    pub(crate) fn prepare_account_verifier(
        &self,
        account_directory: &Path,
    ) -> io::Result<LinuxAccountVerifier> {
        LinuxAccountVerifier::from_protected_directory(
            self.retain_profile_directory(account_directory)?,
        )
        .map_err(|error| io::Error::other(format!("account directory rejected: {error:?}")))
    }

    /// Retain the owner-selected profile directory descriptor. NO_XDEV
    /// forbids a distinct filesystem or bind mount below the Data root.
    pub(crate) fn retain_profile_directory(&self, relative: &Path) -> io::Result<File> {
        if relative.as_os_str().is_empty()
            || !relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a relative Data directory below the selected root",
            ));
        }
        Ok(File::from(openat2(
            &self.directory,
            relative,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )?))
    }

    pub(crate) fn retain_identity_snapshot_directory(&self, relative: &Path) -> io::Result<File> {
        let directory = self.retain_profile_directory(relative)?;
        let metadata = directory.metadata()?;
        if metadata.uid() != 0 || metadata.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "identity snapshot directory is not private to the boot owner",
            ));
        }
        Ok(directory)
    }
}

/// Development device identity from the observed block-device serial and the
/// ext4 UUID accepted by the signed development selection. This is not a
/// product Nagi Volume ID and grants no access.
#[cfg(not(nagi_release_build))]
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DevelopmentBootVolumeIdentity {
    mount_id: u64,
    notes_app_root_data_identity_sha256: [u8; 32],
}

#[cfg(not(nagi_release_build))]
impl DevelopmentBootVolumeIdentity {
    pub(crate) fn new(device_serial: String, filesystem_uuid: String, mount_id: u64) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(b"nagi-notes-app-root-selected-data-v1\0");
        hasher.update((device_serial.len() as u64).to_le_bytes());
        hasher.update(device_serial.as_bytes());
        hasher.update((filesystem_uuid.len() as u64).to_le_bytes());
        hasher.update(filesystem_uuid.as_bytes());
        Self {
            mount_id,
            notes_app_root_data_identity_sha256: hasher.finalize().into(),
        }
    }

    fn notes_app_root_data_identity_sha256(&self) -> &[u8; 32] {
        &self.notes_app_root_data_identity_sha256
    }
}

fn release_data_notes_root_identity_sha256(filesystem_uuid: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"nagi-notes-app-root-selected-release-data-v1\0");
    hasher.update((filesystem_uuid.len() as u64).to_le_bytes());
    hasher.update(filesystem_uuid.as_bytes());
    hasher.finalize().into()
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ReleaseDataMountIdentity {
    filesystem_uuid: String,
    device_rdev: u64,
    device_major: u32,
    device_minor: u32,
    mount_id: u64,
    accounts_path: String,
    snapshots_path: String,
}

#[derive(Clone)]
enum BootVolumeIdentityKind {
    #[cfg(not(nagi_release_build))]
    Development(DevelopmentBootVolumeIdentity),
    ReleaseData(ReleaseDataMountIdentity),
}

/// Boot-local identity carried with the selected root FD. This is mount
/// provenance only; it does not authorize a C1 Session or profile.
#[derive(Clone)]
pub(crate) struct BootVolumeIdentity {
    pub(crate) mount_id: u64,
    notes_app_root_data_identity_sha256: [u8; 32],
    kind: BootVolumeIdentityKind,
}

impl BootVolumeIdentity {
    #[cfg(not(nagi_release_build))]
    fn from_development(identity: DevelopmentBootVolumeIdentity) -> Self {
        let notes_app_root_data_identity_sha256 = *identity.notes_app_root_data_identity_sha256();
        Self {
            mount_id: identity.mount_id,
            notes_app_root_data_identity_sha256,
            kind: BootVolumeIdentityKind::Development(identity),
        }
    }

    fn from_release_data(identity: ReleaseDataMountIdentity) -> Self {
        // The verified filesystem UUID is stable across boots. Device numbers
        // and mount IDs are checked for the live mount but must not alter the
        // durable Notes app-root identity.
        let notes_app_root_data_identity_sha256 =
            release_data_notes_root_identity_sha256(&identity.filesystem_uuid);
        Self {
            mount_id: identity.mount_id,
            notes_app_root_data_identity_sha256,
            kind: BootVolumeIdentityKind::ReleaseData(identity),
        }
    }

    fn notes_app_root_data_identity_sha256(&self) -> &[u8; 32] {
        &self.notes_app_root_data_identity_sha256
    }

    fn release_data(&self) -> Option<&ReleaseDataMountIdentity> {
        match &self.kind {
            #[cfg(not(nagi_release_build))]
            BootVolumeIdentityKind::Development(_) => None,
            BootVolumeIdentityKind::ReleaseData(identity) => Some(identity),
        }
    }

    #[cfg(not(nagi_release_build))]
    fn is_development(&self) -> bool {
        matches!(&self.kind, BootVolumeIdentityKind::Development(_))
    }
}

/// Typed, retained directory input for the private Profile Notes owner.
///
/// Construction is crate-private. Holding this FD does not authenticate a
/// Profile, establish a same-volume Notes ObjectId reservation, or issue a
/// Verified attachment.
pub(crate) struct BootVolumeInput {
    directory: File,
    identity: BootVolumeIdentity,
}

#[cfg(linux_task24_initial_login_runtime)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct C1SessionBinding<'a> {
    session_id: &'a SessionId,
    principal_id: &'a PrincipalId,
    caller_context_id: &'a CallerContextId,
    profile_id: &'a ProfileId,
    user_id: Option<UserId>,
    kind: SessionKind,
}

#[cfg(linux_task24_initial_login_runtime)]
fn same_c1_session_binding(left: C1SessionBinding<'_>, right: C1SessionBinding<'_>) -> bool {
    left == right
}

#[cfg(linux_task24_initial_login_runtime)]
fn validate_c1_revalidation_binding(
    caller: &C1AuthenticatedInteractiveCaller,
    identity: &ResolvedIdentity,
    revalidation: &nagi_identity_session::SessionLeaseRevalidationHandle,
) -> Result<(), ProfileVolumeNotesOwnerError> {
    if caller.principal_id() != identity.principal_id()
        || caller.context_id() != identity.caller_context_id()
    {
        return Err(ProfileVolumeNotesOwnerError::CallerMismatch);
    }
    let identity_binding = C1SessionBinding {
        session_id: identity.session_id(),
        principal_id: identity.principal_id(),
        caller_context_id: identity.caller_context_id(),
        profile_id: identity.profile_id(),
        user_id: identity.user_id(),
        kind: identity.kind(),
    };
    let revalidation_binding = C1SessionBinding {
        session_id: revalidation.session_id(),
        principal_id: revalidation.principal_id(),
        caller_context_id: revalidation.caller_context_id(),
        profile_id: revalidation.profile_id(),
        user_id: revalidation.user_id(),
        kind: revalidation.kind(),
    };
    if !same_c1_session_binding(identity_binding, revalidation_binding)
        || caller.principal_id() != revalidation.principal_id()
        || caller.context_id() != revalidation.caller_context_id()
    {
        return Err(ProfileVolumeNotesOwnerError::CallerMismatch);
    }
    Ok(())
}

impl BootVolumeInput {
    #[cfg(not(nagi_release_build))]
    pub(crate) fn from_development_data_mount(
        directory: File,
        identity: DevelopmentBootVolumeIdentity,
    ) -> Self {
        Self {
            directory,
            identity: BootVolumeIdentity::from_development(identity),
        }
    }

    pub(crate) fn from_verified_data_root(root: VerifiedDataRoot) -> Self {
        let (
            directory,
            filesystem_uuid,
            device_rdev,
            device_major,
            device_minor,
            mount_id,
            accounts_path,
            snapshots_path,
        ) = root.into_parts();
        Self {
            directory,
            identity: BootVolumeIdentity::from_release_data(ReleaseDataMountIdentity {
                filesystem_uuid,
                device_rdev,
                device_major,
                device_minor,
                mount_id,
                accounts_path,
                snapshots_path,
            }),
        }
    }

    pub(crate) fn verified_identity_paths(&self) -> io::Result<(&Path, &Path)> {
        let identity = self.identity.release_data().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "verified release Data selection is unavailable",
            )
        })?;
        Ok((
            Path::new(&identity.accounts_path),
            Path::new(&identity.snapshots_path),
        ))
    }

    pub(crate) fn verified_filesystem_uuid(&self) -> io::Result<&str> {
        self.identity
            .release_data()
            .map(|identity| identity.filesystem_uuid.as_str())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "verified release Data selection is unavailable",
                )
            })
    }

    /// Open C1's account verifier and snapshot directory only at paths from
    /// the same release selection that established this root FD.
    pub(crate) fn verified_identity_inputs(&self) -> io::Result<(File, LinuxAccountVerifier)> {
        let (accounts, snapshots) = self.verified_identity_paths()?;
        self.identity_inputs(accounts, snapshots)
    }

    /// Release boot always uses paths bound to the verified Data selection.
    /// Development callers may supply their existing fixed fixture paths.
    pub(crate) fn identity_inputs_for_boot(
        &self,
        accounts: &Path,
        snapshots: &Path,
    ) -> io::Result<(File, LinuxAccountVerifier)> {
        let (accounts, snapshots) = self.identity_paths_for_boot(accounts, snapshots)?;
        self.identity_inputs(accounts, snapshots)
    }

    fn identity_paths_for_boot<'a>(
        &'a self,
        accounts: &'a Path,
        snapshots: &'a Path,
    ) -> io::Result<(&'a Path, &'a Path)> {
        if self.identity.release_data().is_some() {
            self.verified_identity_paths()
        } else {
            Ok((accounts, snapshots))
        }
    }

    /// Retain the volume already selected by the mount owner for boot-time
    /// identity inputs. The mount owner still controls its lifetime.
    pub(crate) fn selected_data_root(&self) -> io::Result<SelectedDataRoot> {
        SelectedDataRoot::from_selected_volume(self.directory.try_clone()?)
    }

    #[cfg(linux_task24_initial_login_runtime)]
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            directory: self.directory.try_clone()?,
            identity: self.identity.clone(),
        })
    }

    fn identity_inputs(
        &self,
        accounts: &Path,
        snapshots: &Path,
    ) -> io::Result<(File, LinuxAccountVerifier)> {
        let root = self.selected_data_root()?;
        let verifier = root.prepare_account_verifier(accounts).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("protected account directory: {error}"),
            )
        })?;
        let directory = root
            .retain_identity_snapshot_directory(snapshots)
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("protected identity snapshot directory: {error}"),
                )
            })?;
        Ok((directory, verifier))
    }
}

/// Issued together from the verified Notes attachment and the exact
/// interactive Session. The factory's bundle and C1 guard enforce liveness
/// and descriptor ownership during each operation.
#[cfg(linux_task24_initial_login_runtime)]
pub(crate) struct AuthorizedNotesAttachment {
    #[cfg(not(nagi_release_build))]
    pub(crate) bundle: ProfileVolumeNotesBundle,
    #[cfg(nagi_release_build)]
    bundle: ProfileVolumeNotesBundle,
    #[cfg(not(nagi_release_build))]
    pub(crate) authorizer: NotesProfileRootAuthorizer,
    #[cfg(nagi_release_build)]
    authorizer: NotesProfileRootAuthorizer,
    snapshot_storage: std::sync::Mutex<ProfileSnapshotStorage>,
    revalidation: std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
}

#[cfg(linux_task24_initial_login_runtime)]
impl AuthorizedNotesAttachment {
    pub(crate) fn notes_object_id(&self) -> nagi_model::ObjectId {
        self.bundle.notes_object_id()
    }

    /// Retain the exact C1 Session revalidation authority for one Notes child.
    /// The child receives only the broker channel; this guard stays in PID 1
    /// until exact reap and is checked before each broker operation.
    pub(crate) fn broker_session_guard(&self) -> AuthorizedAppStorageSessionGuard {
        AuthorizedAppStorageSessionGuard {
            revalidation: Some(std::sync::Arc::clone(&self.revalidation)),
            #[cfg(test)]
            allow_unbound_for_test: false,
        }
    }

    /// Run one bounded Notes object operation under the exact C1 Session and
    /// the Volume Manager attachment lifecycle. No FD or NotesObject escapes.
    pub(crate) fn with_notes_object<R>(
        &self,
        io_budget: std::time::Duration,
        operation: impl for<'owner> FnOnce(NotesObject<'owner>) -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError> {
        self.revalidation
            .with_live_session_effect(|| self.bundle.with_notes_object(io_budget, operation))
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?
    }

    /// Run one read or conditional replacement on the single owner-reserved
    /// Notes ObjectId. The fixed-object SnapshotStorage view supports only
    /// read and compare-and-replace; each request enters this exact C1 Session
    /// effect and the matching Volume Manager attachment lifecycle.
    pub(crate) fn with_notes_snapshot_storage<R>(
        &self,
        operation: impl FnOnce(
            nagi_model::ObjectId,
            &mut dyn SnapshotStorage<Error = SingleObjectSnapshotStorageError<SnapshotStorageError>>,
        ) -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError> {
        self.revalidation
            .with_live_session_effect(|| {
                let mut storage = self
                    .snapshot_storage
                    .lock()
                    .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
                storage.with_active_snapshot(operation)
            })
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?
    }
}

#[cfg(linux_task24_initial_login_runtime)]
pub(crate) struct NotesProfileRootAuthorizer {
    session: SessionId,
    caller: CallerContextId,
    principal: PrincipalId,
    profile: ProfileId,
    user: UserId,
}

#[cfg(linux_task24_initial_login_runtime)]
impl ProfileRootAuthorizer for NotesProfileRootAuthorizer {
    fn authorize_profile_root(
        &mut self,
        caller: &dyn TrustedCallerContext,
        identity: &ResolvedIdentity,
        requested_profile: &ProfileId,
    ) -> Result<(), StorageRootFailure> {
        if caller.principal_id() != &self.principal
            || caller.context_id() != &self.caller
            || identity.principal_id() != &self.principal
            || identity.caller_context_id() != &self.caller
        {
            return Err(StorageRootFailure::CallerMismatch);
        }
        if requested_profile != &self.profile
            || identity.profile_id() != &self.profile
            || identity.user_id() != Some(self.user)
        {
            return Err(StorageRootFailure::CrossProfile);
        }
        if identity.session_id() != &self.session || identity.kind() != SessionKind::LocalUser {
            return Err(StorageRootFailure::Denied);
        }
        Ok(())
    }
}

#[cfg(linux_task24_initial_login_runtime)]
pub(crate) use nagi_profile_volume_notes_owner::{
    ProfileSnapshotStorage, SingleObjectSnapshotStorageError, SnapshotStorage, SnapshotStorageError,
};

/// The consumer receives a typed view only while the attached C1 lease and
/// the matching Data bundle are both active.
#[cfg(linux_task24_initial_login_runtime)]
#[derive(Clone, Copy)]
pub(crate) enum ProfileSnapshotKind {
    #[cfg_attr(
        not(all(nagi_release_build, feature = "linux-notes-app")),
        allow(dead_code)
    )]
    Activity,
    #[allow(dead_code)]
    LogicalSessions,
    #[allow(dead_code)]
    PermissionPolicy,
    Settings,
    Calendar,
}

#[cfg(linux_task24_initial_login_runtime)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProfileAppProcessRootKind {
    Settings,
    Calendar,
    #[cfg_attr(
        not(all(nagi_release_build, feature = "linux-terminal-app")),
        allow(dead_code)
    )]
    Terminal,
}

#[cfg(linux_task24_initial_login_runtime)]
impl ProfileAppProcessRootKind {
    fn storage_kind(self) -> AppStorageKind {
        match self {
            Self::Settings => AppStorageKind::Settings,
            Self::Calendar => AppStorageKind::Calendar,
            Self::Terminal => AppStorageKind::Terminal,
        }
    }

    fn app_id(self) -> nagi_model::AppId {
        nagi_model::AppId::from_identifier(
            match self {
                Self::Settings => SETTINGS_APP_ID,
                Self::Calendar => CALENDAR_APP_ID,
                Self::Terminal => TERMINAL_APP_ID,
            }
            .as_bytes(),
        )
    }

    /// Only the app this root was issued for may receive it.
    fn permits(self, app_id: nagi_model::AppId, root: AppStorageKind) -> bool {
        app_id == self.app_id() && root == self.storage_kind()
    }
}

/// Whether issuing `requested` also attaches `owner`.
///
/// A release launch must not provision or depend on a sibling app's root.
/// Development attaches the siblings together, but never Terminal, whose
/// failure must not stop another app.
#[cfg(linux_task24_initial_login_runtime)]
fn attaches_with(owner: AppStorageKind, requested: AppStorageKind) -> bool {
    owner == requested || !(cfg!(nagi_release_build) || owner == AppStorageKind::Terminal)
}

#[cfg(linux_task24_initial_login_runtime)]
pub(crate) struct AuthorizedProfileSnapshot {
    storage: ProfileSnapshotStorage,
    revalidation: std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
}

#[cfg(linux_task24_initial_login_runtime)]
impl AuthorizedProfileSnapshot {
    #[cfg(any(
        all(feature = "linux-calendar-app", linux_task24_initial_login_runtime),
        all(linux_task24_calendar_app, not(nagi_release_build))
    ))]
    pub(crate) fn claim_calendar_initialization(
        &self,
    ) -> Result<bool, ProfileVolumeNotesOwnerError> {
        self.revalidation
            .with_live_session_effect(|| self.storage.claim_calendar_initialization())
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?
    }

    pub(crate) fn with_storage<R>(
        &mut self,
        operation: impl FnOnce(
            nagi_model::ObjectId,
            &mut dyn SnapshotStorage<Error = SingleObjectSnapshotStorageError<SnapshotStorageError>>,
        ) -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError> {
        self.revalidation
            .with_live_session_effect(|| self.storage.with_active_snapshot(operation))
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?
    }
}

/// The current time as the saved policy records it.
#[cfg(all(
    linux_task24_initial_login_runtime,
    linux_task24_owner_co_location,
    feature = "desktop-login"
))]
#[cfg_attr(not(feature = "linux-home-app"), allow(dead_code))]
pub(crate) fn policy_time() -> Result<
    nagi_profile_volume_notes_owner::permission_contract::UnixTimestamp,
    ProfileVolumeNotesOwnerError,
> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|now| {
            nagi_profile_volume_notes_owner::permission_contract::UnixTimestamp::from_unix_seconds(
                now.as_secs(),
            )
        })
        .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)
}

/// Whether an explicit refusal is in force, asking `read` for the decision now
/// and at the end of time. The second look keeps a refusal without an expiry
/// in force after the clock was set back to before it was saved.
#[cfg(all(
    linux_task24_initial_login_runtime,
    linux_task24_owner_co_location,
    feature = "desktop-login"
))]
#[cfg_attr(not(feature = "linux-home-app"), allow(dead_code))]
pub(crate) fn denial_in_force(
    now: nagi_profile_volume_notes_owner::permission_contract::UnixTimestamp,
    session: nagi_profile_volume_notes_owner::permission_contract::SessionId,
    mut read: impl FnMut(
        &nagi_profile_volume_notes_owner::permission_contract::EvaluationContext,
    ) -> Result<
        nagi_profile_volume_notes_owner::permission_contract::DecisionReason,
        ProfileVolumeNotesOwnerError,
    >,
) -> Result<bool, ProfileVolumeNotesOwnerError> {
    use nagi_profile_volume_notes_owner::permission_contract::{
        DecisionReason::*, EvaluationContext, UnixTimestamp,
    };

    for at in [now, UnixTimestamp::from_unix_seconds(u64::MAX)] {
        match read(&EvaluationContext::new(at, Some(session.clone())))? {
            ExplicitlyDenied => return Ok(true),
            InvalidRequest | UnknownCapability | PolicyStoreUnavailable => {
                return Err(ProfileVolumeNotesOwnerError::Unavailable)
            }
            AuthorizedByGrant | NoGrant | ScopeMismatch | NotYetValid | Expired | Revoked
            | WrongSession | OneShotConsumed => {}
        }
    }
    Ok(false)
}

/// Restricted access to the permission object for one authenticated Session.
#[cfg(all(
    linux_task24_initial_login_runtime,
    linux_task24_owner_co_location,
    feature = "desktop-login"
))]
pub(crate) struct AuthorizedPermissionPolicy(AuthorizedProfileSnapshot);

#[cfg(all(
    linux_task24_initial_login_runtime,
    linux_task24_owner_co_location,
    feature = "desktop-login"
))]
#[allow(
    dead_code,
    reason = "used when the trusted Settings and enforcement callers are wired"
)]
impl AuthorizedPermissionPolicy {
    /// The composing owner must already have authorized this policy change.
    pub(crate) fn restrict(
        &mut self,
        registry: nagi_profile_volume_notes_owner::permission_contract::CapabilityRegistry,
        request: &nagi_profile_volume_notes_owner::permission_contract::AccessRequest,
        change: nagi_profile_volume_notes_owner::PermissionPolicyChange,
        now: nagi_profile_volume_notes_owner::permission_contract::UnixTimestamp,
    ) -> Result<
        nagi_profile_volume_notes_owner::PermissionPolicyOutcome,
        ProfileVolumeNotesOwnerError,
    > {
        self.0
            .revalidation
            .with_live_session_effect(|| {
                self.0
                    .storage
                    .restrict_permission(registry, request, change, now)
            })
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?
    }

    /// Whether the user saved a refusal of `request`. This never allows
    /// anything: the caller's other gates still decide, and an error refuses.
    pub(crate) fn explicitly_denies(
        &self,
        registry: nagi_profile_volume_notes_owner::permission_contract::CapabilityRegistry,
        request: &nagi_profile_volume_notes_owner::permission_contract::AccessRequest,
    ) -> Result<bool, ProfileVolumeNotesOwnerError> {
        use nagi_profile_volume_notes_owner::permission_contract::SessionId as PolicySessionId;
        use ProfileVolumeNotesOwnerError::Unavailable;

        let now = policy_time()?;
        self.0
            .revalidation
            .with_live_session_effect(|| {
                let session = PolicySessionId::new(self.0.revalidation.session_id().as_str())
                    .map_err(|_| Unavailable)?;
                denial_in_force(now, session, |context| {
                    self.0.storage.with_permission_decision(
                        registry.clone(),
                        request,
                        context,
                        |decision| decision.reason(),
                    )
                })
            })
            .map_err(|_| Unavailable)?
    }

    /// Keep the live Session and confirmed policy throughout an authorized effect.
    /// The composing owner remains responsible for the operation's other gates.
    pub(crate) fn with_allowed_effect<R>(
        &self,
        registry: nagi_profile_volume_notes_owner::permission_contract::CapabilityRegistry,
        request: &nagi_profile_volume_notes_owner::permission_contract::AccessRequest,
        now: nagi_profile_volume_notes_owner::permission_contract::UnixTimestamp,
        effect: impl FnOnce() -> R,
    ) -> Result<Option<R>, ProfileVolumeNotesOwnerError> {
        self.0
            .revalidation
            .with_live_session_effect(|| {
                use nagi_profile_volume_notes_owner::permission_contract::{
                    EvaluationContext, SessionId as PolicySessionId,
                };

                let session = PolicySessionId::new(self.0.revalidation.session_id().as_str())
                    .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
                let context = EvaluationContext::new(now, Some(session));
                self.0
                    .storage
                    .with_permission_decision(registry, request, &context, |decision| {
                        decision.is_allowed().then(effect)
                    })
            })
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?
    }
}

#[cfg(all(
    linux_task24_initial_login_runtime,
    feature = "linux-notification-owner"
))]
pub(crate) type NotificationProfileStore<'a, 'provider, S> =
    nagi_notification_core::OwnerProfileNotificationStore<
        'a,
        dyn SnapshotStorage<Error = SingleObjectSnapshotStorageError<SnapshotStorageError>>
            + 'provider,
        nagi_identity_session::ProfileId,
        S,
    >;

/// A notification-only snapshot issued for the PID 1 owner's live Session.
#[cfg(all(
    linux_task24_initial_login_runtime,
    feature = "linux-notification-owner"
))]
#[allow(dead_code)]
pub(crate) struct AuthorizedNotificationSnapshot {
    snapshot: AuthorizedProfileSnapshot,
    data_directory: File,
    data_mount_id: u64,
}

#[cfg(all(
    linux_task24_initial_login_runtime,
    feature = "linux-notification-owner"
))]
#[allow(dead_code)]
pub(crate) enum NotificationStoreAccess {
    Read,
    Write,
}

#[cfg(all(
    linux_task24_initial_login_runtime,
    feature = "linux-notification-owner"
))]
#[allow(dead_code)]
impl AuthorizedNotificationSnapshot {
    pub(crate) fn profile_id(&self) -> &nagi_identity_session::ProfileId {
        self.snapshot.revalidation.profile_id()
    }

    /// The callback borrows the object under one Session lease and must not
    /// re-enter that lease. Writes require trusted aggregate accounting held
    /// over the whole callback. Without it, the borrowed store is read-only.
    pub(crate) fn with_store<S, R>(
        &mut self,
        quota: nagi_notification_core::StoreQuota,
        access: NotificationStoreAccess,
        codec: nagi_notification_core::NotificationSnapshotCodec<S>,
        operation: impl FnOnce(
            NotificationProfileStore<'_, '_, S>,
        ) -> Result<R, nagi_notification_core::PersistenceError>,
    ) -> Result<R, nagi_notification_core::PersistenceError> {
        use nagi_notification_core::{
            OwnerNotificationSnapshot, OwnerProfileNotificationStore, PersistenceError,
        };

        let lease = std::sync::Arc::clone(&self.snapshot.revalidation);
        let data_directory = &self.data_directory;
        let data_mount_id = self.data_mount_id;
        self.snapshot
            .with_storage(|object, storage| {
                let snapshot = OwnerNotificationSnapshot::new(storage, object)
                    .with_corrupt_read_classifier(notification_envelope_corruption);
                let profile = lease.profile_id();
                match access {
                    NotificationStoreAccess::Read => {
                        let store = OwnerProfileNotificationStore::read_only(
                            snapshot, profile, quota, codec,
                        )
                        .map_err(|_| PersistenceError::Unavailable)?;
                        operation(store)
                    }
                    NotificationStoreAccess::Write => {
                        nagi_profile_volume_notes_owner::with_notification_reservations(
                            data_directory,
                            data_mount_id,
                            profile.as_str(),
                            quota.max_profiles,
                            |profile_count| {
                                let total_bytes = profile_count
                                    .checked_mul(quota.max_store_bytes_per_profile)
                                    .ok_or(PersistenceError::QuotaExceeded)?;
                                let usage = nagi_notification_core::StoreUsage {
                                    profile_count,
                                    total_bytes,
                                };
                                let store = OwnerProfileNotificationStore::new(
                                    snapshot, profile, quota, usage, codec,
                                )
                                .map_err(|_| PersistenceError::Unavailable)?;
                                operation(store)
                            },
                        )
                        .map_err(|_| PersistenceError::Unavailable)?
                    }
                }
            })
            .map_err(|_| PersistenceError::Unavailable)?
    }
}

#[cfg(all(
    linux_task24_initial_login_runtime,
    feature = "linux-notification-owner"
))]
fn notification_envelope_corruption(
    error: SingleObjectSnapshotStorageError<SnapshotStorageError>,
) -> Option<nagi_notification_core::CorruptionCode> {
    use nagi_notification_core::CorruptionCode;

    match error {
        SingleObjectSnapshotStorageError::Backend(SnapshotStorageError::InvalidSnapshot) => {
            Some(CorruptionCode::MalformedSnapshot)
        }
        SingleObjectSnapshotStorageError::Backend(SnapshotStorageError::SnapshotTooLarge) => {
            Some(CorruptionCode::UnsupportedEncoding)
        }
        _ => None,
    }
}

#[cfg(linux_task24_initial_login_runtime)]
pub(crate) struct AuthorizedFilesRoot {
    root: nagi_profile_volume_notes_owner::ProfileFilesRoot,
    revalidation: std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
}

#[cfg(linux_task24_initial_login_runtime)]
pub(crate) struct AuthorizedNotesAppProcessRoot {
    root: ProfileVolumeNotesAppProcessRoot,
    revalidation: std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
}

#[cfg(linux_task24_initial_login_runtime)]
pub(crate) struct AuthorizedProfileAppProcessRoot {
    kind: ProfileAppProcessRootKind,
    root: ProfileVolumeAppProcessRoot,
    revalidation: std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
}

/// Single borrowed scope that couples one attached profile root to the exact
/// C1 handle used when that root was issued. The provider enters the C1 effect
/// from this value before invoking its owner-only root callback.
#[cfg(all(
    linux_task24_initial_login_runtime,
    any(feature = "linux-files-desktop", feature = "linux-files-app")
))]
pub(crate) struct OwnerOnlyFilesRootScope<'root> {
    owner: &'root AuthorizedFilesRoot,
}

#[cfg(all(
    linux_task24_initial_login_runtime,
    any(feature = "linux-files-desktop", feature = "linux-files-app")
))]
impl nagi_profile_volume_notes_owner::FilesRootScope for OwnerOnlyFilesRootScope<'_> {
    fn with_files_root<R>(
        &self,
        effect: impl for<'view> FnOnce(nagi_profile_volume_notes_owner::FilesRootView<'view>) -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError> {
        <nagi_profile_volume_notes_owner::ProfileFilesRoot as
            nagi_profile_volume_notes_owner::FilesRootScope>::with_files_root(
            &self.owner.root,
            effect,
        )
    }
}

#[cfg(all(
    linux_task24_initial_login_runtime,
    any(feature = "linux-files-desktop", feature = "linux-files-app")
))]
impl nagi_files::C1SessionBoundFilesRootScope for OwnerOnlyFilesRootScope<'_> {
    fn c1_session_revalidation_handle(
        &self,
    ) -> &nagi_identity_session::SessionLeaseRevalidationHandle {
        self.owner.revalidation.as_ref()
    }
}

#[cfg(linux_task24_initial_login_runtime)]
impl AuthorizedFilesRoot {
    #[cfg(nagi_release_build)]
    pub(crate) fn broker_session_guard(&self) -> AuthorizedFilesSessionGuard {
        AuthorizedFilesSessionGuard(AuthorizedAppStorageSessionGuard {
            revalidation: Some(std::sync::Arc::clone(&self.revalidation)),
            #[cfg(test)]
            allow_unbound_for_test: false,
        })
    }

    #[cfg(any(feature = "linux-files-desktop", feature = "linux-files-app"))]
    pub(crate) fn owner_only_scope(&self) -> OwnerOnlyFilesRootScope<'_> {
        OwnerOnlyFilesRootScope { owner: self }
    }

    /// Issue the exact attached User Files root to its matching signed app
    /// process. The C1 lease and volume owner remain retained until the app
    /// child is reaped; every PID-1 poll rechecks the lease and revokes a child
    /// whose Session is no longer live.
    pub(crate) fn into_process_storage(
        self,
        app_id: nagi_model::AppId,
    ) -> Result<AuthorizedAppStorageRoot, ProfileVolumeNotesOwnerError> {
        let files_app = nagi_model::AppId::from_identifier(b"org.nagi.files");
        if app_id != files_app {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        let directory = self
            .revalidation
            .with_live_session_effect(|| self.root.duplicate_directory_for_app_process(&app_id))
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
        Ok(AuthorizedAppStorageRoot {
            app_id,
            directory,
            owner: Some(AuthorizedAppStorageOwner::Files(self)),
            #[cfg(test)]
            allow_unbound_session_guard_for_test: false,
        })
    }
}

#[cfg(linux_task24_initial_login_runtime)]
impl AuthorizedNotesAppProcessRoot {
    /// Convert this exact session-bound Notes process root into the generic
    /// process launch capability. The app ID is independently checked by the
    /// profile-volume owner before a descriptor is duplicated.
    pub(crate) fn into_process_storage(
        self,
        app_id: nagi_model::AppId,
    ) -> Result<AuthorizedAppStorageRoot, ProfileVolumeNotesOwnerError> {
        let notes_app = nagi_model::AppId::from_identifier(b"org.nagi.notes");
        if app_id != notes_app {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        let directory = self
            .revalidation
            .with_live_session_effect(|| self.root.duplicate_directory_for_app_process(&app_id))
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
        Ok(AuthorizedAppStorageRoot {
            app_id,
            directory,
            owner: Some(AuthorizedAppStorageOwner::Notes(self)),
            #[cfg(test)]
            allow_unbound_session_guard_for_test: false,
        })
    }
}

#[cfg(linux_task24_initial_login_runtime)]
impl AuthorizedProfileAppProcessRoot {
    /// Transfer this owner-issued Data root to the matching signed app
    /// launch. The C1 lease and owner root remain retained through exact reap.
    pub(crate) fn into_process_storage(
        self,
        app_id: nagi_model::AppId,
    ) -> Result<AuthorizedAppStorageRoot, ProfileVolumeNotesOwnerError> {
        if !self.kind.permits(app_id, self.root.kind()) {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        let directory = self
            .revalidation
            .with_live_session_effect(|| self.root.duplicate_directory_for_app_process(&app_id))
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
        let owner = match self.kind {
            ProfileAppProcessRootKind::Settings => AuthorizedAppStorageOwner::Settings(self),
            ProfileAppProcessRootKind::Calendar => AuthorizedAppStorageOwner::Calendar(self),
            ProfileAppProcessRootKind::Terminal => AuthorizedAppStorageOwner::Terminal(self),
        };
        Ok(AuthorizedAppStorageRoot {
            app_id,
            directory,
            owner: Some(owner),
            #[cfg(test)]
            allow_unbound_session_guard_for_test: false,
        })
    }
}

#[cfg(linux_task24_initial_login_runtime)]
enum AuthorizedAppStorageOwner {
    Files(AuthorizedFilesRoot),
    Notes(AuthorizedNotesAppProcessRoot),
    Settings(AuthorizedProfileAppProcessRoot),
    Calendar(AuthorizedProfileAppProcessRoot),
    Terminal(AuthorizedProfileAppProcessRoot),
}

#[cfg(linux_task24_initial_login_runtime)]
impl AuthorizedAppStorageOwner {
    fn revalidation(
        &self,
    ) -> &std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle> {
        match self {
            Self::Files(owner) => &owner.revalidation,
            Self::Notes(owner) => &owner.revalidation,
            Self::Settings(owner) | Self::Calendar(owner) | Self::Terminal(owner) => {
                &owner.revalidation
            }
        }
    }
}

/// Non-forgeable, Session-bound root passed to one exact app launch. Only the
/// profile-volume owner can construct a production value; LinuxProcessOs keeps
/// it alive until exact child reap and checks the C1 lease while polling.
pub(crate) struct AuthorizedAppStorageRoot {
    app_id: nagi_model::AppId,
    directory: std::os::fd::OwnedFd,
    #[cfg(linux_task24_initial_login_runtime)]
    owner: Option<AuthorizedAppStorageOwner>,
    #[cfg(test)]
    allow_unbound_session_guard_for_test: bool,
}

pub(crate) struct AuthorizedFilesSessionGuard(AuthorizedAppStorageSessionGuard);

impl AuthorizedFilesSessionGuard {
    pub(crate) fn as_app_session(&self) -> &AuthorizedAppStorageSessionGuard {
        &self.0
    }
}

#[derive(Clone)]
pub(crate) struct AuthorizedAppStorageSessionGuard {
    #[cfg(linux_task24_initial_login_runtime)]
    revalidation: Option<std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>>,
    #[cfg(test)]
    allow_unbound_for_test: bool,
}

impl AuthorizedAppStorageSessionGuard {
    /// For an app that has no storage. The guard opens nothing; it only says
    /// whether the C1 Session is still live.
    #[cfg(all(
        nagi_release_build,
        any(feature = "linux-home-app", nagi_dev_sdk_sample),
        linux_task24_initial_login_runtime
    ))]
    pub(crate) fn without_storage(
        revalidation: std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
    ) -> Self {
        Self {
            revalidation: Some(revalidation),
            #[cfg(test)]
            allow_unbound_for_test: false,
        }
    }

    pub(crate) fn with_live_session_effect<R>(
        &self,
        effect: impl FnOnce() -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError> {
        #[cfg(linux_task24_initial_login_runtime)]
        if let Some(revalidation) = self.revalidation.as_ref() {
            return revalidation
                .with_live_session_effect(effect)
                .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable);
        }
        #[cfg(test)]
        if self.allow_unbound_for_test {
            return Ok(effect());
        }
        let _ = effect;
        Err(ProfileVolumeNotesOwnerError::Unavailable)
    }
}

impl AuthorizedAppStorageRoot {
    pub(crate) fn app_id(&self) -> nagi_model::AppId {
        self.app_id
    }

    pub(crate) fn directory(&self) -> std::os::fd::BorrowedFd<'_> {
        std::os::fd::AsFd::as_fd(&self.directory)
    }

    pub(crate) fn session_is_live(&self) -> Result<(), ProfileVolumeNotesOwnerError> {
        self.session_guard()
            .with_live_session_effect(|| ())
            .map(|_| ())
    }

    pub(crate) fn session_guard(&self) -> AuthorizedAppStorageSessionGuard {
        #[cfg(linux_task24_initial_login_runtime)]
        let revalidation = self
            .owner
            .as_ref()
            .map(|owner| std::sync::Arc::clone(owner.revalidation()));
        AuthorizedAppStorageSessionGuard {
            #[cfg(linux_task24_initial_login_runtime)]
            revalidation,
            #[cfg(test)]
            allow_unbound_for_test: self.allow_unbound_session_guard_for_test,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(app_id: nagi_model::AppId, directory: std::os::fd::OwnedFd) -> Self {
        Self {
            app_id,
            directory,
            #[cfg(linux_task24_initial_login_runtime)]
            owner: None,
            #[cfg(test)]
            allow_unbound_session_guard_for_test: true,
        }
    }
}

pub(crate) struct AppStorageOwners {
    inner: nagi_profile_volume_notes_owner::AppStorageOwners,
    boot_volume: Option<BootVolumeInput>,
}

impl AppStorageOwners {
    #[cfg(nagi_release_build)]
    pub(crate) fn verified_boot_volume(&self) -> io::Result<&BootVolumeInput> {
        let input = self
            .boot_volume
            .as_ref()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        input.verified_identity_paths()?;
        Ok(input)
    }

    /// Development images only: reserve the second Profile's Files root as a
    /// sign-in would, and keep one file there that the owner must never see.
    /// The reservation is separate from the one the signed-in owner attaches.
    #[cfg(all(feature = "linux-dev-second-profile", nagi_dev_second_profile))]
    pub(crate) fn prepare_development_second_profile(
        &self,
        user: nagi_identity_session::UserId,
        profile: &nagi_identity_session::ProfileId,
    ) -> io::Result<()> {
        use nagi_profile_volume_notes_owner::ProfileVolumeAppOwner;

        let failed = |error| io::Error::other(format!("{error:?}"));
        let volume = self.verified_boot_volume()?;
        let mut owner = ProfileVolumeAppOwner::pending_for(AppStorageKind::UserFiles);
        owner
            .attach_linux_profile(
                &volume.directory,
                volume.identity.mount_id,
                volume.identity.notes_app_root_data_identity_sha256(),
                user.to_model(),
                profile.as_str(),
                &format!("user:{}", user.get()),
            )
            .map_err(failed)?;
        let root = owner.issue_files_root().map_err(failed)?;
        root.with_active_root(|root| {
            match root.create_file_new(std::path::Path::new("m23-hidden"), b"neighbour\n") {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
                _ => Ok(()),
            }
        })
        .map_err(failed)?
    }

    pub(crate) fn status(&self) -> ProfileVolumeNotesOwnerStatus {
        self.inner.notes().status()
    }

    pub(crate) fn issue_bundle(
        &self,
    ) -> Result<ProfileVolumeNotesBundle, ProfileVolumeNotesOwnerError> {
        self.inner.notes().issue_bundle()
    }

    /// Called under the exact C1 Session effect guard after C2 attachment.
    /// The Volume Manager owns persistent profile and object selection.
    #[cfg(linux_task24_initial_login_runtime)]
    pub(crate) fn issue_for_attached_session(
        &mut self,
        caller: &C1AuthenticatedInteractiveCaller,
        identity: &ResolvedIdentity,
        revalidation: &std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
    ) -> Result<AuthorizedNotesAttachment, ProfileVolumeNotesOwnerError> {
        validate_c1_revalidation_binding(caller, identity, revalidation)?;
        let user = self.attach_session_profile(caller, identity, AppStorageKind::Notes)?;
        let bundle = self.issue_bundle()?;
        let snapshot_storage = ProfileSnapshotStorage::open_notes(self.issue_bundle()?)?;
        Ok(AuthorizedNotesAttachment {
            bundle,
            authorizer: NotesProfileRootAuthorizer {
                session: identity.session_id().clone(),
                caller: caller.context_id().clone(),
                principal: caller.principal_id().clone(),
                profile: identity.profile_id().clone(),
                user,
            },
            snapshot_storage: std::sync::Mutex::new(snapshot_storage),
            revalidation: std::sync::Arc::clone(revalidation),
        })
    }

    #[cfg(all(
        linux_task24_initial_login_runtime,
        linux_task24_owner_co_location,
        feature = "desktop-login"
    ))]
    pub(crate) fn issue_permission_policy_for_attached_session(
        &mut self,
        caller: &C1AuthenticatedInteractiveCaller,
        identity: &ResolvedIdentity,
        revalidation: &std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
    ) -> Result<AuthorizedPermissionPolicy, ProfileVolumeNotesOwnerError> {
        self.issue_snapshot_inner(
            caller,
            identity,
            revalidation,
            ProfileSnapshotKind::PermissionPolicy,
        )
        .map(AuthorizedPermissionPolicy)
    }

    #[cfg(linux_task24_initial_login_runtime)]
    pub(crate) fn issue_snapshot_for_attached_session(
        &mut self,
        caller: &C1AuthenticatedInteractiveCaller,
        identity: &ResolvedIdentity,
        revalidation: &std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
        kind: ProfileSnapshotKind,
    ) -> Result<AuthorizedProfileSnapshot, ProfileVolumeNotesOwnerError> {
        if matches!(kind, ProfileSnapshotKind::PermissionPolicy) {
            return Err(ProfileVolumeNotesOwnerError::Unavailable);
        }
        self.issue_snapshot_inner(caller, identity, revalidation, kind)
    }

    #[cfg(linux_task24_initial_login_runtime)]
    fn issue_snapshot_inner(
        &mut self,
        caller: &C1AuthenticatedInteractiveCaller,
        identity: &ResolvedIdentity,
        revalidation: &std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
        kind: ProfileSnapshotKind,
    ) -> Result<AuthorizedProfileSnapshot, ProfileVolumeNotesOwnerError> {
        validate_c1_revalidation_binding(caller, identity, revalidation)?;
        let storage = match kind {
            ProfileSnapshotKind::Activity
            | ProfileSnapshotKind::LogicalSessions
            | ProfileSnapshotKind::PermissionPolicy => {
                use ProfileVolumeNotesOwnerError::Unavailable;

                if identity.kind() != SessionKind::LocalUser {
                    return Err(Unavailable);
                }
                let user = identity.user_id().ok_or(Unavailable)?;
                let boot_volume = self.boot_volume.as_ref().ok_or(Unavailable)?;
                let profile = identity.profile_id().as_str();
                let principal = identity.principal_id().as_str();
                let (owner, open): (_, fn(_) -> _) = match kind {
                    ProfileSnapshotKind::Activity => {
                        (self.inner.activity(), ProfileSnapshotStorage::open_activity)
                    }
                    ProfileSnapshotKind::LogicalSessions => (
                        self.inner.logical_sessions(),
                        ProfileSnapshotStorage::open_logical_sessions,
                    ),
                    ProfileSnapshotKind::PermissionPolicy => (
                        self.inner.permission_policy(),
                        ProfileSnapshotStorage::open_permission_policy,
                    ),
                    ProfileSnapshotKind::Settings | ProfileSnapshotKind::Calendar => unreachable!(),
                };
                if owner.status() == ProfileVolumeNotesOwnerStatus::Pending {
                    owner.attach_linux_profile(
                        &boot_volume.directory,
                        boot_volume.identity.mount_id,
                        boot_volume.identity.notes_app_root_data_identity_sha256(),
                        user.to_model(),
                        profile,
                        principal,
                    )?;
                }
                let bundle = owner.issue_bundle()?;
                bundle.validate_scope(principal, profile)?;
                bundle
                    .validate_data_mount(&boot_volume.directory, boot_volume.identity.mount_id)?;
                open(bundle)
            }
            ProfileSnapshotKind::Settings => {
                self.attach_session_profile(caller, identity, AppStorageKind::Settings)?;
                ProfileSnapshotStorage::open_settings(self.inner.settings().issue_bundle()?)
            }
            ProfileSnapshotKind::Calendar => {
                self.attach_session_profile(caller, identity, AppStorageKind::Calendar)?;
                ProfileSnapshotStorage::open_calendar(self.inner.calendar().issue_bundle()?)
            }
        }?;
        Ok(AuthorizedProfileSnapshot {
            storage,
            revalidation: std::sync::Arc::clone(revalidation),
        })
    }

    #[cfg(all(
        linux_task24_initial_login_runtime,
        feature = "linux-notification-owner"
    ))]
    #[allow(dead_code)]
    pub(crate) fn issue_notification_snapshot_for_attached_session(
        &mut self,
        caller: &C1AuthenticatedInteractiveCaller,
        identity: &ResolvedIdentity,
        revalidation: &std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
    ) -> Result<AuthorizedNotificationSnapshot, ProfileVolumeNotesOwnerError> {
        use ProfileVolumeNotesOwnerError::Unavailable;

        validate_c1_revalidation_binding(caller, identity, revalidation)?;
        if identity.kind() != SessionKind::LocalUser {
            return Err(Unavailable);
        }
        let user = identity.user_id().ok_or(Unavailable)?;
        let boot_volume = self.boot_volume.as_ref().ok_or(Unavailable)?;
        let profile = identity.profile_id().as_str();
        let principal = identity.principal_id().as_str();
        let owner = self.inner.notifications();
        if owner.status() == ProfileVolumeNotesOwnerStatus::Pending {
            owner.attach_linux_profile(
                &boot_volume.directory,
                boot_volume.identity.mount_id,
                boot_volume.identity.notes_app_root_data_identity_sha256(),
                user.to_model(),
                profile,
                principal,
            )?;
        }
        let bundle = owner.issue_bundle()?;
        bundle.validate_scope(principal, profile)?;
        bundle.validate_data_mount(&boot_volume.directory, boot_volume.identity.mount_id)?;
        Ok(AuthorizedNotificationSnapshot {
            snapshot: AuthorizedProfileSnapshot {
                storage: ProfileSnapshotStorage::open_notifications(bundle)?,
                revalidation: std::sync::Arc::clone(revalidation),
            },
            data_directory: boot_volume.directory.try_clone().map_err(|_| Unavailable)?,
            data_mount_id: boot_volume.identity.mount_id,
        })
    }

    #[cfg(linux_task24_initial_login_runtime)]
    pub(crate) fn issue_files_root_for_attached_session(
        &mut self,
        caller: &C1AuthenticatedInteractiveCaller,
        identity: &ResolvedIdentity,
        revalidation: &std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
    ) -> Result<AuthorizedFilesRoot, ProfileVolumeNotesOwnerError> {
        use ProfileVolumeNotesOwnerError::Unavailable;

        validate_c1_revalidation_binding(caller, identity, revalidation)?;
        let user = self.attach_session_profile(caller, identity, AppStorageKind::UserFiles)?;
        let boot_volume = self.boot_volume.as_ref().ok_or(Unavailable)?;
        let owner = self.inner.user_files();
        if owner.status() == ProfileVolumeNotesOwnerStatus::Pending {
            owner.attach_linux_profile(
                &boot_volume.directory,
                boot_volume.identity.mount_id,
                boot_volume.identity.notes_app_root_data_identity_sha256(),
                user.to_model(),
                identity.profile_id().as_str(),
                identity.principal_id().as_str(),
            )?;
        }
        let root = owner.issue_files_root()?;
        root.validate_scope(
            identity.principal_id().as_str(),
            identity.profile_id().as_str(),
            &boot_volume.directory,
            boot_volume.identity.mount_id,
        )?;
        Ok(AuthorizedFilesRoot {
            root,
            revalidation: std::sync::Arc::clone(revalidation),
        })
    }

    /// Issue the Notes app-specific process root from the exact C1-attached
    /// profile and retain the live Session authority through child reap.
    #[cfg(linux_task24_initial_login_runtime)]
    pub(crate) fn issue_notes_app_process_root_for_attached_session(
        &mut self,
        caller: &C1AuthenticatedInteractiveCaller,
        identity: &ResolvedIdentity,
        revalidation: &std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
    ) -> Result<AuthorizedNotesAppProcessRoot, ProfileVolumeNotesOwnerError> {
        use ProfileVolumeNotesOwnerError::Unavailable;

        validate_c1_revalidation_binding(caller, identity, revalidation)?;
        self.attach_session_profile(caller, identity, AppStorageKind::Notes)?;
        let boot_volume = self.boot_volume.as_ref().ok_or(Unavailable)?;
        let root = self.inner.notes().issue_notes_app_process_root()?;
        root.validate_scope(
            identity.principal_id().as_str(),
            identity.profile_id().as_str(),
            &boot_volume.directory,
            boot_volume.identity.mount_id,
        )?;
        Ok(AuthorizedNotesAppProcessRoot {
            root,
            revalidation: std::sync::Arc::clone(revalidation),
        })
    }

    #[cfg(linux_task24_initial_login_runtime)]
    pub(crate) fn issue_profile_app_process_root_for_attached_session(
        &mut self,
        caller: &C1AuthenticatedInteractiveCaller,
        identity: &ResolvedIdentity,
        revalidation: &std::sync::Arc<nagi_identity_session::SessionLeaseRevalidationHandle>,
        kind: ProfileAppProcessRootKind,
    ) -> Result<AuthorizedProfileAppProcessRoot, ProfileVolumeNotesOwnerError> {
        use ProfileVolumeNotesOwnerError::Unavailable;

        validate_c1_revalidation_binding(caller, identity, revalidation)?;
        let app_storage_kind = kind.storage_kind();
        self.attach_session_profile(caller, identity, app_storage_kind)?;
        let boot_volume = self.boot_volume.as_ref().ok_or(Unavailable)?;
        let owner = match kind {
            ProfileAppProcessRootKind::Settings => self.inner.settings(),
            ProfileAppProcessRootKind::Calendar => self.inner.calendar(),
            ProfileAppProcessRootKind::Terminal => self.inner.terminal(),
        };
        if owner.kind() != app_storage_kind {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        let root = owner.issue_profile_app_process_root()?;
        root.validate_scope(
            identity.principal_id().as_str(),
            identity.profile_id().as_str(),
            &boot_volume.directory,
            boot_volume.identity.mount_id,
        )?;
        Ok(AuthorizedProfileAppProcessRoot {
            kind,
            root,
            revalidation: std::sync::Arc::clone(revalidation),
        })
    }

    #[cfg(linux_task24_initial_login_runtime)]
    fn attach_session_profile(
        &mut self,
        caller: &C1AuthenticatedInteractiveCaller,
        identity: &ResolvedIdentity,
        requested: AppStorageKind,
    ) -> Result<UserId, ProfileVolumeNotesOwnerError> {
        use ProfileVolumeNotesOwnerError::{CallerMismatch, Unavailable};

        if caller.principal_id() != identity.principal_id()
            || caller.context_id() != identity.caller_context_id()
        {
            return Err(CallerMismatch);
        }
        let boot_volume = self.boot_volume.as_ref().ok_or(Unavailable)?;
        if identity.kind() != SessionKind::LocalUser {
            return Err(Unavailable);
        }
        let user = identity.user_id().ok_or(Unavailable)?;
        for owner in self.inner.owners_mut() {
            // UserFiles is attached separately by its own caller.
            if !attaches_with(owner.kind(), requested) {
                continue;
            }
            if owner.status() == ProfileVolumeNotesOwnerStatus::Pending {
                owner.attach_linux_profile(
                    &boot_volume.directory,
                    boot_volume.identity.mount_id,
                    boot_volume.identity.notes_app_root_data_identity_sha256(),
                    user.to_model(),
                    identity.profile_id().as_str(),
                    identity.principal_id().as_str(),
                )?;
            }
            let bundle = owner.issue_bundle()?;
            bundle.validate_scope(
                identity.principal_id().as_str(),
                identity.profile_id().as_str(),
            )?;
            bundle.validate_data_mount(&boot_volume.directory, boot_volume.identity.mount_id)?;
        }
        Ok(user)
    }

    pub(crate) fn has_boot_volume_input(&self) -> bool {
        self.boot_volume.is_some()
    }

    #[allow(dead_code)]
    pub(crate) fn revoke(&mut self) -> Result<(), ProfileVolumeNotesOwnerError> {
        self.inner.revoke()
    }

    /// Close the old Session's scoped attachments while holding the same
    /// boot-verified Data root for the next independently authorized Session.
    /// If only Terminal's cannot be closed, Terminal storage is refused until
    /// the next boot and the other apps go on.
    #[cfg(nagi_release_build)]
    pub(crate) fn end_session_for_release_unlock(
        &mut self,
    ) -> Result<(), ProfileVolumeNotesOwnerError> {
        self.verified_boot_volume()
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
        #[cfg(linux_dev_terminal_session_end)]
        {
            use crate::terminal_session_end_entry::{end_only_terminal, selected, Entry};
            if matches!(selected(), Ok(Some(Entry::FailStorageEnd))) {
                end_only_terminal(&mut self.inner);
                eprintln!("NAGI_DEV_TERMINAL_STORAGE_END_FAILED");
            }
        }
        self.inner.end_for_next_session()
    }

    #[cfg(nagi_release_build)]
    pub(crate) fn terminal_is_refused(&self) -> bool {
        self.inner.terminal_is_refused()
    }

    pub(crate) fn end(&mut self) -> Result<(), ProfileVolumeNotesOwnerError> {
        let result = self.inner.end();
        self.boot_volume.take();
        result
    }
}

#[cfg(all(test, linux_task24_initial_login_runtime))]
mod c1_session_binding_tests {
    use super::*;

    #[test]
    fn revalidation_binding_includes_exact_session_and_profile_scope() {
        let session_a = SessionId::new("session_a").unwrap();
        let session_b = SessionId::new("session_b").unwrap();
        let principal = PrincipalId::new("service:notes").unwrap();
        let caller_context = CallerContextId::new("caller_notes").unwrap();
        let profile = ProfileId::new("profile_notes").unwrap();
        let other_profile = ProfileId::new("profile_other").unwrap();
        let user = UserId::new(7).unwrap();
        let expected = C1SessionBinding {
            session_id: &session_a,
            principal_id: &principal,
            caller_context_id: &caller_context,
            profile_id: &profile,
            user_id: Some(user),
            kind: SessionKind::LocalUser,
        };
        assert!(same_c1_session_binding(expected, expected));
        assert!(!same_c1_session_binding(
            expected,
            C1SessionBinding {
                session_id: &session_b,
                ..expected
            }
        ));
        assert!(!same_c1_session_binding(
            expected,
            C1SessionBinding {
                profile_id: &other_profile,
                ..expected
            }
        ));
    }
}

#[cfg(all(test, linux_task24_initial_login_runtime))]
mod app_process_root_tests {
    use super::*;

    #[test]
    fn a_process_root_goes_only_to_the_app_it_was_issued_for() {
        use ProfileAppProcessRootKind::{Calendar, Settings, Terminal};
        let apps = [
            (Settings, "org.nagi.settings", AppStorageKind::Settings),
            (Calendar, "org.nagi.calendar", AppStorageKind::Calendar),
            (Terminal, "org.nagi.terminal", AppStorageKind::Terminal),
        ];
        for (kind, _, _) in apps {
            for (other, app, _) in apps {
                for (root_of, _, root) in apps {
                    let app_id = nagi_model::AppId::from_identifier(app.as_bytes());
                    assert_eq!(
                        kind.permits(app_id, root),
                        other == kind && root_of == kind,
                        "{kind:?} {app} {root:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn terminal_storage_is_attached_only_for_terminal() {
        use AppStorageKind::{Calendar, Notes, Settings, Terminal, UserFiles};
        assert!(attaches_with(Terminal, Terminal));
        for requested in [Notes, Settings, Calendar, UserFiles] {
            assert!(!attaches_with(Terminal, requested), "{requested:?}");
        }
        assert_eq!(attaches_with(Notes, Settings), !cfg!(nagi_release_build));
    }
}

pub(crate) fn pending() -> AppStorageOwners {
    AppStorageOwners {
        inner: nagi_profile_volume_notes_owner::AppStorageOwners::pending(),
        boot_volume: None,
    }
}

pub(crate) fn pending_with_boot_volume(input: BootVolumeInput) -> AppStorageOwners {
    AppStorageOwners {
        inner: nagi_profile_volume_notes_owner::AppStorageOwners::pending(),
        boot_volume: Some(input),
    }
}

pub(crate) fn pending_with_verified_data_root(root: VerifiedDataRoot) -> AppStorageOwners {
    pending_with_boot_volume(BootVolumeInput::from_verified_data_root(root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn missing_app_session_lease_fails_closed_without_test_fixture_override() {
        let guard = AuthorizedAppStorageSessionGuard {
            #[cfg(linux_task24_initial_login_runtime)]
            revalidation: None,
            allow_unbound_for_test: false,
        };
        let effect_called = std::cell::Cell::new(false);
        assert!(guard
            .with_live_session_effect(|| effect_called.set(true))
            .is_err());
        assert!(!effect_called.get());
    }

    #[test]
    fn retains_account_and_profile_directories_under_the_same_data_root() {
        let path =
            std::env::temp_dir().join(format!("nagi-selected-data-root-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("accounts")).unwrap();
        fs::create_dir_all(path.join("profiles/owner")).unwrap();
        let directory = File::open(&path).unwrap();
        let uid = directory.metadata().unwrap().uid();
        let data = if uid == 0 {
            SelectedDataRoot::from_selected_volume(directory)
        } else {
            SelectedDataRoot::from_owner(directory, uid)
        }
        .unwrap();

        if uid == 0 {
            data.prepare_account_verifier(Path::new("accounts"))
                .unwrap();
        }
        let retained = data
            .retain_profile_directory(Path::new("profiles/owner"))
            .unwrap();
        let expected = fs::metadata(path.join("profiles/owner")).unwrap();
        let observed = retained.metadata().unwrap();
        assert_eq!(
            (observed.dev(), observed.ino()),
            (expected.dev(), expected.ino())
        );
        drop(retained);
        fs::remove_dir(path.join("profiles/owner")).unwrap();
        fs::remove_dir(path.join("profiles")).unwrap();
        fs::remove_dir(path.join("accounts")).unwrap();
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn verified_data_root_transfers_its_fd_and_mount_identity_into_app_owners() {
        let path = std::env::temp_dir().join(format!(
            "nagi-verified-data-owner-root-{}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        let directory = File::open(&path).unwrap();
        let before = directory.metadata().unwrap();
        let root = VerifiedDataRoot::test_fixture(directory).unwrap();
        let clone = root.try_clone().unwrap();
        assert_eq!(
            root.filesystem_uuid(),
            "12345678-1234-4234-8234-123456789abc"
        );
        assert_eq!(root.device_rdev(), 0x800);
        assert_eq!(root.device_major_minor(), (8, 0));
        assert_eq!(root.mount_id(), 42);
        assert_eq!(root.accounts_path(), Path::new("accounts"));
        assert_eq!(root.snapshots_path(), Path::new("identity/snapshots"));
        assert_eq!(clone.mount_id(), root.mount_id());
        assert_eq!(clone.device_rdev(), root.device_rdev());
        let root_metadata = rustix::fs::fstat(root.as_fd()).unwrap();
        let clone_metadata = rustix::fs::fstat(clone.as_fd()).unwrap();
        assert_eq!(
            (clone_metadata.st_dev, clone_metadata.st_ino),
            (root_metadata.st_dev, root_metadata.st_ino)
        );

        let mut owners = pending_with_verified_data_root(root);
        assert!(owners.has_boot_volume_input());
        let boot_volume = owners.boot_volume.as_ref().unwrap();
        let after = boot_volume.directory.metadata().unwrap();
        assert_eq!((after.dev(), after.ino()), (before.dev(), before.ino()));
        assert_eq!(boot_volume.identity.mount_id, 42);
        assert_eq!(
            boot_volume.identity.notes_app_root_data_identity_sha256(),
            &release_data_notes_root_identity_sha256("12345678-1234-4234-8234-123456789abc")
        );
        assert_eq!(
            boot_volume.verified_identity_paths().unwrap(),
            (Path::new("accounts"), Path::new("identity/snapshots"))
        );
        assert_eq!(
            boot_volume
                .identity_paths_for_boot(Path::new("untrusted-accounts"), Path::new("other"))
                .unwrap(),
            (Path::new("accounts"), Path::new("identity/snapshots"))
        );
        assert_eq!(
            boot_volume.identity.release_data().unwrap().device_rdev,
            0x800
        );

        owners.end().unwrap();
        drop(owners);
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn release_data_notes_root_identity_is_stable_and_bound_to_filesystem_uuid() {
        let uuid = "12345678-1234-4234-8234-123456789abc";
        assert_eq!(
            release_data_notes_root_identity_sha256(uuid),
            release_data_notes_root_identity_sha256(uuid)
        );
        assert_ne!(
            release_data_notes_root_identity_sha256(uuid),
            release_data_notes_root_identity_sha256("87654321-4321-4321-8321-cba987654321")
        );
    }
}
