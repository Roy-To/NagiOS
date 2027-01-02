//! Opaque A-owned handoff from one verified profile-volume attachment to Notes.
//!
//! The Volume Manager owns profile directory selection and ObjectId
//! reservation. Consumers receive the resulting opaque attachment.

use nagi_model::ObjectId;
use rustix::io::fcntl_dupfd_cloexec;
use std::fmt;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, MutexGuard};

#[cfg(target_os = "linux")]
mod linux_data;

#[cfg(target_os = "linux")]
mod notes_object;
#[cfg(target_os = "linux")]
pub use notes_object::{NotesObject, NotesObjectError};

#[cfg(target_os = "linux")]
mod files_root;

#[cfg(target_os = "linux")]
pub use files_root::{
    FilesRootDirView, FilesRootEntry, FilesRootEntryKind, FilesRootFileView, FilesRootMetadata,
    FilesRootView, FilesSearchIndexView,
};

mod snapshot;

pub use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, Snapshot, SnapshotStorage};
pub use snapshot::{SingleObjectSnapshotStorageError, SnapshotStorageError};

mod permission_policy;
pub use nagi_capability as permission_contract;
pub use permission_policy::{PermissionPolicyChange, PermissionPolicyOutcome};

/// The storage namespace selected by the profile-volume owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppStorageKind {
    Notes,
    Settings,
    Calendar,
    Terminal,
    UserFiles,
    Notifications,
    Activity,
    LogicalSessions,
    PermissionPolicy,
}

/// Linux identity assigned to the only app currently allowed to receive the
/// User Files root. The process owner and the Data-root provisioner share this
/// constant so storage ownership is checked without a user namespace.
pub const USER_FILES_APP_UID: u32 = 65_532;
pub const USER_FILES_APP_GID: u32 = 65_532;

/// Linux identity assigned to the isolated Notes application process.
pub const NOTES_APP_ID: &str = "org.nagi.notes";
pub const NOTES_APP_UID: u32 = 65_531;
pub const NOTES_APP_GID: u32 = 65_531;

/// Linux identity assigned by C3 to the isolated Settings application.
pub const SETTINGS_APP_ID: &str = "org.nagi.settings";
pub const SETTINGS_APP_UID: u32 = 65_530;
pub const SETTINGS_APP_GID: u32 = 65_530;

/// Linux identity assigned by C3 to the isolated Calendar application.
pub const CALENDAR_APP_ID: &str = "org.nagi.calendar";
pub const CALENDAR_APP_UID: u32 = 65_529;
pub const CALENDAR_APP_GID: u32 = 65_529;

/// Linux identity of the isolated Terminal application.
pub const TERMINAL_APP_ID: &str = "org.nagi.terminal";
pub const TERMINAL_APP_UID: u32 = 65_528;
pub const TERMINAL_APP_GID: u32 = 65_528;

/// Current terminal or live state of the startup attachment owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProfileVolumeNotesOwnerStatus {
    Pending,
    Verified,
    Revoked,
    Ended,
}

/// A fail-closed bundle or owner-state rejection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProfileVolumeNotesOwnerError {
    Unavailable,
    CallerMismatch,
    ProfileMismatch,
    ForeignAttachment,
    Revoked,
    Ended,
}

impl fmt::Display for ProfileVolumeNotesOwnerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "verified profile-volume Notes attachment is unavailable",
            Self::CallerMismatch => "Notes caller does not match the live identity",
            Self::ProfileMismatch => "Notes profile does not match the verified attachment",
            Self::ForeignAttachment => "Notes bundle belongs to another attachment",
            Self::Revoked => "profile-volume Notes attachment was revoked",
            Self::Ended => "profile-volume Notes attachment has ended",
        })
    }
}

impl std::error::Error for ProfileVolumeNotesOwnerError {}

struct VerifiedProfileVolumeAttachment {
    kind: AppStorageKind,
    principal_id: String,
    profile_id: String,
    object_directory: OwnedFd,
    object_id: Option<ObjectId>,
    #[cfg(target_os = "linux")]
    app_process_directory: Option<OwnedFd>,
    #[cfg(target_os = "linux")]
    allow_initial_index: bool,
    lifecycle: Mutex<AttachmentLifecycle>,
}

struct AttachmentLifecycle {
    status: AttachmentStatus,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AttachmentStatus {
    Active,
    Revoked,
    Ended,
}

impl VerifiedProfileVolumeAttachment {
    #[cfg(any(test, target_os = "linux"))]
    fn new(
        kind: AppStorageKind,
        principal_id: impl Into<String>,
        profile_id: impl Into<String>,
        object_directory: OwnedFd,
        object_id: Option<ObjectId>,
    ) -> Self {
        Self {
            kind,
            principal_id: principal_id.into(),
            profile_id: profile_id.into(),
            object_directory,
            object_id,
            #[cfg(target_os = "linux")]
            app_process_directory: None,
            #[cfg(target_os = "linux")]
            allow_initial_index: false,
            lifecycle: Mutex::new(AttachmentLifecycle {
                status: AttachmentStatus::Active,
            }),
        }
    }

    fn lifecycle(
        &self,
    ) -> Result<MutexGuard<'_, AttachmentLifecycle>, ProfileVolumeNotesOwnerError> {
        self.lifecycle
            .lock()
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)
    }

    fn terminate(&self, status: AttachmentStatus) -> Result<(), ProfileVolumeNotesOwnerError> {
        self.lifecycle()?.status = status;
        Ok(())
    }
}

enum OwnerState {
    Pending,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Verified(Arc<VerifiedProfileVolumeAttachment>),
    Revoked,
    Ended,
}

/// A-owned state for one selected profile-volume attachment.
///
/// This owner instance is also the storage namespace key: do not merge
/// attachments by PrincipalId/ProfileId alone. Reopening the same logical root
/// must reuse this owner, while another trust domain gets a separate owner.
pub struct ProfileVolumeAppOwner {
    kind: AppStorageKind,
    state: OwnerState,
}

pub type ProfileVolumeNotesOwner = ProfileVolumeAppOwner;

impl ProfileVolumeAppOwner {
    /// Start fail closed until the selected-profile-volume source is wired.
    pub const fn pending() -> Self {
        Self::pending_for(AppStorageKind::Notes)
    }

    pub const fn pending_for(kind: AppStorageKind) -> Self {
        Self {
            kind,
            state: OwnerState::Pending,
        }
    }

    pub const fn kind(&self) -> AppStorageKind {
        self.kind
    }

    /// Volume Manager entry point for the boot-selected Linux Data mount.
    /// PID 1 supplies claims from its live C1 Session while holding the
    /// Session effect guard. The mount ID is checked live; the selected-data
    /// digest is used only for the durable Notes app-root identity record.
    #[cfg(target_os = "linux")]
    pub fn attach_linux_profile(
        &mut self,
        data_root: &impl std::os::fd::AsFd,
        mount_id: u64,
        selected_data_identity_sha256: &[u8; 32],
        user: nagi_model::UserId,
        profile: &str,
        principal: &str,
    ) -> Result<(), ProfileVolumeNotesOwnerError> {
        use ProfileVolumeNotesOwnerError::{Ended, ForeignAttachment, Revoked, Unavailable};
        match self.state {
            OwnerState::Pending => {}
            OwnerState::Verified(_) => return Err(ForeignAttachment),
            OwnerState::Revoked => return Err(Revoked),
            OwnerState::Ended => return Err(Ended),
        }
        let (directory, object, allow_initial_index, app_process_directory) =
            if self.kind == AppStorageKind::UserFiles {
                let directory = linux_data::reserve_files_root(
                    data_root,
                    mount_id,
                    selected_data_identity_sha256,
                    user,
                    profile,
                    principal,
                )
                .map_err(|_| Unavailable)?;
                (directory, None, false, None)
            } else {
                let (directory, object, allow_initial_index, app_process_directory) =
                    linux_data::reserve(
                        data_root,
                        mount_id,
                        selected_data_identity_sha256,
                        user,
                        profile,
                        principal,
                        self.kind,
                    )
                    .map_err(|_| Unavailable)?;
                (
                    directory,
                    Some(object),
                    allow_initial_index,
                    app_process_directory,
                )
            };
        let mut attachment =
            VerifiedProfileVolumeAttachment::new(self.kind, principal, profile, directory, object);
        attachment.allow_initial_index = allow_initial_index;
        #[cfg(target_os = "linux")]
        {
            attachment.app_process_directory = app_process_directory;
        }
        self.state = OwnerState::Verified(Arc::new(attachment));
        Ok(())
    }

    pub fn status(&self) -> ProfileVolumeNotesOwnerStatus {
        match self.state {
            OwnerState::Pending => ProfileVolumeNotesOwnerStatus::Pending,
            OwnerState::Verified(_) => ProfileVolumeNotesOwnerStatus::Verified,
            OwnerState::Revoked => ProfileVolumeNotesOwnerStatus::Revoked,
            OwnerState::Ended => ProfileVolumeNotesOwnerStatus::Ended,
        }
    }

    /// Issue a consumer capability only from the owner's existing verified
    /// attachment. The attachment already binds the scope, retained FD, and
    /// reserved Notes ObjectId; this method accepts no path, FD, ID, or
    /// caller-supplied metadata. The Notes consumer separately binds the
    /// bundle to the live C1 identity and C2-sealed caller.
    pub fn issue_bundle(&self) -> Result<ProfileVolumeNotesBundle, ProfileVolumeNotesOwnerError> {
        if self.kind == AppStorageKind::UserFiles {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        self.issue_active_attachment()
    }

    #[cfg(target_os = "linux")]
    pub fn issue_files_root(&self) -> Result<ProfileFilesRoot, ProfileVolumeNotesOwnerError> {
        if self.kind != AppStorageKind::UserFiles {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        self.issue_active_attachment().map(ProfileFilesRoot)
    }

    /// Issue the Notes app's separate process data root from the same verified
    /// profile attachment. The existing opaque Notes object remains available
    /// only through `with_notes_object`.
    #[cfg(target_os = "linux")]
    pub fn issue_notes_app_process_root(
        &self,
    ) -> Result<ProfileVolumeNotesAppProcessRoot, ProfileVolumeNotesOwnerError> {
        if self.kind != AppStorageKind::Notes {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        let bundle = self.issue_active_attachment()?;
        Ok(ProfileVolumeNotesAppProcessRoot(Arc::clone(
            &bundle.attachment,
        )))
    }

    /// Issue the Settings, Calendar or Terminal process root from this exact verified
    /// profile attachment. Notes retains its dedicated root type and format.
    #[cfg(target_os = "linux")]
    pub fn issue_profile_app_process_root(
        &self,
    ) -> Result<ProfileVolumeAppProcessRoot, ProfileVolumeNotesOwnerError> {
        if !matches!(
            self.kind,
            AppStorageKind::Settings | AppStorageKind::Calendar | AppStorageKind::Terminal
        ) {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        let bundle = self.issue_active_attachment()?;
        Ok(ProfileVolumeAppProcessRoot(Arc::clone(&bundle.attachment)))
    }

    fn issue_active_attachment(
        &self,
    ) -> Result<ProfileVolumeNotesBundle, ProfileVolumeNotesOwnerError> {
        let attachment = match &self.state {
            OwnerState::Pending => return Err(ProfileVolumeNotesOwnerError::Unavailable),
            OwnerState::Verified(attachment) => attachment,
            OwnerState::Revoked => return Err(ProfileVolumeNotesOwnerError::Revoked),
            OwnerState::Ended => return Err(ProfileVolumeNotesOwnerError::Ended),
        };
        let lifecycle = attachment.lifecycle()?;
        if lifecycle.status != AttachmentStatus::Active {
            return Err(attachment_status_error(lifecycle.status));
        }
        drop(lifecycle);
        Ok(ProfileVolumeNotesBundle {
            attachment: Arc::clone(attachment),
        })
    }

    /// Revoke the current attachment. The lifecycle mutex serializes this
    /// transition with each consumer effect, so once revoke returns no new
    /// Notes effect can enter through an outstanding bundle.
    pub fn revoke(&mut self) -> Result<(), ProfileVolumeNotesOwnerError> {
        let old = std::mem::replace(&mut self.state, OwnerState::Ended);
        self.state = match old {
            OwnerState::Pending => OwnerState::Revoked,
            OwnerState::Verified(attachment) => {
                attachment.terminate(AttachmentStatus::Revoked)?;
                OwnerState::Revoked
            }
            OwnerState::Revoked => OwnerState::Revoked,
            OwnerState::Ended => OwnerState::Ended,
        };
        Ok(())
    }

    /// End the owner lifetime and invalidate all outstanding bundles.
    pub fn end(&mut self) -> Result<(), ProfileVolumeNotesOwnerError> {
        let old = std::mem::replace(&mut self.state, OwnerState::Ended);
        if let OwnerState::Verified(attachment) = old {
            attachment.terminate(AttachmentStatus::Ended)?;
        }
        Ok(())
    }

    /// Confirm that a bundle belongs to this exact attachment before an
    /// attachment-scoped lifecycle event is applied.
    pub fn revoke_bundle(
        &mut self,
        bundle: &ProfileVolumeNotesBundle,
    ) -> Result<(), ProfileVolumeNotesOwnerError> {
        match &self.state {
            OwnerState::Verified(attachment) if Arc::ptr_eq(attachment, &bundle.attachment) => {
                self.revoke()
            }
            OwnerState::Verified(_) => Err(ProfileVolumeNotesOwnerError::ForeignAttachment),
            OwnerState::Pending => Err(ProfileVolumeNotesOwnerError::Unavailable),
            OwnerState::Revoked => Err(ProfileVolumeNotesOwnerError::Revoked),
            OwnerState::Ended => Err(ProfileVolumeNotesOwnerError::Ended),
        }
    }

    #[cfg(test)]
    fn issue_for_claims(
        &self,
        principal_id: &str,
        profile_id: &str,
    ) -> Result<ProfileVolumeNotesBundle, ProfileVolumeNotesOwnerError> {
        let attachment = match &self.state {
            OwnerState::Pending => return Err(ProfileVolumeNotesOwnerError::Unavailable),
            OwnerState::Verified(attachment) => attachment,
            OwnerState::Revoked => return Err(ProfileVolumeNotesOwnerError::Revoked),
            OwnerState::Ended => return Err(ProfileVolumeNotesOwnerError::Ended),
        };
        let lifecycle = attachment.lifecycle()?;
        if lifecycle.status != AttachmentStatus::Active {
            return Err(attachment_status_error(lifecycle.status));
        }
        if principal_id != attachment.principal_id {
            return Err(ProfileVolumeNotesOwnerError::CallerMismatch);
        }
        if profile_id != attachment.profile_id {
            return Err(ProfileVolumeNotesOwnerError::ProfileMismatch);
        }
        drop(lifecycle);
        Ok(ProfileVolumeNotesBundle {
            attachment: Arc::clone(attachment),
        })
    }

    #[cfg(test)]
    fn verified_fixture(
        principal_id: impl Into<String>,
        profile_id: impl Into<String>,
        object_directory: OwnedFd,
        notes_object_id: ObjectId,
    ) -> Self {
        Self::verified_fixture_for(
            AppStorageKind::Notes,
            principal_id,
            profile_id,
            object_directory,
            notes_object_id,
        )
    }

    #[cfg(test)]
    fn verified_fixture_for(
        kind: AppStorageKind,
        principal_id: impl Into<String>,
        profile_id: impl Into<String>,
        object_directory: OwnedFd,
        notes_object_id: ObjectId,
    ) -> Self {
        Self {
            kind,
            state: OwnerState::Verified(Arc::new(VerifiedProfileVolumeAttachment::new(
                kind,
                principal_id,
                profile_id,
                object_directory,
                Some(notes_object_id),
            ))),
        }
    }
}

/// Storage attachments owned together for one interactive Session.
pub struct AppStorageOwners {
    notes: ProfileVolumeAppOwner,
    settings: ProfileVolumeAppOwner,
    calendar: ProfileVolumeAppOwner,
    terminal: ProfileVolumeAppOwner,
    user_files: ProfileVolumeAppOwner,
    notifications: ProfileVolumeAppOwner,
    activity: ProfileVolumeAppOwner,
    logical_sessions: ProfileVolumeAppOwner,
    permission_policy: ProfileVolumeAppOwner,
}

impl AppStorageOwners {
    pub fn pending() -> Self {
        Self {
            notes: ProfileVolumeAppOwner::pending_for(AppStorageKind::Notes),
            settings: ProfileVolumeAppOwner::pending_for(AppStorageKind::Settings),
            calendar: ProfileVolumeAppOwner::pending_for(AppStorageKind::Calendar),
            terminal: ProfileVolumeAppOwner::pending_for(AppStorageKind::Terminal),
            user_files: ProfileVolumeAppOwner::pending_for(AppStorageKind::UserFiles),
            notifications: ProfileVolumeAppOwner::pending_for(AppStorageKind::Notifications),
            activity: ProfileVolumeAppOwner::pending_for(AppStorageKind::Activity),
            logical_sessions: ProfileVolumeAppOwner::pending_for(AppStorageKind::LogicalSessions),
            permission_policy: ProfileVolumeAppOwner::pending_for(AppStorageKind::PermissionPolicy),
        }
    }

    pub fn notes(&self) -> &ProfileVolumeAppOwner {
        &self.notes
    }

    pub fn settings(&self) -> &ProfileVolumeAppOwner {
        &self.settings
    }

    pub fn calendar(&self) -> &ProfileVolumeAppOwner {
        &self.calendar
    }

    pub fn terminal(&self) -> &ProfileVolumeAppOwner {
        &self.terminal
    }

    pub fn user_files(&mut self) -> &mut ProfileVolumeAppOwner {
        &mut self.user_files
    }

    /// The notification store is attached lazily by its same-Session PID 1 owner.
    pub fn notifications(&mut self) -> &mut ProfileVolumeAppOwner {
        &mut self.notifications
    }

    /// The authenticated Desktop owner attaches the Activity snapshot lazily.
    pub fn activity(&mut self) -> &mut ProfileVolumeAppOwner {
        &mut self.activity
    }

    /// The authenticated Desktop owner attaches logical-session storage lazily.
    pub fn logical_sessions(&mut self) -> &mut ProfileVolumeAppOwner {
        &mut self.logical_sessions
    }

    pub fn permission_policy(&mut self) -> &mut ProfileVolumeAppOwner {
        &mut self.permission_policy
    }

    pub fn owners_mut(&mut self) -> [&mut ProfileVolumeAppOwner; 4] {
        [
            &mut self.notes,
            &mut self.settings,
            &mut self.calendar,
            &mut self.terminal,
        ]
    }

    pub fn revoke(&mut self) -> Result<(), ProfileVolumeNotesOwnerError> {
        self.apply_to_all(ProfileVolumeAppOwner::revoke)
    }

    pub fn end(&mut self) -> Result<(), ProfileVolumeNotesOwnerError> {
        self.apply_to_all(ProfileVolumeAppOwner::end)
    }

    /// End every owner and start pending ones for the next Session.
    ///
    /// Terminal storage that could not be ended does not stop the other apps.
    /// Its owner stays ended instead, so Terminal storage is refused for as
    /// long as these owners live. Any other failure is returned as before.
    pub fn end_for_next_session(&mut self) -> Result<(), ProfileVolumeNotesOwnerError> {
        let terminal_refused = self.terminal_is_refused() || self.terminal.end().is_err();
        self.end()?;
        let ended = std::mem::replace(self, Self::pending());
        if terminal_refused {
            self.terminal = ended.terminal;
        }
        Ok(())
    }

    /// Whether an earlier Session's Terminal storage could not be ended.
    pub fn terminal_is_refused(&self) -> bool {
        self.terminal.status() == ProfileVolumeNotesOwnerStatus::Ended
    }

    fn apply_to_all(
        &mut self,
        transition: fn(&mut ProfileVolumeAppOwner) -> Result<(), ProfileVolumeNotesOwnerError>,
    ) -> Result<(), ProfileVolumeNotesOwnerError> {
        let mut result = Ok(());
        for owner in self.owners_mut() {
            // Attempt every transition even when one owner fails closed.
            result = result.and(transition(owner));
        }
        result
            .and(transition(&mut self.user_files))
            .and(transition(&mut self.notifications))
            .and(transition(&mut self.activity))
            .and(transition(&mut self.logical_sessions))
            .and(transition(&mut self.permission_policy))
    }
}

impl Drop for ProfileVolumeAppOwner {
    fn drop(&mut self) {
        let old = std::mem::replace(&mut self.state, OwnerState::Ended);
        if let OwnerState::Verified(attachment) = old {
            let _ = attachment.terminate(AttachmentStatus::Ended);
        }
    }
}

/// Opaque consumer capability tying one retained FD and reserved Notes
/// ObjectId to the same verified profile-volume attachment.
///
/// There is intentionally no public constructor or deserializer. The Linux
/// Notes codec uses the reserved object through an owner-scoped view.
pub struct ProfileVolumeNotesBundle {
    attachment: Arc<VerifiedProfileVolumeAttachment>,
}

impl ProfileVolumeNotesBundle {
    pub fn kind(&self) -> AppStorageKind {
        self.attachment.kind
    }

    pub fn validate_kind(
        &self,
        expected: AppStorageKind,
    ) -> Result<(), ProfileVolumeNotesOwnerError> {
        if self.kind() != expected {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        Ok(())
    }

    pub fn principal_id(&self) -> &str {
        &self.attachment.principal_id
    }

    pub fn profile_id(&self) -> &str {
        &self.attachment.profile_id
    }

    pub fn notes_object_id(&self) -> ObjectId {
        self.object_id()
    }

    pub fn object_id(&self) -> ObjectId {
        self.attachment
            .object_id
            .expect("object bundle has a reserved ObjectId")
    }

    /// A new reservation permits the codec to create its initial index.
    /// The codec also checks its durable initialization marker.
    #[cfg(target_os = "linux")]
    pub fn allows_initial_index(&self) -> bool {
        self.attachment.allow_initial_index
    }

    /// Compare the bundle's stored scope labels with values obtained from the
    /// canonical C1 identity. This comparison does not authenticate caller
    /// input; the Notes consumer must also validate that identity and its C2
    /// caller before opening or using the bundle.
    pub fn validate_scope(
        &self,
        principal_id: &str,
        profile_id: &str,
    ) -> Result<(), ProfileVolumeNotesOwnerError> {
        if principal_id != self.attachment.principal_id {
            return Err(ProfileVolumeNotesOwnerError::CallerMismatch);
        }
        if profile_id != self.attachment.profile_id {
            return Err(ProfileVolumeNotesOwnerError::ProfileMismatch);
        }
        self.with_active(|| ())?;
        Ok(())
    }

    /// Check that the profile directory and the retained Data root are on
    /// the same Linux mount. The Volume Manager still supplies the profile
    /// mapping and reservation from its own authority.
    #[cfg(target_os = "linux")]
    pub fn validate_data_mount(
        &self,
        data_root: impl std::os::fd::AsFd,
        selected_mount_id: u64,
    ) -> Result<(), ProfileVolumeNotesOwnerError> {
        self.with_active(|| {
            use ProfileVolumeNotesOwnerError::ForeignAttachment;

            linux_data::require_same_mount(&data_root, selected_mount_id)
                .map_err(|_| ForeignAttachment)?;
            linux_data::require_same_mount(&self.attachment.object_directory, selected_mount_id)
                .map_err(|_| ForeignAttachment)?;
            Ok(())
        })?
    }

    /// Run an entire consumer operation while serialized against revoke/end.
    /// This does not replace C1's live Session effect lease.
    pub fn with_active<R>(
        &self,
        operation: impl FnOnce() -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError> {
        let lifecycle = self.attachment.lifecycle()?;
        if lifecycle.status != AttachmentStatus::Active {
            return Err(attachment_status_error(lifecycle.status));
        }
        Ok(operation())
    }

    #[cfg(test)]
    fn duplicate_object_directory(&self) -> Result<OwnedFd, ProfileVolumeNotesOwnerError> {
        self.with_duplicated_object_directory(|directory| directory)
    }

    // Internal FD handoff for owner-scoped providers and process roots.
    fn with_duplicated_object_directory<R>(
        &self,
        operation: impl FnOnce(OwnedFd) -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError> {
        let lifecycle = self.attachment.lifecycle()?;
        if lifecycle.status != AttachmentStatus::Active {
            return Err(attachment_status_error(lifecycle.status));
        }
        let directory = fcntl_dupfd_cloexec(&self.attachment.object_directory, 0)
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
        Ok(operation(directory))
    }

    /// Run one complete Notes operation on the reserved index while the
    /// owner attachment is active. The caller holds the matching C1 lease.
    ///
    /// ```compile_fail
    /// use nagi_profile_volume_notes_owner::ProfileVolumeNotesBundle;
    /// use std::{os::fd::AsFd, time::Duration};
    /// fn retain_descriptor(bundle: &ProfileVolumeNotesBundle) {
    ///     bundle.with_notes_object(Duration::from_secs(1), |object| {
    ///         object.as_fd().try_clone_to_owned().unwrap()
    ///     }).unwrap();
    /// }
    /// ```
    /// ```compile_fail
    /// use nagi_profile_volume_notes_owner::{NotesObject, ProfileVolumeNotesBundle};
    /// use std::time::Duration;
    /// fn retain_object(bundle: &ProfileVolumeNotesBundle) -> NotesObject<'static> {
    ///     bundle.with_notes_object(Duration::from_secs(1), |object| object).unwrap()
    /// }
    /// ```
    #[cfg(target_os = "linux")]
    pub fn with_notes_object<R>(
        &self,
        io_budget: std::time::Duration,
        operation: impl for<'owner> FnOnce(NotesObject<'owner>) -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError> {
        self.validate_kind(AppStorageKind::Notes)?;
        self.with_active(|| {
            operation(NotesObject::new(
                &self.attachment.object_directory,
                self.notes_object_id(),
                self.attachment.allow_initial_index,
                io_budget,
            ))
        })
    }

    /// Issue the app-specific directory capability separately from the
    /// reserved Notes object. It is bound to this exact active attachment and
    /// accepts no path or caller-provided directory.
    #[cfg(target_os = "linux")]
    pub fn notes_app_process_root(
        &self,
    ) -> Result<ProfileVolumeNotesAppProcessRoot, ProfileVolumeNotesOwnerError> {
        self.validate_kind(AppStorageKind::Notes)?;
        self.with_active(|| ProfileVolumeNotesAppProcessRoot(Arc::clone(&self.attachment)))
    }

    #[cfg(test)]
    fn same_attachment(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.attachment, &other.attachment)
    }
}

/// Owner-issued root for the Notes application process. It is distinct from
/// the C1-owned reserved Notes object and remains invalid after revoke/end.
#[cfg(target_os = "linux")]
pub struct ProfileVolumeNotesAppProcessRoot(Arc<VerifiedProfileVolumeAttachment>);

#[cfg(target_os = "linux")]
impl ProfileVolumeNotesAppProcessRoot {
    pub fn validate_scope(
        &self,
        principal: &str,
        profile: &str,
        selected_data: impl std::os::fd::AsFd,
        mount_id: u64,
    ) -> Result<(), ProfileVolumeNotesOwnerError> {
        if principal != self.0.principal_id {
            return Err(ProfileVolumeNotesOwnerError::CallerMismatch);
        }
        if profile != self.0.profile_id {
            return Err(ProfileVolumeNotesOwnerError::ProfileMismatch);
        }
        let lifecycle = self.0.lifecycle()?;
        if lifecycle.status != AttachmentStatus::Active {
            return Err(attachment_status_error(lifecycle.status));
        }
        linux_data::require_same_mount(&selected_data, mount_id)
            .and_then(|()| {
                let directory = self
                    .0
                    .app_process_directory
                    .as_ref()
                    .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
                linux_data::require_same_mount(directory, mount_id)
            })
            .map_err(|_| ProfileVolumeNotesOwnerError::ForeignAttachment)
    }

    /// Duplicate the exact Notes app root for the one canonical product ID.
    /// The C3 process owner retains this capability until exact child reap.
    #[doc(hidden)]
    pub fn duplicate_directory_for_app_process(
        &self,
        app_id: &nagi_model::AppId,
    ) -> Result<OwnedFd, ProfileVolumeNotesOwnerError> {
        let notes_app = nagi_model::AppId::from_identifier(NOTES_APP_ID.as_bytes());
        if app_id != &notes_app {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        let lifecycle = self.0.lifecycle()?;
        if lifecycle.status != AttachmentStatus::Active {
            return Err(attachment_status_error(lifecycle.status));
        }
        let directory = self
            .0
            .app_process_directory
            .as_ref()
            .ok_or(ProfileVolumeNotesOwnerError::Unavailable)?;
        fcntl_dupfd_cloexec(directory, 0).map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)
    }
}

/// Owner-issued process root for the canonical Settings, Calendar or Terminal app.
/// The attached AppStorageKind selects both the root namespace and AppId.
#[cfg(target_os = "linux")]
pub struct ProfileVolumeAppProcessRoot(Arc<VerifiedProfileVolumeAttachment>);

#[cfg(target_os = "linux")]
impl ProfileVolumeAppProcessRoot {
    pub fn kind(&self) -> AppStorageKind {
        self.0.kind
    }

    pub fn validate_scope(
        &self,
        principal: &str,
        profile: &str,
        selected_data: impl std::os::fd::AsFd,
        mount_id: u64,
    ) -> Result<(), ProfileVolumeNotesOwnerError> {
        if principal != self.0.principal_id {
            return Err(ProfileVolumeNotesOwnerError::CallerMismatch);
        }
        if profile != self.0.profile_id {
            return Err(ProfileVolumeNotesOwnerError::ProfileMismatch);
        }
        if !matches!(
            self.0.kind,
            AppStorageKind::Settings | AppStorageKind::Calendar | AppStorageKind::Terminal
        ) {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        let lifecycle = self.0.lifecycle()?;
        if lifecycle.status != AttachmentStatus::Active {
            return Err(attachment_status_error(lifecycle.status));
        }
        let directory = self
            .0
            .app_process_directory
            .as_ref()
            .ok_or(ProfileVolumeNotesOwnerError::Unavailable)?;
        linux_data::require_same_mount(&selected_data, mount_id)
            .and_then(|()| linux_data::require_same_mount(directory, mount_id))
            .map_err(|_| ProfileVolumeNotesOwnerError::ForeignAttachment)
    }

    /// Duplicate the one canonical process root selected by this attachment.
    /// Callers cannot supply a path, UID, GID, or arbitrary AppId.
    #[doc(hidden)]
    pub fn duplicate_directory_for_app_process(
        &self,
        app_id: &nagi_model::AppId,
    ) -> Result<OwnedFd, ProfileVolumeNotesOwnerError> {
        let (expected_app_id, uid, gid) = match self.0.kind {
            AppStorageKind::Settings => (
                nagi_model::AppId::from_identifier(SETTINGS_APP_ID.as_bytes()),
                SETTINGS_APP_UID,
                SETTINGS_APP_GID,
            ),
            AppStorageKind::Calendar => (
                nagi_model::AppId::from_identifier(CALENDAR_APP_ID.as_bytes()),
                CALENDAR_APP_UID,
                CALENDAR_APP_GID,
            ),
            AppStorageKind::Terminal => (
                nagi_model::AppId::from_identifier(TERMINAL_APP_ID.as_bytes()),
                TERMINAL_APP_UID,
                TERMINAL_APP_GID,
            ),
            _ => return Err(ProfileVolumeNotesOwnerError::ForeignAttachment),
        };
        if app_id != &expected_app_id {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        let lifecycle = self.0.lifecycle()?;
        if lifecycle.status != AttachmentStatus::Active {
            return Err(attachment_status_error(lifecycle.status));
        }
        let directory = self
            .0
            .app_process_directory
            .as_ref()
            .ok_or(ProfileVolumeNotesOwnerError::Unavailable)?;
        let metadata =
            rustix::fs::fstat(directory).map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
        if metadata.st_uid != uid || metadata.st_gid != gid || metadata.st_mode & 0o777 != 0o700 {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }
        fcntl_dupfd_cloexec(directory, 0).map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)
    }
}

/// A private User Files directory, with no object reservation.
#[cfg(target_os = "linux")]
pub struct ProfileFilesRoot(ProfileVolumeNotesBundle);

#[cfg(target_os = "linux")]
impl ProfileFilesRoot {
    pub fn validate_scope(
        &self,
        principal: &str,
        profile: &str,
        selected_data: impl std::os::fd::AsFd,
        mount_id: u64,
    ) -> Result<(), ProfileVolumeNotesOwnerError> {
        self.0.validate_scope(principal, profile)?;
        self.0.validate_data_mount(selected_data, mount_id)
    }

    /// The trusted consumer invokes this only inside the matching C1 lease.
    /// The higher-ranked callback keeps the view and any opened file borrows
    /// from escaping this owner-checked effect.
    pub fn with_active_root<R>(
        &self,
        effect: impl for<'view> FnOnce(FilesRootView<'view>) -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError> {
        self.with_files_root(effect)
    }

    /// Duplicate the owner-selected User Files directory for the exact Files
    /// app process. Generic FilesRootView consumers remain descriptor-free;
    /// the C3 process owner retains this ProfileFilesRoot until exact child reap.
    #[doc(hidden)]
    pub fn duplicate_directory_for_app_process(
        &self,
        app_id: &nagi_model::AppId,
    ) -> Result<OwnedFd, ProfileVolumeNotesOwnerError> {
        let files_app = nagi_model::AppId::from_identifier(b"org.nagi.files");
        if app_id != &files_app {
            return Err(ProfileVolumeNotesOwnerError::ForeignAttachment);
        }

        self.0.with_duplicated_object_directory(|directory| {
            let mount_id = linux_data::mount_id(&directory)
                .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
            linux_data::require_same_mount(&directory, mount_id)
                .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
            Ok(directory)
        })?
    }
}

#[cfg(target_os = "linux")]
/// One owner callback for a complete Files service operation. The callback
/// should include the operation authorizer and all provider work. Calls on the
/// supplied view are scoped primitives and must not re-enter this scope.
///
/// The HRTB keeps the root view inside that one callback:
///
/// ```compile_fail
/// use nagi_profile_volume_notes_owner::{FilesRootScope, FilesRootView};
///
/// fn escape(scope: &impl FilesRootScope) -> FilesRootView<'static> {
///     scope.with_files_root(|view| view).unwrap()
/// }
/// ```
///
/// The consumer receives no raw descriptor:
///
/// ```compile_fail
/// use nagi_profile_volume_notes_owner::FilesRootScope;
///
/// fn keep_fd(scope: &impl FilesRootScope) {
///     scope.with_files_root(|view| {
///         let _fd = view.as_fd().try_clone_to_owned().unwrap();
///     }).unwrap();
/// }
/// ```
///
/// Open-file and open-directory views are also callback-scoped:
///
/// ```compile_fail
/// use nagi_profile_volume_notes_owner::{FilesRootDirView, FilesRootScope};
/// use std::path::Path;
///
/// fn escape_dir(scope: &impl FilesRootScope) -> FilesRootDirView<'static> {
///     scope.with_files_root(|view| {
///         view.with_open_dir(Path::new("."), |directory| Ok(directory)).unwrap()
///     }).unwrap()
/// }
/// ```
pub trait FilesRootScope {
    fn with_files_root<R>(
        &self,
        effect: impl for<'view> FnOnce(FilesRootView<'view>) -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError>;
}

#[cfg(target_os = "linux")]
impl FilesRootScope for ProfileFilesRoot {
    fn with_files_root<R>(
        &self,
        effect: impl for<'view> FnOnce(FilesRootView<'view>) -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError> {
        self.0.with_active(|| {
            let directory = &self.0.attachment.object_directory;
            let mount_id = linux_data::mount_id(directory)
                .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
            linux_data::require_same_mount(directory, mount_id)
                .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
            Ok(effect(FilesRootView::new(directory)))
        })?
    }
}

/// Maximum number of notification Profile slots on one Data volume.
pub const NOTIFICATION_PROFILE_SLOTS: usize = 32;

/// Hold the notification volume reservation gate while recording one update.
/// The callback sees only the number of other reserved slots, not their
/// identities, contents, or file descriptors.
#[cfg(target_os = "linux")]
pub fn with_notification_reservations<R>(
    data: &impl std::os::fd::AsFd,
    selected_mount_id: u64,
    current_profile: &str,
    limit: usize,
    write: impl FnOnce(usize) -> R,
) -> std::io::Result<R> {
    linux_data::with_notification_reservations(
        data,
        selected_mount_id,
        current_profile,
        limit,
        write,
    )
}

/// A typed, single-object Data provider kept behind its owner bundle.
pub struct ProfileSnapshotStorage {
    bundle: ProfileVolumeNotesBundle,
    provider: snapshot::DirectoryFdSnapshotStorage,
}

impl ProfileSnapshotStorage {
    /// Open the Notes object with backward-compatible raw-index reads. The
    /// same owner-reserved ObjectId is preserved; conditional replacements
    /// migrate its bytes into the revisioned snapshot envelope.
    pub fn open_notes(
        bundle: ProfileVolumeNotesBundle,
    ) -> Result<Self, ProfileVolumeNotesOwnerError> {
        bundle.validate_kind(AppStorageKind::Notes)?;
        let provider = bundle
            .with_duplicated_object_directory(|directory| {
                snapshot::DirectoryFdSnapshotStorage::new_notes_compatible(directory.into())
            })?
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
        Ok(Self { bundle, provider })
    }

    pub fn open_settings(
        bundle: ProfileVolumeNotesBundle,
    ) -> Result<Self, ProfileVolumeNotesOwnerError> {
        bundle.validate_kind(AppStorageKind::Settings)?;
        Self::open(bundle)
    }

    pub fn open_calendar(
        bundle: ProfileVolumeNotesBundle,
    ) -> Result<Self, ProfileVolumeNotesOwnerError> {
        bundle.validate_kind(AppStorageKind::Calendar)?;
        Self::open(bundle)
    }

    pub fn open_notifications(
        bundle: ProfileVolumeNotesBundle,
    ) -> Result<Self, ProfileVolumeNotesOwnerError> {
        bundle.validate_kind(AppStorageKind::Notifications)?;
        Self::open(bundle)
    }

    pub fn open_activity(
        bundle: ProfileVolumeNotesBundle,
    ) -> Result<Self, ProfileVolumeNotesOwnerError> {
        bundle.validate_kind(AppStorageKind::Activity)?;
        Self::open(bundle)
    }

    pub fn open_logical_sessions(
        bundle: ProfileVolumeNotesBundle,
    ) -> Result<Self, ProfileVolumeNotesOwnerError> {
        bundle.validate_kind(AppStorageKind::LogicalSessions)?;
        Self::open(bundle)
    }

    pub fn open_permission_policy(
        bundle: ProfileVolumeNotesBundle,
    ) -> Result<Self, ProfileVolumeNotesOwnerError> {
        bundle.validate_kind(AppStorageKind::PermissionPolicy)?;
        Self::open(bundle)
    }

    /// Claim the one permitted initialization of the reserved Calendar object.
    /// A claim survives an uncertain first write, so missing data stays fenced.
    #[cfg(target_os = "linux")]
    pub fn claim_calendar_initialization(&self) -> Result<bool, ProfileVolumeNotesOwnerError> {
        use rustix::fs::{openat, Mode, OFlags};
        use rustix::io::Errno;
        use std::fs::File;

        self.bundle.validate_kind(AppStorageKind::Calendar)?;
        if !self.bundle.allows_initial_index() {
            return Ok(false);
        }
        self.bundle.with_duplicated_object_directory(|directory| {
            let directory = File::from(directory);
            let marker = match openat(
                &directory,
                ".calendar-initialization-v1",
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            ) {
                Ok(marker) => File::from(marker),
                Err(Errno::EXIST) => return Ok(false),
                Err(_) => return Err(ProfileVolumeNotesOwnerError::Unavailable),
            };
            marker
                .sync_all()
                .and_then(|()| directory.sync_all())
                .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
            Ok(true)
        })?
    }

    fn open(bundle: ProfileVolumeNotesBundle) -> Result<Self, ProfileVolumeNotesOwnerError> {
        let provider = bundle
            .with_duplicated_object_directory(|directory| {
                snapshot::DirectoryFdSnapshotStorage::new(directory.into())
            })?
            .map_err(|_| ProfileVolumeNotesOwnerError::Unavailable)?;
        Ok(Self { bundle, provider })
    }

    /// The composing caller holds its exact live Session throughout this callback.
    pub fn with_active_snapshot<R>(
        &mut self,
        operation: impl FnOnce(
            ObjectId,
            &mut dyn SnapshotStorage<Error = SingleObjectSnapshotStorageError<SnapshotStorageError>>,
        ) -> R,
    ) -> Result<R, ProfileVolumeNotesOwnerError> {
        let object = self.bundle.object_id();
        self.bundle.with_active(|| {
            snapshot::with_single_object_snapshot_storage(&mut self.provider, object, |view| {
                operation(object, view)
            })
        })
    }
}

fn attachment_status_error(status: AttachmentStatus) -> ProfileVolumeNotesOwnerError {
    match status {
        AttachmentStatus::Active => unreachable!("active status passed to terminal mapper"),
        AttachmentStatus::Revoked => ProfileVolumeNotesOwnerError::Revoked,
        AttachmentStatus::Ended => ProfileVolumeNotesOwnerError::Ended,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use std::fs::{self, File};
    use std::io::Read;
    use std::os::fd::OwnedFd;
    #[cfg(target_os = "linux")]
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    #[cfg(target_os = "linux")]
    use std::path::PathBuf;
    #[cfg(target_os = "linux")]
    use std::sync::atomic::{AtomicU64, Ordering};

    #[cfg(target_os = "linux")]
    static NEXT_FILES_ROOT_FIXTURE: AtomicU64 = AtomicU64::new(1);

    fn fixture_owner(profile_id: &str) -> (ProfileVolumeNotesOwner, UnixStream) {
        let (directory, peer) = UnixStream::pair().unwrap();
        let directory: OwnedFd = directory.into();
        let owner = ProfileVolumeNotesOwner::verified_fixture(
            "principal_notes_owner_test",
            profile_id,
            directory,
            ObjectId(0x4e4f_5445),
        );
        (owner, peer)
    }

    fn issue_fixture(
        owner: &ProfileVolumeNotesOwner,
        profile_id: &str,
    ) -> Result<ProfileVolumeNotesBundle, ProfileVolumeNotesOwnerError> {
        owner.issue_for_claims("principal_notes_owner_test", profile_id)
    }

    #[test]
    fn settings_and_calendar_process_identities_match_c3_assignment() {
        assert_eq!(NOTES_APP_ID, "org.nagi.notes");
        assert_eq!((NOTES_APP_UID, NOTES_APP_GID), (65_531, 65_531));
        assert_eq!(SETTINGS_APP_ID, "org.nagi.settings");
        assert_eq!((SETTINGS_APP_UID, SETTINGS_APP_GID), (65_530, 65_530));
        assert_eq!(CALENDAR_APP_ID, "org.nagi.calendar");
        assert_eq!((CALENDAR_APP_UID, CALENDAR_APP_GID), (65_529, 65_529));
        assert_ne!(SETTINGS_APP_UID, CALENDAR_APP_UID);
        assert_ne!(SETTINGS_APP_GID, CALENDAR_APP_GID);
        assert_eq!(TERMINAL_APP_ID, "org.nagi.terminal");
        assert_eq!((TERMINAL_APP_UID, TERMINAL_APP_GID), (65_528, 65_528));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn notes_app_process_root_is_bound_to_canonical_app_and_attachment_lifecycle() {
        use std::fs::{self, DirBuilder};
        use std::os::fd::OwnedFd;
        use std::os::unix::fs::DirBuilderExt;

        let path =
            std::env::temp_dir().join(format!("nagi-notes-root-capability-{}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        let directory = std::fs::File::open(&path).unwrap();
        let object_directory: OwnedFd = directory.try_clone().unwrap().into();
        let directory: OwnedFd = directory.into();
        let mut attachment = VerifiedProfileVolumeAttachment::new(
            AppStorageKind::Notes,
            "principal_notes_owner_test",
            "profile_notes_owner_test",
            object_directory,
            Some(ObjectId(0x4e4f_5445)),
        );
        attachment.app_process_directory = Some(directory);
        let root = ProfileVolumeNotesAppProcessRoot(Arc::new(attachment));
        let notes_app = nagi_model::AppId::from_identifier(b"org.nagi.notes");
        let other_app = nagi_model::AppId::from_identifier(b"org.nagi.files");

        let duplicate = root
            .duplicate_directory_for_app_process(&notes_app)
            .unwrap();
        assert!(root
            .duplicate_directory_for_app_process(&other_app)
            .is_err());
        drop(duplicate);
        root.0.lifecycle.lock().unwrap().status = AttachmentStatus::Revoked;
        assert!(matches!(
            root.duplicate_directory_for_app_process(&notes_app),
            Err(ProfileVolumeNotesOwnerError::Revoked)
        ));
        drop(root);
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn pending_owner_fails_closed_without_a_bundle() {
        let owner = ProfileVolumeNotesOwner::pending();
        assert_eq!(owner.status(), ProfileVolumeNotesOwnerStatus::Pending);
        assert!(matches!(
            owner.issue_bundle(),
            Err(ProfileVolumeNotesOwnerError::Unavailable)
        ));
    }

    #[test]
    fn wrong_profile_is_rejected_before_bundle_issuance() {
        let (owner, _peer) = fixture_owner("profile_notes_owner_test");
        assert!(matches!(
            issue_fixture(&owner, "profile_notes_other"),
            Err(ProfileVolumeNotesOwnerError::ProfileMismatch)
        ));
    }

    #[test]
    fn consumer_scope_comparison_rejects_foreign_principal_and_profile() {
        let (owner, _peer) = fixture_owner("profile_notes_owner_test");
        let bundle = issue_fixture(&owner, "profile_notes_owner_test").unwrap();

        assert!(matches!(
            bundle.validate_scope("principal_other", "profile_notes_owner_test"),
            Err(ProfileVolumeNotesOwnerError::CallerMismatch)
        ));
        assert!(matches!(
            bundle.validate_scope("principal_notes_owner_test", "profile_notes_other"),
            Err(ProfileVolumeNotesOwnerError::ProfileMismatch)
        ));
    }

    #[test]
    fn bundle_rejects_a_different_storage_kind() {
        let (directory, _peer) = UnixStream::pair().unwrap();
        let owner = ProfileVolumeAppOwner::verified_fixture_for(
            AppStorageKind::Calendar,
            "principal_notes_owner_test",
            "profile_notes_owner_test",
            directory.into(),
            ObjectId(0x4e4f_5445),
        );
        let bundle = issue_fixture(&owner, "profile_notes_owner_test").unwrap();
        assert_eq!(bundle.kind(), AppStorageKind::Calendar);
        assert_eq!(bundle.object_id(), ObjectId(0x4e4f_5445));
        assert_eq!(bundle.validate_kind(AppStorageKind::Calendar), Ok(()));
        assert_eq!(
            bundle.validate_kind(AppStorageKind::Notes),
            Err(ProfileVolumeNotesOwnerError::ForeignAttachment)
        );
    }

    #[test]
    fn foreign_attachment_cannot_revoke_or_impersonate_another_owner() {
        let (mut first_owner, _first_peer) = fixture_owner("profile_notes_owner_test");
        let (second_owner, _second_peer) = fixture_owner("profile_notes_owner_test");
        let first_bundle = issue_fixture(&first_owner, "profile_notes_owner_test").unwrap();
        let second_bundle = issue_fixture(&second_owner, "profile_notes_owner_test").unwrap();

        // ObjectIds are namespace-local; an identical label cannot join two
        // independently retained roots into one attachment.
        assert_eq!(
            first_bundle.notes_object_id(),
            second_bundle.notes_object_id()
        );
        assert!(!first_bundle.same_attachment(&second_bundle));
        assert!(matches!(
            first_owner.revoke_bundle(&second_bundle),
            Err(ProfileVolumeNotesOwnerError::ForeignAttachment)
        ));
        assert_eq!(
            first_owner.status(),
            ProfileVolumeNotesOwnerStatus::Verified
        );
        assert_eq!(
            second_owner.status(),
            ProfileVolumeNotesOwnerStatus::Verified
        );
    }

    #[test]
    fn same_user_profile_distinct_attachments_have_distinct_roots() {
        let (first_owner, _first_peer) = fixture_owner("profile_notes_owner_test");
        let (second_owner, _second_peer) = fixture_owner("profile_notes_owner_test");
        let first_bundle = issue_fixture(&first_owner, "profile_notes_owner_test").unwrap();
        let second_bundle = issue_fixture(&second_owner, "profile_notes_owner_test").unwrap();
        let first_fd = first_bundle.duplicate_object_directory().unwrap();
        let second_fd = second_bundle.duplicate_object_directory().unwrap();
        let first_stat = rustix::fs::fstat(&first_fd).unwrap();
        let second_stat = rustix::fs::fstat(&second_fd).unwrap();

        assert_eq!(first_bundle.principal_id(), second_bundle.principal_id());
        assert_eq!(first_bundle.profile_id(), second_bundle.profile_id());
        assert!(!first_bundle.same_attachment(&second_bundle));
        assert_ne!(
            (first_stat.st_dev, first_stat.st_ino),
            (second_stat.st_dev, second_stat.st_ino)
        );
    }

    #[test]
    fn reissued_bundle_reuses_reserved_notes_id_and_retained_directory() {
        let (owner, _peer) = fixture_owner("profile_notes_owner_test");
        let first = issue_fixture(&owner, "profile_notes_owner_test").unwrap();
        let reopened = issue_fixture(&owner, "profile_notes_owner_test").unwrap();

        assert!(first.same_attachment(&reopened));
        assert_eq!(first.notes_object_id(), reopened.notes_object_id());

        let first_directory = first.duplicate_object_directory().unwrap();
        let reopened_directory = reopened.duplicate_object_directory().unwrap();
        let first_stat = rustix::fs::fstat(&first_directory).unwrap();
        let reopened_stat = rustix::fs::fstat(&reopened_directory).unwrap();
        assert_eq!(
            (first_stat.st_dev, first_stat.st_ino),
            (reopened_stat.st_dev, reopened_stat.st_ino)
        );
    }

    #[test]
    fn dropping_one_open_bundle_keeps_other_open_and_owner_fd_alive() {
        let (owner, mut peer) = fixture_owner("profile_notes_owner_test");
        let first_bundle = issue_fixture(&owner, "profile_notes_owner_test").unwrap();
        let second_bundle = issue_fixture(&owner, "profile_notes_owner_test").unwrap();
        let duplicate = second_bundle.duplicate_object_directory().unwrap();
        peer.set_nonblocking(true).unwrap();

        assert!(first_bundle.same_attachment(&second_bundle));
        drop(first_bundle);
        assert!(second_bundle.with_active(|| ()).is_ok());
        assert!(second_bundle.duplicate_object_directory().is_ok());
        let mut byte = [0_u8; 1];
        assert!(
            matches!(peer.read(&mut byte), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
        );

        drop(second_bundle);
        assert!(
            matches!(peer.read(&mut byte), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
        );
        drop(duplicate);
        drop(owner);
        assert_eq!(peer.read(&mut byte).unwrap(), 0);
    }

    #[test]
    fn settings_snapshot_reopens_and_retained_provider_is_denied_after_revocation() {
        use std::fs::{self, File};
        use std::os::unix::fs::PermissionsExt;

        let path = std::env::temp_dir().join(format!(
            "nagi-settings-snapshot-owner-{}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let object = ObjectId(42);
        let attach = |kind, profile, root: &std::path::Path| {
            ProfileVolumeAppOwner::verified_fixture_for(
                kind,
                "principal",
                profile,
                File::open(root).unwrap().into(),
                object,
            )
        };
        let notes = attach(AppStorageKind::Notes, "profile", &path);
        assert!(matches!(
            ProfileSnapshotStorage::open_settings(notes.issue_bundle().unwrap()),
            Err(ProfileVolumeNotesOwnerError::ForeignAttachment)
        ));
        let mut settings = attach(AppStorageKind::Settings, "profile", &path);
        let open = |owner: &ProfileVolumeAppOwner| {
            ProfileSnapshotStorage::open_settings(owner.issue_bundle().unwrap()).unwrap()
        };
        let other_path = path.join("other-profile");
        fs::create_dir(&other_path).unwrap();
        fs::set_permissions(&other_path, fs::Permissions::from_mode(0o700)).unwrap();
        let other_settings = attach(AppStorageKind::Settings, "other_profile", &other_path);
        let mut first = open(&settings);
        let saved = first
            .with_active_snapshot(|key, storage| {
                assert_eq!(key, object);
                assert_eq!(storage.read(key), Ok(None));
                assert_eq!(
                    storage.read(ObjectId(77)),
                    Err(SingleObjectSnapshotStorageError::ObjectIdMismatch)
                );
                storage.compare_and_replace(key, None, b"settings payload")
            })
            .unwrap();
        let ConditionalWriteOutcome::Applied { revision } = saved else {
            panic!("initial snapshot was not saved");
        };
        drop(first);

        let mut other = open(&other_settings);
        let saved_other = other
            .with_active_snapshot(|key, storage| {
                assert_eq!(key, object);
                assert_eq!(storage.read(key), Ok(None));
                storage.compare_and_replace(key, None, b"other profile payload")
            })
            .unwrap();
        assert_eq!(saved_other, ConditionalWriteOutcome::Applied { revision });
        drop(other);

        let mut reopened = open(&settings);
        assert_eq!(
            reopened.with_active_snapshot(|key, storage| storage.read(key)),
            Ok(Ok(Some(Snapshot::new(
                revision,
                b"settings payload".to_vec()
            ))))
        );
        let mut other_reopened = open(&other_settings);
        assert_eq!(
            other_reopened.with_active_snapshot(|key, storage| storage.read(key)),
            Ok(Ok(Some(Snapshot::new(
                revision,
                b"other profile payload".to_vec()
            ))))
        );
        settings.revoke().unwrap();
        assert_eq!(
            reopened.with_active_snapshot(|_, _| -> () { panic!("revoked provider invoked") }),
            Err(ProfileVolumeNotesOwnerError::Revoked)
        );
        let saved_other = other_reopened
            .with_active_snapshot(|key, storage| {
                storage.compare_and_replace(key, Some(revision), b"other profile updated")
            })
            .unwrap();
        let ConditionalWriteOutcome::Applied {
            revision: other_revision,
        } = saved_other
        else {
            panic!("the other profile's snapshot was not saved");
        };
        assert!(other_revision.get() > revision.get());
        drop(other_reopened);
        let mut other_reopened = open(&other_settings);
        assert_eq!(
            other_reopened.with_active_snapshot(|key, storage| storage.read(key)),
            Ok(Ok(Some(Snapshot::new(
                other_revision,
                b"other profile updated".to_vec()
            ))))
        );

        drop(reopened);
        drop(settings);
        drop(notes);
        drop(other_reopened);
        drop(other_settings);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn notes_snapshot_storage_migrates_legacy_bytes_and_keeps_the_reserved_object() {
        use std::fs::{self, File};
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

        let path = std::env::temp_dir().join(format!(
            "nagi-notes-snapshot-migration-{}",
            std::process::id()
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let object_id = ObjectId(0x4e4f_5445);
        let legacy_bytes = b"NAGI-PROFILE-NOTES\0\x01existing-index";
        let object_path = path.join(format!("{:016x}", object_id.0));
        fs::write(&object_path, legacy_bytes).unwrap();
        fs::set_permissions(&object_path, fs::Permissions::from_mode(0o600)).unwrap();

        let mut owner = ProfileVolumeAppOwner::verified_fixture_for(
            AppStorageKind::Notes,
            "principal_notes_owner_test",
            "profile_notes_owner_test",
            File::open(&path).unwrap().into(),
            object_id,
        );
        let mut storage = ProfileSnapshotStorage::open_notes(
            issue_fixture(&owner, "profile_notes_owner_test").unwrap(),
        )
        .unwrap();
        let first = storage
            .with_active_snapshot(|key, provider| {
                assert_eq!(key, object_id);
                assert!(matches!(
                    provider.read(ObjectId(object_id.0 + 1)),
                    Err(SingleObjectSnapshotStorageError::ObjectIdMismatch)
                ));
                provider.read(key).unwrap().unwrap()
            })
            .unwrap();
        assert_eq!(first.revision.get(), 1);
        assert_eq!(first.bytes, legacy_bytes);

        assert_eq!(fs::read(&object_path).unwrap(), legacy_bytes);
        drop(storage);
        let mut storage = ProfileSnapshotStorage::open_notes(
            issue_fixture(&owner, "profile_notes_owner_test").unwrap(),
        )
        .unwrap();
        assert_eq!(
            storage.with_active_snapshot(|key, provider| provider.read(key)),
            Ok(Ok(Some(first.clone())))
        );
        assert_eq!(fs::read(&object_path).unwrap(), legacy_bytes);

        let other_key = ObjectId(object_id.0 + 1);
        assert_eq!(
            storage.with_active_snapshot(|_, provider| {
                provider.compare_and_replace(other_key, Some(first.revision), b"wrong key")
            }),
            Ok(ConditionalWriteOutcome::NotApplied {
                error: SingleObjectSnapshotStorageError::ObjectIdMismatch
            })
        );
        assert!(!path.join(format!("{:016x}", other_key.0)).exists());
        assert_eq!(fs::read(&object_path).unwrap(), legacy_bytes);

        let stale = storage
            .with_active_snapshot(|key, provider| {
                assert_eq!(
                    provider.compare_and_replace(key, None, b"must conflict"),
                    ConditionalWriteOutcome::Conflict {
                        current_revision: Some(first.revision)
                    }
                );
                assert_eq!(
                    provider.compare_and_replace(key, Some(first.revision), b"updated-index"),
                    ConditionalWriteOutcome::Applied {
                        revision: Revision::new(2).unwrap()
                    }
                );
                provider.compare_and_replace(key, Some(first.revision), b"stale")
            })
            .unwrap();
        assert_eq!(
            stale,
            ConditionalWriteOutcome::Conflict {
                current_revision: Some(Revision::new(2).unwrap())
            }
        );
        let migrated_bytes = fs::read(&object_path).unwrap();
        assert!(migrated_bytes.starts_with(b"NAGSNP01"));
        drop(storage);

        let mut reopened = ProfileSnapshotStorage::open_notes(
            issue_fixture(&owner, "profile_notes_owner_test").unwrap(),
        )
        .unwrap();
        assert_eq!(
            reopened.with_active_snapshot(|key, provider| provider.read(key)),
            Ok(Ok(Some(Snapshot::new(
                Revision::new(2).unwrap(),
                b"updated-index".to_vec()
            ))))
        );
        assert_eq!(fs::read(&object_path).unwrap(), migrated_bytes);
        owner.revoke().unwrap();
        assert_eq!(
            reopened.with_active_snapshot(|_, _| -> () { panic!("revoked Notes snapshot used") }),
            Err(ProfileVolumeNotesOwnerError::Revoked)
        );

        drop(reopened);
        drop(owner);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn logical_session_reopens_from_the_owner_reserved_file_after_logout() {
        use nagi_app_context_contract::checkpoint::restore_or_create;
        use nagi_app_context_contract::{
            ContextError, ContextFields, ContextSession, PublishedContext,
        };
        use nagi_model::{AppSessionId, ExecutionInstanceId};
        use std::fs::{self, DirBuilder, File};
        use std::os::unix::fs::DirBuilderExt;

        let path =
            std::env::temp_dir().join(format!("nagi-logical-session-owner-{}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        let attach = |key, profile| {
            ProfileVolumeAppOwner::verified_fixture_for(
                AppStorageKind::LogicalSessions,
                "principal",
                profile,
                File::open(&path).unwrap().into(),
                ObjectId(key),
            )
        };
        let open = |owner: &ProfileVolumeAppOwner| {
            ProfileSnapshotStorage::open_logical_sessions(owner.issue_bundle().unwrap()).unwrap()
        };
        let app = nagi_model::AppId::from_identifier(b"org.nagi.notes");
        let mut owner = attach(42, "profile_fixture");
        let mut storage = open(&owner);
        let first = storage
            .with_active_snapshot(|key, storage| {
                restore_or_create(key, storage, app, || Ok(AppSessionId(7)))
            })
            .unwrap()
            .unwrap();
        owner.end().unwrap();
        assert_eq!(
            storage.with_active_snapshot(|_, _| -> () { panic!("ended provider invoked") }),
            Err(ProfileVolumeNotesOwnerError::Ended),
        );
        drop((storage, owner));

        let owner = attach(42, "profile_fixture");
        let mut reopened = open(&owner);
        let saved = reopened
            .with_active_snapshot(|key, storage| {
                restore_or_create(key, storage, app, || panic!("persisted ID was lost"))
            })
            .unwrap()
            .unwrap();
        assert_eq!(saved, first);
        let mut resumed =
            ContextSession::resume(saved, first.scope, ExecutionInstanceId(2)).unwrap();
        assert_eq!(
            resumed.publish(ExecutionInstanceId(1), PublishedContext::default()),
            Err(ContextError::StaleExecution),
        );
        let view = resumed
            .acquire(ContextFields::Objects, |_, _| true)
            .unwrap();
        assert_eq!(view.session.id, AppSessionId(7));
        assert_eq!(view.context, PublishedContext::default());
        drop((reopened, owner));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn snapshots_stay_separate_across_reopen_and_logout() {
        use std::fs::{self, File};
        use std::os::unix::fs::PermissionsExt;

        let path = std::env::temp_dir().join(format!(
            "nagi-calendar-snapshot-owner-{}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        let attach = |kind, directory, profile| {
            let root = path.join(directory);
            fs::create_dir(&root).unwrap();
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
            ProfileVolumeAppOwner::verified_fixture_for(
                kind,
                "principal",
                profile,
                File::open(&root).unwrap().into(),
                ObjectId(42),
            )
        };
        let mut owners = AppStorageOwners::pending();
        owners.settings = attach(AppStorageKind::Settings, "settings", "profile");
        owners.calendar = attach(AppStorageKind::Calendar, "calendar", "profile");
        *owners.notifications() = attach(AppStorageKind::Notifications, "notifications", "profile");
        *owners.activity() = attach(AppStorageKind::Activity, "activity", "profile");
        *owners.logical_sessions() = attach(
            AppStorageKind::LogicalSessions,
            "logical-sessions",
            "profile",
        );
        *owners.permission_policy() = attach(AppStorageKind::PermissionPolicy, "policy", "profile");
        assert!(matches!(
            ProfileSnapshotStorage::open_permission_policy(
                owners.settings().issue_bundle().unwrap()
            ),
            Err(ProfileVolumeNotesOwnerError::ForeignAttachment)
        ));
        assert!(matches!(
            ProfileSnapshotStorage::open_logical_sessions(
                owners.activity().issue_bundle().unwrap()
            ),
            Err(ProfileVolumeNotesOwnerError::ForeignAttachment)
        ));
        assert!(matches!(
            ProfileSnapshotStorage::open_logical_sessions(
                owners.notifications().issue_bundle().unwrap()
            ),
            Err(ProfileVolumeNotesOwnerError::ForeignAttachment)
        ));
        assert!(matches!(
            ProfileSnapshotStorage::open_activity(owners.notifications().issue_bundle().unwrap()),
            Err(ProfileVolumeNotesOwnerError::ForeignAttachment)
        ));
        assert!(matches!(
            ProfileSnapshotStorage::open_notifications(owners.calendar().issue_bundle().unwrap()),
            Err(ProfileVolumeNotesOwnerError::ForeignAttachment)
        ));
        assert!(matches!(
            ProfileSnapshotStorage::open_calendar(owners.settings().issue_bundle().unwrap()),
            Err(ProfileVolumeNotesOwnerError::ForeignAttachment)
        ));
        let mut settings =
            ProfileSnapshotStorage::open_settings(owners.settings().issue_bundle().unwrap())
                .unwrap();
        let first = |storage: &mut ProfileSnapshotStorage, payload: &[u8]| {
            let result = storage
                .with_active_snapshot(|key, provider| {
                    assert_eq!(provider.read(key), Ok(None));
                    provider.compare_and_replace(key, None, payload)
                })
                .unwrap();
            assert!(matches!(result, ConditionalWriteOutcome::Applied { .. }));
        };
        first(&mut settings, b"settings");
        let open_calendar = |owners: &AppStorageOwners| {
            ProfileSnapshotStorage::open_calendar(owners.calendar().issue_bundle().unwrap())
                .unwrap()
        };
        let mut calendar = open_calendar(&owners);
        first(&mut calendar, b"calendar");
        drop(calendar);
        let mut calendar = open_calendar(&owners);
        let open_notifications = |owners: &mut AppStorageOwners| {
            ProfileSnapshotStorage::open_notifications(
                owners.notifications().issue_bundle().unwrap(),
            )
            .unwrap()
        };
        let mut notifications = open_notifications(&mut owners);
        first(&mut notifications, b"notifications");
        drop(notifications);
        let mut notifications = open_notifications(&mut owners);
        let mut activity =
            ProfileSnapshotStorage::open_activity(owners.activity().issue_bundle().unwrap())
                .unwrap();
        first(&mut activity, b"activity");
        drop(activity);
        let mut activity =
            ProfileSnapshotStorage::open_activity(owners.activity().issue_bundle().unwrap())
                .unwrap();
        let open_sessions = |owners: &mut AppStorageOwners| {
            ProfileSnapshotStorage::open_logical_sessions(
                owners.logical_sessions().issue_bundle().unwrap(),
            )
            .unwrap()
        };
        let mut logical_sessions = open_sessions(&mut owners);
        first(&mut logical_sessions, b"logical-sessions");
        drop(logical_sessions);
        let mut logical_sessions = open_sessions(&mut owners);
        let open_policy = |owners: &mut AppStorageOwners| {
            ProfileSnapshotStorage::open_permission_policy(
                owners.permission_policy().issue_bundle().unwrap(),
            )
            .unwrap()
        };
        let mut policy = open_policy(&mut owners);
        first(&mut policy, b"permission policy");
        drop(policy);
        let mut policy = open_policy(&mut owners);
        for (storage, expected) in [
            (&mut policy, &b"permission policy"[..]),
            (&mut logical_sessions, &b"logical-sessions"[..]),
            (&mut activity, &b"activity"[..]),
            (&mut notifications, &b"notifications"[..]),
            (&mut settings, &b"settings"[..]),
            (&mut calendar, &b"calendar"[..]),
        ] {
            let snapshot = storage
                .with_active_snapshot(|key, provider| provider.read(key))
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(snapshot.bytes, expected);
        }
        owners.end_for_next_session().unwrap();
        assert!(matches!(
            owners.notifications().issue_bundle(),
            Err(ProfileVolumeNotesOwnerError::Unavailable)
        ));
        *owners.notifications() = attach(
            AppStorageKind::Notifications,
            "next-notifications",
            "next-profile",
        );
        let next_bundle = owners.notifications().issue_bundle().unwrap();
        assert_eq!(
            next_bundle.validate_scope("principal", "profile"),
            Err(ProfileVolumeNotesOwnerError::ProfileMismatch)
        );
        assert_eq!(
            next_bundle.validate_scope("principal", "next-profile"),
            Ok(())
        );
        let mut next = ProfileSnapshotStorage::open_notifications(next_bundle).unwrap();
        first(&mut next, b"next notifications");
        for storage in [
            &mut policy,
            &mut settings,
            &mut calendar,
            &mut notifications,
            &mut activity,
            &mut logical_sessions,
        ] {
            assert_eq!(
                storage.with_active_snapshot(|_, _| -> () { panic!("ended provider invoked") }),
                Err(ProfileVolumeNotesOwnerError::Ended),
            );
        }
        drop((
            policy,
            settings,
            calendar,
            notifications,
            activity,
            logical_sessions,
            next,
            owners,
        ));
        fs::remove_dir_all(path).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn user_files_root_scopes_normal_io_and_stops_after_end_or_revoke() {
        use rustix::fs::{Mode, OFlags};
        use std::fs::{self, File};
        use std::io::{Read, Write};
        use std::os::unix::fs::{symlink, DirBuilderExt, MetadataExt};
        use std::path::Path;

        let directory =
            std::env::temp_dir().join(format!("nagi-files-owner-{}", std::process::id()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let root = directory.join("root");
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        fs::write(directory.join("outside"), b"outside").unwrap();
        symlink("../outside", root.join("escape")).unwrap();

        let mut group = AppStorageOwners::pending();
        group.user_files.state =
            OwnerState::Verified(Arc::new(VerifiedProfileVolumeAttachment::new(
                AppStorageKind::UserFiles,
                "principal",
                "profile",
                File::open(&root).unwrap().into(),
                None,
            )));
        assert!(matches!(
            group.user_files().issue_bundle(),
            Err(ProfileVolumeNotesOwnerError::ForeignAttachment)
        ));
        let bundle = group.user_files().issue_files_root().unwrap();
        bundle
            .with_active_root(|view| {
                for invalid in ["../outside", "/etc/passwd", "escape"] {
                    assert!(view
                        .with_open_file(Path::new(invalid), OFlags::RDONLY, Mode::empty(), |_| Ok(
                            ()
                        ))
                        .is_err());
                }
                view.sync_parent(Path::new("owned")).unwrap();
                assert!(view
                    .create_file_new(Path::new("../outside"), b"must not escape")
                    .is_err());
                view.with_open_file(
                    Path::new("owned"),
                    OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
                    Mode::RUSR | Mode::WUSR,
                    |file| {
                        file.write_all(b"files payload")?;
                        file.sync_all()
                    },
                )
                .unwrap();
                view.sync_root().unwrap();
                let before = view.symlink_metadata(Path::new("owned")).unwrap();
                assert_eq!(before.kind, FilesRootEntryKind::RegularFile);
                let host_metadata = fs::symlink_metadata(directory.join("root/owned")).unwrap();
                assert_eq!(before.device, host_metadata.dev());
                assert_eq!(before.inode, host_metadata.ino());
                view.create_file_new(Path::new("index"), b"old index")
                    .unwrap();
                view.write_temp_and_replace(
                    Path::new(".index.tmp"),
                    Path::new("index"),
                    b"new index",
                )
                .unwrap();
                let index_bytes = view
                    .with_open_file(Path::new("index"), OFlags::RDONLY, Mode::empty(), |file| {
                        let mut bytes = Vec::new();
                        file.read_to_end(&mut bytes)?;
                        Ok(bytes)
                    })
                    .unwrap();
                assert_eq!(index_bytes, b"new index");
                assert!(view.symlink_metadata(Path::new(".index.tmp")).is_err());
                assert!(view
                    .create_file_new(Path::new("owned"), b"must not replace")
                    .is_err());
                view.write_existing_file(Path::new("owned"), b"updated payload")
                    .unwrap();
                assert_eq!(
                    view.symlink_metadata(Path::new("owned"))
                        .unwrap()
                        .size_bytes,
                    u64::from(b"updated payload".len() as u32)
                );
                view.create_directory(Path::new("folder")).unwrap();
                view.create_file_new(Path::new("folder/source"), b"copy payload")
                    .unwrap();
                let listed = view.read_directory(Path::new("folder")).unwrap();
                assert_eq!(listed.len(), 1);
                assert_eq!(listed[0].name, "source");
                assert_eq!(listed[0].metadata.kind, FilesRootEntryKind::RegularFile);
                let source_identity = view.symlink_metadata(Path::new("folder/source")).unwrap();
                view.create_file_new(Path::new("folder/existing"), b"retain destination")
                    .unwrap();
                assert!(view
                    .rename_without_replacement(
                        Path::new("folder/source"),
                        Path::new("folder/existing"),
                    )
                    .is_err());
                assert_eq!(
                    view.symlink_metadata(Path::new("folder/source"))
                        .unwrap()
                        .inode,
                    source_identity.inode
                );
                let destination_bytes = view
                    .with_open_file(
                        Path::new("folder/existing"),
                        OFlags::RDONLY,
                        Mode::empty(),
                        |file| {
                            let mut bytes = Vec::new();
                            file.read_to_end(&mut bytes)?;
                            Ok(bytes)
                        },
                    )
                    .unwrap();
                assert_eq!(destination_bytes, b"retain destination");
                let renamed = view
                    .rename_without_replacement(
                        Path::new("folder/source"),
                        Path::new("folder/renamed"),
                    )
                    .unwrap();
                assert_eq!(renamed.inode, source_identity.inode);
                assert!(view
                    .rename_without_replacement(
                        Path::new("folder/renamed"),
                        Path::new("folder/renamed"),
                    )
                    .is_err());
                view.create_file_new(Path::new("unlink-me"), b"short lived")
                    .unwrap();
                view.unlink(Path::new("unlink-me")).unwrap();
                view.create_directory(Path::new("empty-directory")).unwrap();
                view.rmdir(Path::new("empty-directory")).unwrap();
                assert!(view
                    .copy_path(
                        Path::new("folder"),
                        Path::new("folder/copied-inside-source"),
                        || false,
                    )
                    .is_err());
                assert!(view
                    .symlink_metadata(Path::new("folder/copied-inside-source"))
                    .is_err());
                assert!(view
                    .copy_path(Path::new("folder"), Path::new("cancelled-copy"), || true,)
                    .is_err());
                assert!(view.symlink_metadata(Path::new("cancelled-copy")).is_err());
                view.create_file_new(Path::new("large-source"), &vec![0x5a; 130 * 1024])
                    .unwrap();
                view.create_file_new(Path::new("preserve-destination"), b"keep existing")
                    .unwrap();
                assert!(view
                    .copy_path(
                        Path::new("large-source"),
                        Path::new("preserve-destination"),
                        || false,
                    )
                    .is_err());
                let preserved = view
                    .with_open_file(
                        Path::new("preserve-destination"),
                        OFlags::RDONLY,
                        Mode::empty(),
                        |file| {
                            let mut bytes = Vec::new();
                            file.read_to_end(&mut bytes)?;
                            Ok(bytes)
                        },
                    )
                    .unwrap();
                assert_eq!(preserved, b"keep existing");
                let mut cancellation_checks = 0;
                let cancelled =
                    view.copy_path(Path::new("large-source"), Path::new("partial-copy"), || {
                        cancellation_checks += 1;
                        cancellation_checks >= 3
                    });
                assert_eq!(
                    cancelled.unwrap_err().kind(),
                    std::io::ErrorKind::Interrupted
                );
                assert!(view.symlink_metadata(Path::new("partial-copy")).is_err());
                assert!(view
                    .copy_path(Path::new("escape"), Path::new("copied-link"), || false)
                    .is_err());
                assert!(view.symlink_metadata(Path::new("copied-link")).is_err());
                view.copy_path(Path::new("folder"), Path::new("copied-folder"), || false)
                    .unwrap();
                assert_eq!(
                    view.symlink_metadata(Path::new("copied-folder/renamed"))
                        .unwrap()
                        .kind,
                    FilesRootEntryKind::RegularFile
                );
                view.remove_path(Path::new("copied-folder")).unwrap();
                assert!(view.symlink_metadata(Path::new("copied-folder")).is_err());
                symlink("../outside", root.join("folder/nested-link")).unwrap();
                assert_eq!(
                    view.validate_tree_mounts(Path::new("folder"))
                        .unwrap_err()
                        .kind(),
                    std::io::ErrorKind::PermissionDenied
                );
                assert!(view
                    .rename_without_replacement(Path::new("folder"), Path::new("moved-folder"))
                    .is_err());
                assert_eq!(
                    view.symlink_metadata(Path::new("folder")).unwrap().kind,
                    FilesRootEntryKind::Directory
                );
                assert!(view
                    .copy_path(Path::new("folder"), Path::new("copied-folder"), || false)
                    .is_err());
                assert!(view.symlink_metadata(Path::new("copied-folder")).is_err());
                view.unlink(Path::new("folder/nested-link")).unwrap();
                view.validate_tree_mounts(Path::new("folder")).unwrap();
                let root_entries = view.read_directory(Path::new(".")).unwrap();
                assert!(root_entries.iter().any(|entry| entry.name == "escape"));
                assert_eq!(
                    view.symlink_metadata(Path::new("escape")).unwrap().kind,
                    FilesRootEntryKind::Symlink
                );
                view.create_directory(Path::new(".nagi-files")).unwrap();
                symlink("../../outside", root.join(".nagi-files/trash-index-v1.tmp")).unwrap();
                view.write_temp_and_replace(
                    Path::new(".nagi-files/trash-index-v1.tmp"),
                    Path::new(".nagi-files/trash-index-v1"),
                    b"trash-index",
                )
                .unwrap();
                view.write_temp_and_replace(
                    Path::new(".nagi-files/tags-v1.tmp"),
                    Path::new(".nagi-files/tags-v1"),
                    b"tags-index",
                )
                .unwrap();
                view.write_temp_and_replace(
                    Path::new(".nagi-files/trash-index-v1.tmp"),
                    Path::new(".nagi-files/trash-index-v1"),
                    b"trash-index-v2",
                )
                .unwrap();
                view.write_temp_and_replace(
                    Path::new(".nagi-files/tags-v1.tmp"),
                    Path::new(".nagi-files/tags-v1"),
                    b"tags-index-v2",
                )
                .unwrap();
                for (path, expected) in [
                    (
                        Path::new(".nagi-files/trash-index-v1"),
                        &b"trash-index-v2"[..],
                    ),
                    (Path::new(".nagi-files/tags-v1"), &b"tags-index-v2"[..]),
                ] {
                    let contents = view
                        .with_open_file(path, OFlags::RDONLY, Mode::empty(), |file| {
                            let mut contents = Vec::new();
                            file.read_to_end(&mut contents)?;
                            Ok(contents)
                        })
                        .unwrap();
                    assert_eq!(contents, expected);
                }
            })
            .unwrap();

        let readback = group.user_files().issue_files_root().unwrap();
        let bytes = readback
            .with_active_root(|view| {
                view.with_open_file(Path::new("owned"), OFlags::RDONLY, Mode::empty(), |file| {
                    let mut bytes = Vec::new();
                    file.read_to_end(&mut bytes)?;
                    Ok(bytes)
                })
            })
            .unwrap()
            .unwrap();
        assert_eq!(bytes, b"updated payload");
        assert_eq!(fs::read(directory.join("outside")).unwrap(), b"outside");
        group.end().unwrap();
        assert_eq!(
            readback.with_active_root(|_| -> () { panic!("ended Files root invoked") }),
            Err(ProfileVolumeNotesOwnerError::Ended),
        );
        assert!(matches!(
            readback.with_active_root(|view| {
                view.with_open_file(
                    Path::new("owned"),
                    OFlags::RDONLY,
                    Mode::empty(),
                    |_| Ok(()),
                )
            }),
            Err(ProfileVolumeNotesOwnerError::Ended),
        ));
        assert!(matches!(
            readback.with_active_root(|view| view.read_directory(Path::new("."))),
            Err(ProfileVolumeNotesOwnerError::Ended),
        ));
        drop((group, bundle, readback));

        let mut revoked_group = AppStorageOwners::pending();
        revoked_group.user_files.state =
            OwnerState::Verified(Arc::new(VerifiedProfileVolumeAttachment::new(
                AppStorageKind::UserFiles,
                "principal",
                "profile",
                File::open(&root).unwrap().into(),
                None,
            )));
        let revoked_root = revoked_group.user_files().issue_files_root().unwrap();
        let revoked_readback = revoked_root
            .with_active_root(|view| {
                view.with_open_file(Path::new("owned"), OFlags::RDONLY, Mode::empty(), |file| {
                    let mut bytes = Vec::new();
                    file.read_to_end(&mut bytes)?;
                    Ok(bytes)
                })
            })
            .unwrap()
            .unwrap();
        assert_eq!(revoked_readback, b"updated payload");
        revoked_group.revoke().unwrap();
        assert!(matches!(
            revoked_root.with_active_root(|view| {
                view.with_open_file(
                    Path::new("owned"),
                    OFlags::RDONLY,
                    Mode::empty(),
                    |_| Ok(()),
                )
            }),
            Err(ProfileVolumeNotesOwnerError::Revoked),
        ));
        assert!(matches!(
            revoked_root.with_active_root(|view| view.create_directory(Path::new("after-revoke"))),
            Err(ProfileVolumeNotesOwnerError::Revoked),
        ));
        drop((revoked_group, revoked_root));
        fs::remove_dir_all(directory).unwrap();
    }

    fn app_storage_fixture() -> (AppStorageOwners, [ProfileVolumeNotesBundle; 4]) {
        let mut owners = AppStorageOwners::pending();
        let bundles = owners.owners_mut().map(|owner| {
            let (directory, _peer) = UnixStream::pair().unwrap();
            *owner = ProfileVolumeAppOwner::verified_fixture_for(
                owner.kind(),
                "principal",
                "profile",
                directory.into(),
                ObjectId(42),
            );
            let bundle = owner.issue_bundle().unwrap();
            assert_eq!(bundle.with_active(|| 42), Ok(42));
            bundle
        });
        (owners, bundles)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn notes_object_scope_rejects_foreign_kind_and_terminal_attachments() {
        let budget = std::time::Duration::from_secs(1);
        for (end, terminal) in [
            (true, ProfileVolumeNotesOwnerError::Ended),
            (false, ProfileVolumeNotesOwnerError::Revoked),
        ] {
            let (mut owners, [notes, settings, calendar, terminal_app]) = app_storage_fixture();
            assert_eq!(notes.with_notes_object(budget, |_| 1), Ok(1));
            for other in [settings, calendar, terminal_app] {
                assert_eq!(
                    other.with_notes_object(budget, |_| panic!("foreign Notes operation")),
                    Err::<(), _>(ProfileVolumeNotesOwnerError::ForeignAttachment),
                );
            }
            if end {
                owners.end().unwrap();
            } else {
                owners.revoke().unwrap();
            }
            assert_eq!(
                notes.with_notes_object(budget, |_| panic!("terminal Notes operation")),
                Err::<(), _>(terminal),
            );
        }
    }

    #[test]
    fn failed_logout_still_ends_other_storage_bundles() {
        let (mut owners, [notes, settings, calendar, terminal]) = app_storage_fixture();
        let poison = std::panic::catch_unwind(|| {
            notes.with_active(|| panic!("fixture storage effect panicked"))
        });
        assert!(poison.is_err());

        assert_eq!(owners.end(), Err(ProfileVolumeNotesOwnerError::Unavailable));
        assert_eq!(
            notes.with_active(|| ()),
            Err(ProfileVolumeNotesOwnerError::Unavailable)
        );
        for bundle in [settings, calendar, terminal] {
            assert_eq!(
                bundle.with_active(|| ()),
                Err(ProfileVolumeNotesOwnerError::Ended)
            );
        }
    }

    fn attach_fixture(owner: &mut ProfileVolumeAppOwner) -> ProfileVolumeNotesBundle {
        let (directory, _peer) = UnixStream::pair().unwrap();
        *owner = ProfileVolumeAppOwner::verified_fixture_for(
            owner.kind(),
            "principal",
            "profile",
            directory.into(),
            ObjectId(42),
        );
        owner.issue_bundle().unwrap()
    }

    fn poison(bundle: &ProfileVolumeNotesBundle) {
        let effect = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            bundle.with_active(|| panic!("fixture storage effect panicked"))
        }));
        assert!(effect.is_err());
    }

    #[test]
    fn logout_ends_every_bundle_and_lets_every_app_attach_again() {
        let (mut owners, bundles) = app_storage_fixture();
        owners.end_for_next_session().unwrap();
        for bundle in bundles {
            assert_eq!(
                bundle.with_active(|| ()),
                Err(ProfileVolumeNotesOwnerError::Ended)
            );
        }
        assert!(!owners.terminal_is_refused());
        for owner in owners.owners_mut() {
            assert_eq!(owner.status(), ProfileVolumeNotesOwnerStatus::Pending);
            assert_eq!(attach_fixture(owner).with_active(|| 1), Ok(1));
        }
        assert_eq!(
            owners.user_files().status(),
            ProfileVolumeNotesOwnerStatus::Pending
        );
    }

    #[test]
    fn a_failed_terminal_logout_refuses_only_terminal_until_restart() {
        let (mut owners, [notes, settings, calendar, terminal]) = app_storage_fixture();
        poison(&terminal);
        owners.end_for_next_session().unwrap();
        for bundle in [notes, settings, calendar] {
            assert_eq!(
                bundle.with_active(|| ()),
                Err(ProfileVolumeNotesOwnerError::Ended)
            );
        }

        // The refusal outlives later Sessions, whose own logouts succeed.
        for _ in 0..3 {
            assert!(owners.terminal_is_refused());
            assert!(matches!(
                owners.terminal().issue_bundle(),
                Err(ProfileVolumeNotesOwnerError::Ended)
            ));
            for owner in owners.owners_mut() {
                if owner.kind() != AppStorageKind::Terminal {
                    assert_eq!(owner.status(), ProfileVolumeNotesOwnerStatus::Pending);
                    attach_fixture(owner);
                }
            }
            owners.end_for_next_session().unwrap();
        }
    }

    #[test]
    fn refused_terminal_bundle_stays_unavailable_after_other_apps_reattach() {
        let (mut owners, [_, _, _, terminal]) = app_storage_fixture();
        poison(&terminal);
        owners.end_for_next_session().unwrap();

        let notes = attach_fixture(&mut owners.notes);
        assert_eq!(notes.with_active(|| 1), Ok(1));
        assert_eq!(
            terminal.with_active(|| panic!("old Terminal storage effect")),
            Err::<(), _>(ProfileVolumeNotesOwnerError::Unavailable)
        );
        assert!(owners.terminal_is_refused());
    }

    #[cfg(target_os = "linux")]
    struct TestFilesRootDirectory {
        path: PathBuf,
        root: File,
    }

    #[cfg(target_os = "linux")]
    impl TestFilesRootDirectory {
        fn new() -> Self {
            let sequence = NEXT_FILES_ROOT_FIXTURE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "nagi-profile-files-root-20270103-{}-{sequence}",
                std::process::id(),
            ));
            fs::create_dir(&path).expect("create Files root fixture directory");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("set Files root fixture permissions");
            let root = File::open(&path).expect("open Files root fixture directory");
            Self { path, root }
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for TestFilesRootDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir(&self.path);
        }
    }

    #[cfg(target_os = "linux")]
    fn attach_files_root_fixture(
        owners: &mut AppStorageOwners,
        directory: &TestFilesRootDirectory,
    ) -> ProfileFilesRoot {
        *owners.user_files() = ProfileVolumeAppOwner::verified_fixture_for(
            AppStorageKind::UserFiles,
            "principal",
            "profile",
            directory.root.try_clone().unwrap().into(),
            ObjectId(42),
        );
        owners.user_files().issue_files_root().unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn refused_terminal_does_not_keep_the_old_user_files_root_active() {
        let (mut owners, [_, _, _, terminal]) = app_storage_fixture();
        let directory = TestFilesRootDirectory::new();
        let files = attach_files_root_fixture(&mut owners, &directory);
        assert_eq!(files.with_active_root(|_| 1), Ok(1));

        poison(&terminal);
        owners.end_for_next_session().unwrap();
        assert_eq!(
            files.with_active_root(|_| panic!("old Files root effect")),
            Err::<(), _>(ProfileVolumeNotesOwnerError::Ended)
        );
        assert_eq!(
            owners.user_files().status(),
            ProfileVolumeNotesOwnerStatus::Pending
        );
        assert!(owners.terminal_is_refused());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn files_root_can_reattach_without_reactivating_the_ended_root() {
        let (mut owners, [_, _, _, terminal]) = app_storage_fixture();
        let old_directory = TestFilesRootDirectory::new();
        let old_root = attach_files_root_fixture(&mut owners, &old_directory);
        poison(&terminal);
        owners.end_for_next_session().unwrap();

        let new_directory = TestFilesRootDirectory::new();
        let new_root = attach_files_root_fixture(&mut owners, &new_directory);
        assert_eq!(new_root.with_active_root(|_| 1), Ok(1));
        assert_eq!(
            old_root.with_active_root(|_| panic!("old Files root reactivated")),
            Err::<(), _>(ProfileVolumeNotesOwnerError::Ended)
        );
        assert!(owners.terminal_is_refused());
    }

    #[test]
    fn a_later_calendar_failure_still_stops_when_terminal_is_already_refused() {
        let (mut owners, [_, _, _, terminal]) = app_storage_fixture();
        poison(&terminal);
        owners.end_for_next_session().unwrap();

        let notes = attach_fixture(&mut owners.notes);
        let calendar = attach_fixture(&mut owners.calendar);
        poison(&calendar);
        assert_eq!(
            owners.end_for_next_session(),
            Err(ProfileVolumeNotesOwnerError::Unavailable)
        );
        assert_eq!(
            notes.with_active(|| ()),
            Err(ProfileVolumeNotesOwnerError::Ended)
        );
        assert!(owners.terminal_is_refused());
        assert_eq!(
            owners.calendar().status(),
            ProfileVolumeNotesOwnerStatus::Ended
        );
    }

    #[test]
    fn terminal_and_settings_logout_failures_still_end_notes_and_calendar() {
        let (mut owners, [notes, settings, calendar, terminal]) = app_storage_fixture();
        poison(&terminal);
        poison(&settings);

        assert_eq!(
            owners.end_for_next_session(),
            Err(ProfileVolumeNotesOwnerError::Unavailable)
        );
        for bundle in [notes, calendar] {
            assert_eq!(
                bundle.with_active(|| panic!("bundle from failed logout")),
                Err::<(), _>(ProfileVolumeNotesOwnerError::Ended)
            );
        }
        assert!(owners.terminal_is_refused());
        assert_eq!(
            owners.settings().status(),
            ProfileVolumeNotesOwnerStatus::Ended
        );
    }

    #[test]
    fn terminal_refusal_does_not_skip_revocation_of_the_next_session() {
        let (mut owners, [_, _, _, terminal]) = app_storage_fixture();
        poison(&terminal);
        owners.end_for_next_session().unwrap();

        let settings = attach_fixture(&mut owners.settings);
        let calendar = attach_fixture(&mut owners.calendar);
        owners.revoke().unwrap();
        owners.end().unwrap();
        for bundle in [settings, calendar] {
            assert_eq!(
                bundle.with_active(|| panic!("revoked storage effect")),
                Err::<(), _>(ProfileVolumeNotesOwnerError::Revoked)
            );
        }
        assert!(owners.terminal_is_refused());
    }

    #[test]
    fn ordinary_session_with_no_terminal_attachment_does_not_refuse_later_terminal() {
        let mut owners = AppStorageOwners::pending();
        let notes = attach_fixture(&mut owners.notes);
        owners.end_for_next_session().unwrap();

        assert!(!owners.terminal_is_refused());
        assert_eq!(
            notes.with_active(|| panic!("old Notes storage effect")),
            Err::<(), _>(ProfileVolumeNotesOwnerError::Ended)
        );
        assert_eq!(
            attach_fixture(&mut owners.terminal).with_active(|| 1),
            Ok(1)
        );
    }

    #[test]
    fn ordinary_terminal_storage_reattaches_without_reviving_the_old_bundle() {
        let (mut owners, [_, _, _, old]) = app_storage_fixture();
        owners.end_for_next_session().unwrap();
        let new = attach_fixture(&mut owners.terminal);

        assert!(!owners.terminal_is_refused());
        assert_eq!(new.with_active(|| 1), Ok(1));
        assert_eq!(
            old.with_active(|| panic!("old Terminal bundle reactivated")),
            Err::<(), _>(ProfileVolumeNotesOwnerError::Ended)
        );
    }

    #[test]
    fn previously_refused_terminal_does_not_close_a_new_owners_terminal() {
        let (mut original, [_, _, _, old]) = app_storage_fixture();
        poison(&old);
        original.end_for_next_session().unwrap();
        let (replacement, [_, _, _, fresh]) = app_storage_fixture();

        assert!(original.terminal_is_refused());
        assert!(!replacement.terminal_is_refused());
        assert_eq!(
            old.with_active(|| panic!("refused Terminal bundle reactivated")),
            Err::<(), _>(ProfileVolumeNotesOwnerError::Unavailable)
        );
        assert_eq!(fresh.with_active(|| 1), Ok(1));
    }

    #[test]
    fn any_other_failed_logout_still_stops() {
        for failed in 0..3 {
            let (mut owners, bundles) = app_storage_fixture();
            poison(&bundles[failed]);
            assert_eq!(
                owners.end_for_next_session(),
                Err(ProfileVolumeNotesOwnerError::Unavailable)
            );
            for owner in owners.owners_mut() {
                assert_eq!(owner.status(), ProfileVolumeNotesOwnerStatus::Ended);
            }
            for (index, bundle) in bundles.iter().enumerate() {
                assert!(index == failed || bundle.with_active(|| ()).is_err());
            }
        }
    }

    #[test]
    fn logout_and_revocation_invalidate_every_app_storage_bundle() {
        for terminal in [
            ProfileVolumeNotesOwnerError::Ended,
            ProfileVolumeNotesOwnerError::Revoked,
        ] {
            let (mut owners, bundles) = app_storage_fixture();
            assert_eq!(
                bundles.each_ref().map(ProfileVolumeNotesBundle::kind),
                [
                    AppStorageKind::Notes,
                    AppStorageKind::Settings,
                    AppStorageKind::Calendar,
                    AppStorageKind::Terminal
                ]
            );
            if terminal == ProfileVolumeNotesOwnerError::Ended {
                owners.end().unwrap();
            } else {
                owners.revoke().unwrap();
                owners.end().unwrap();
            }
            for bundle in bundles {
                assert_eq!(
                    bundle.with_active(|| -> () { panic!("terminal storage effect") }),
                    Err(terminal)
                );
            }
        }
    }

    #[test]
    fn revoked_owner_rejects_bundle_and_closes_descriptor_after_last_reference() {
        let (mut owner, mut peer) = fixture_owner("profile_notes_owner_test");
        let bundle = issue_fixture(&owner, "profile_notes_owner_test").unwrap();
        owner.revoke().unwrap();

        assert_eq!(owner.status(), ProfileVolumeNotesOwnerStatus::Revoked);
        assert!(matches!(
            bundle.duplicate_object_directory(),
            Err(ProfileVolumeNotesOwnerError::Revoked)
        ));
        assert!(matches!(
            bundle.with_active(|| ()),
            Err(ProfileVolumeNotesOwnerError::Revoked)
        ));
        drop(owner);
        drop(bundle);
        let mut byte = [0_u8; 1];
        assert_eq!(peer.read(&mut byte).unwrap(), 0);
    }

    #[test]
    fn ended_owner_rejects_bundle_and_closes_descriptor_after_last_reference() {
        let (mut owner, mut peer) = fixture_owner("profile_notes_owner_test");
        let bundle = issue_fixture(&owner, "profile_notes_owner_test").unwrap();
        owner.end().unwrap();

        assert_eq!(owner.status(), ProfileVolumeNotesOwnerStatus::Ended);
        assert!(matches!(
            bundle.duplicate_object_directory(),
            Err(ProfileVolumeNotesOwnerError::Ended)
        ));
        assert!(matches!(
            owner.issue_bundle(),
            Err(ProfileVolumeNotesOwnerError::Ended)
        ));
        drop(owner);
        drop(bundle);
        let mut byte = [0_u8; 1];
        assert_eq!(peer.read(&mut byte).unwrap(), 0);
    }

    #[test]
    fn bundle_drop_releases_the_retained_descriptor() {
        let (owner, mut peer) = fixture_owner("profile_notes_owner_test");
        let bundle = issue_fixture(&owner, "profile_notes_owner_test").unwrap();
        drop(owner);
        drop(bundle);
        let mut byte = [0_u8; 1];
        assert_eq!(peer.read(&mut byte).unwrap(), 0);
    }
}
