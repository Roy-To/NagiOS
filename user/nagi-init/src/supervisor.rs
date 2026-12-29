//! nagi-init's Supervisor launch registry (ADR 0046, ADR 0049).
//!
//! The registry is the only way for init to start an isolated application:
//!
//! - Every launch is a signed M16 `.xapp` package. The Supervisor verifies
//!   its Ed25519 signature against the pinned trust key, and takes the
//!   application identity and grants only from the signed manifest. It then
//!   checks the launch before spawning the package's ELF, and records
//!   `ProcessId -> LaunchRecord`.
//! - Services resolve kernel-stamped sender IDs through `resolve`.
//! - Services consult `has_grant` for capabilities. A grant exists only while
//!   the launched session is live, its signed manifest requests it, and an
//!   authenticated user allowed it (ADR 0051).
//! - `reap` waits for the kernel exit status and revokes the launch.
//! - A `ConsentRequired` use is queued with `request_consent`; the desktop's
//!   OS-owned dialog answers it through `resolve_consent` (ADR 0060).

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

#[cfg(any(
    feature = "consent-dialog",
    all(
        target_os = "linux",
        any(linux_boot_owner_registration, linux_task24_owner_co_location)
    )
))]
use libnagi::launch::ConsentRequest;
use libnagi::launch::{
    AppManifest, GrantCheck, GrantDecision, LaunchError, LaunchPlacement, LaunchRecord,
    LaunchRegistry,
};
#[cfg(feature = "consent-dialog")]
use libnagi::launch::{DecisionStoreError, MAX_ENCODED_DECISIONS};
use libnagi::security::Session;
#[cfg(any(
    test,
    feature = "consent-dialog-acceptance",
    feature = "isolated-process-acceptance"
))]
use libnagi::security::{AccountStore, Role};
#[cfg(target_os = "nagi")]
use libnagi::{
    channel_create_pair, channel_send, handle_close, process_spawn, process_wait,
    ChannelSendRequest, RIGHT_READ, RIGHT_WAIT, RIGHT_WRITE,
};
#[cfg(target_os = "nagi")]
use libnagi::{ProcessExitStatus, PROCESS_EXIT_KIND_EXITED};
use nagi_model::AppId;
#[cfg(target_os = "nagi")]
use nagi_package::PackageView;

/// Embed a signed acceptance package built by `./nagi` into
/// `NAGI_ACCEPTANCE_PACKAGES` (see `user/nagi-init/manifests/README.md`).
#[macro_export]
macro_rules! acceptance_package {
    ($name:literal) => {
        include_bytes!(concat!(
            env!("NAGI_ACCEPTANCE_PACKAGES"),
            "/",
            $name,
            ".xapp"
        ))
    };
}

#[cfg(feature = "isolated-process-acceptance")]
pub const ISOLATED_APP: AppId = AppId::from_identifier(b"org.nagi.acceptance.isolated-app");
#[cfg(feature = "isolated-process-acceptance")]
pub const FAULTING_APP: AppId = AppId::from_identifier(b"org.nagi.acceptance.faulting-app");
/// Declared application that may query Search but owns no fixture objects
/// and holds no file-action grants.
#[cfg(feature = "m19-search-ipc")]
pub const FOREIGN_APP: AppId = AppId::from_identifier(b"org.nagi.acceptance.foreign-client");

struct SupervisorState {
    locked: AtomicBool,
    registry: UnsafeCell<LaunchRegistry>,
}

// Access is serialized by `locked`.
unsafe impl Sync for SupervisorState {}

static SUPERVISOR: SupervisorState = SupervisorState {
    locked: AtomicBool::new(false),
    registry: UnsafeCell::new(LaunchRegistry::new()),
};

struct RegistryUnlockGuard;

impl Drop for RegistryUnlockGuard {
    fn drop(&mut self) {
        SUPERVISOR.locked.store(false, Ordering::Release);
    }
}

/// Run `operation` on the registry.
fn with_registry<R>(operation: impl FnOnce(&mut LaunchRegistry) -> R) -> Option<R> {
    while SUPERVISOR
        .locked
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    let _unlock = RegistryUnlockGuard;
    let registry = unsafe { &mut *SUPERVISOR.registry.get() };
    Some(operation(registry))
}

/// Use the existing registry without waiting while an external owner gate is held.
#[cfg(all(
    target_os = "linux",
    linux_task24_owner_co_location,
    feature = "system-service-readiness"
))]
pub(crate) fn try_with_registry<R>(operation: impl FnOnce(&mut LaunchRegistry) -> R) -> Option<R> {
    SUPERVISOR
        .locked
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .ok()?;
    let _unlock = RegistryUnlockGuard;
    let registry = unsafe { &mut *SUPERVISOR.registry.get() };
    Some(operation(registry))
}

/// Match a declaration in the Supervisor-owned registry.
///
/// The caller remains responsible for authenticating the declaration's source;
/// this function only performs the existing registry operation.
pub(crate) fn register_or_match_manifest(manifest: AppManifest) -> Result<(), LaunchFailure> {
    with_registry(|registry| registry.register_or_match(manifest))
        .ok_or(LaunchFailure::ManifestsUnavailable)?
        .map_err(LaunchFailure::Registry)?;
    Ok(())
}

/// Check launch conditions against the Supervisor-owned registry.
pub(crate) fn check_launch(app_id: AppId, placement: LaunchPlacement) -> Result<(), LaunchFailure> {
    with_registry(|registry| registry.check_launch(app_id, placement))
        .ok_or(LaunchFailure::ManifestsUnavailable)?
        .map_err(LaunchFailure::Registry)
}

/// Bind a process ID to an application already declared in the shared registry.
pub(crate) fn record_launch(
    process_id: u32,
    app_id: AppId,
    placement: LaunchPlacement,
) -> Result<LaunchRecord, LaunchFailure> {
    with_registry(|registry| registry.record_launch(process_id, app_id, placement))
        .ok_or(LaunchFailure::ManifestsUnavailable)?
        .map_err(LaunchFailure::Registry)
}

/// Remove a launch only if the current registry entry still matches its identity.
pub(crate) fn record_exit_if_matches_in_registry(
    registry: &mut LaunchRegistry,
    process_id: u32,
    expected: &LaunchRecord,
) -> bool {
    process_id == expected.process_id
        && registry.resolve(process_id) == Some(*expected)
        && registry.record_exit(process_id) == Some(*expected)
}

/// Atomically compare and revoke an exited launch in the Supervisor registry.
/// A mismatch or an already-removed record leaves registry state untouched.
pub(crate) fn record_exit_if_matches(process_id: u32, expected: &LaunchRecord) -> bool {
    with_registry(|registry| record_exit_if_matches_in_registry(registry, process_id, expected))
        .unwrap_or(false)
}

/// A launched isolated application and the Supervisor's endpoint to it.
#[cfg(target_os = "nagi")]
pub struct Launched {
    pub endpoint: u64,
    pub record: LaunchRecord,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaunchFailure {
    Registry(LaunchError),
    ManifestsUnavailable,
    /// The bytes are not a well-formed `.xapp`.
    InvalidPackage,
    /// The package signature is missing or does not verify.
    UnsignedPackage,
    /// The signed package declares a different application than requested.
    WrongApplication,
    Channel,
    Spawn,
}

/// Launch the signed package `package` as application `app_id` at
/// `placement`. The order is:
///
/// 1. verify the signature;
/// 2. register or match the signed declaration (identity plus grants);
/// 3. check the launch;
/// 4. spawn the package's ELF.
///
/// The child receives one read/write/wait endpoint and no transfer right.
#[cfg(target_os = "nagi")]
pub fn launch(
    package: &[u8],
    app_id: AppId,
    placement: LaunchPlacement,
) -> Result<Launched, LaunchFailure> {
    let view = PackageView::parse(package).map_err(|_| LaunchFailure::InvalidPackage)?;
    if !view.is_signed() {
        return Err(LaunchFailure::UnsignedPackage);
    }
    let signed = view.manifest();
    let manifest = AppManifest::from_declaration(signed.id(), signed.grants())
        .map_err(LaunchFailure::Registry)?;
    if manifest.app_id() != app_id || signed.app_id() != app_id {
        return Err(LaunchFailure::WrongApplication);
    }
    register_or_match_manifest(manifest)?;
    let elf = view.executable();
    check_launch(app_id, placement)?;
    let endpoints = channel_create_pair().ok_or(LaunchFailure::Channel)?;
    let Some(process_id) = process_spawn(
        elf,
        endpoints.endpoint_b,
        RIGHT_READ | RIGHT_WRITE | RIGHT_WAIT,
    ) else {
        let _ = handle_close(endpoints.endpoint_a);
        let _ = handle_close(endpoints.endpoint_b);
        return Err(LaunchFailure::Spawn);
    };
    match record_launch(process_id, app_id, placement) {
        Ok(record) => Ok(Launched {
            endpoint: endpoints.endpoint_a,
            record,
        }),
        // The check above makes this unreachable; if it happens, close our
        // end so the unrecorded child sees its peer gone and exits, and its
        // messages are never attributed to anyone.
        Err(error) => {
            let _ = handle_close(endpoints.endpoint_a);
            Err(error)
        }
    }
}

/// The launch record of a kernel-stamped sender, if it is a live launch.
pub fn resolve(process_id: u32) -> Option<LaunchRecord> {
    with_registry(|registry| registry.resolve(process_id)).flatten()
}

/// Whether the live application session may exercise `capability`.
pub fn has_grant(
    app_id: AppId,
    app_session_id: nagi_model::AppSessionId,
    capability: &[u8],
) -> bool {
    check_grant(app_id, app_session_id, capability) == GrantCheck::Granted
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        linux_task24_owner_co_location,
        feature = "linux-files-app"
    )
))]
pub(crate) const FILES_SEARCH_GRANTS: &[&[u8]] = &[b"search.query", b"files.search"];

/// Why `capability` is or is not effective for the live session.
pub fn check_grant(
    app_id: AppId,
    app_session_id: nagi_model::AppSessionId,
    capability: &[u8],
) -> GrantCheck {
    with_registry(|registry| registry.check_grant(app_id, app_session_id, capability))
        .unwrap_or(GrantCheck::NotLive)
}

/// Failure while validating a live launch and committing its nonblocking exec
/// gate under the same Supervisor registry lock.
pub(crate) enum LaunchCommitError<E> {
    RegistryUnavailable,
    RecordMismatch,
    Grant(GrantCheck),
    Commit(E),
}

fn authorize_launch_and_commit_in_registry<E>(
    registry: &mut LaunchRegistry,
    expected: &LaunchRecord,
    required_grants: &[&[u8]],
    commit_gate: impl FnOnce() -> Result<(), E>,
) -> Result<(), LaunchCommitError<E>> {
    authorize_launch_set_in_registry(registry, &[(expected, required_grants)], commit_gate)
}

pub(crate) fn authorize_launch_set_in_registry<T, E>(
    registry: &LaunchRegistry,
    launches: &[(&LaunchRecord, &[&[u8]])],
    commit: impl FnOnce() -> Result<T, E>,
) -> Result<T, LaunchCommitError<E>> {
    for (expected, required_grants) in launches {
        if registry.resolve(expected.process_id) != Some(**expected) {
            return Err(LaunchCommitError::RecordMismatch);
        }
        for capability in *required_grants {
            let check = registry.check_grant(expected.app_id, expected.app_session_id, capability);
            if check != GrantCheck::Granted {
                return Err(LaunchCommitError::Grant(check));
            }
        }
    }
    commit().map_err(LaunchCommitError::Commit)
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        linux_task24_owner_co_location,
        feature = "linux-files-app"
    )
))]
#[derive(Default)]
pub(crate) struct FilesSearchConsentState(core::sync::atomic::AtomicU8);

#[cfg(any(
    test,
    all(
        target_os = "linux",
        linux_task24_owner_co_location,
        feature = "linux-files-app"
    )
))]
impl FilesSearchConsentState {
    const UNASKED: u8 = 0;
    const REQUESTED: u8 = 1;
    const ALLOWED_ONCE: u8 = 2;
    const DISMISSED: u8 = 3;

    pub(crate) fn request(&self) {
        self.transition(Self::UNASKED, Self::REQUESTED);
    }

    pub(crate) fn pending(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::REQUESTED
    }

    pub(crate) fn allow_once(&self) -> bool {
        self.transition(Self::REQUESTED, Self::ALLOWED_ONCE)
    }

    pub(crate) fn dismiss(&self) {
        self.transition(Self::REQUESTED, Self::DISMISSED);
    }

    pub(crate) fn allowed(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::ALLOWED_ONCE
    }

    fn transition(&self, from: u8, to: u8) -> bool {
        self.0
            .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        linux_task24_owner_co_location,
        feature = "linux-files-app"
    )
))]
fn with_files_search_declarations_in_registry<T, E>(
    registry: &LaunchRegistry,
    record: &LaunchRecord,
    commit: impl FnOnce() -> Result<T, E>,
) -> Result<T, LaunchCommitError<E>> {
    if registry.resolve(record.process_id) != Some(*record) {
        return Err(LaunchCommitError::RecordMismatch);
    }
    for capability in FILES_SEARCH_GRANTS {
        registry
            .check_live_grant_declaration(record.app_id, record.app_session_id, capability)
            .map_err(LaunchCommitError::Grant)?;
    }
    commit().map_err(LaunchCommitError::Commit)
}

/// Validate the exact Files launch and both manifest declarations under the
/// registry lock. Callers supply the separate per-launch consent check and
/// hold the C1 effect when issuing consent or writing a response.
#[cfg(all(
    target_os = "linux",
    linux_task24_owner_co_location,
    feature = "linux-files-app"
))]
pub(crate) fn with_files_search_declarations<T, E>(
    record: &LaunchRecord,
    commit: impl FnOnce() -> Result<T, E>,
) -> Result<T, LaunchCommitError<E>> {
    with_registry(|registry| with_files_search_declarations_in_registry(registry, record, commit))
        .unwrap_or(Err(LaunchCommitError::RegistryUnavailable))
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        linux_task24_owner_co_location,
        feature = "linux-files-app"
    )
))]
fn commit_files_search_consent_in_registry(
    registry: &LaunchRegistry,
    login: &LaunchRecord,
    files: &LaunchRecord,
    commit: impl FnOnce() -> bool,
) -> Result<(), LaunchCommitError<()>> {
    if registry.resolve(login.process_id) != Some(*login) {
        return Err(LaunchCommitError::RecordMismatch);
    }
    with_files_search_declarations_in_registry(registry, files, || commit().then_some(()).ok_or(()))
}

/// Validate both exact launches in one registry acquisition. The callback may
/// poll retained child handles and update consent, and must not re-enter Supervisor.
#[cfg(all(
    target_os = "linux",
    linux_task24_owner_co_location,
    feature = "linux-files-app"
))]
pub(crate) fn commit_files_search_consent(
    login: &LaunchRecord,
    files: &LaunchRecord,
    commit: impl FnOnce() -> bool,
) -> Result<(), LaunchCommitError<()>> {
    with_registry(|registry| {
        commit_files_search_consent_in_registry(registry, login, files, commit)
    })
    .unwrap_or(Err(LaunchCommitError::RegistryUnavailable))
}

/// Check the exact live launch and its required grants, then run one short,
/// nonblocking gate-commit callback while consent/revoke updates are excluded.
/// The callback must not wait, re-enter Supervisor, or call another registry.
pub(crate) fn authorize_launch_and_commit<E>(
    expected: &LaunchRecord,
    required_grants: &[&[u8]],
    commit_gate: impl FnOnce() -> Result<(), E>,
) -> Result<(), LaunchCommitError<E>> {
    with_registry(|registry| {
        authorize_launch_and_commit_in_registry(registry, expected, required_grants, commit_gate)
    })
    .unwrap_or(Err(LaunchCommitError::RegistryUnavailable))
}

/// Tracks one Desktop-confirmed deletion bound to the exact Files launch.
#[cfg(any(
    test,
    all(
        target_os = "linux",
        linux_task24_owner_co_location,
        feature = "linux-files-app"
    )
))]
pub(crate) struct FilesDeleteAdmission {
    launch: LaunchRecord,
    started: bool,
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        linux_task24_owner_co_location,
        feature = "linux-files-app"
    )
))]
impl FilesDeleteAdmission {
    pub(crate) fn new(launch: LaunchRecord) -> Self {
        Self {
            launch,
            started: false,
        }
    }

    #[cfg(all(
        target_os = "linux",
        linux_task24_owner_co_location,
        feature = "linux-files-app"
    ))]
    pub(crate) fn start(
        &mut self,
        check_current: impl FnOnce() -> std::io::Result<()>,
    ) -> Result<(), LaunchCommitError<std::io::Error>> {
        with_registry(|registry| self.start_in_registry(registry, check_current))
            .unwrap_or(Err(LaunchCommitError::RegistryUnavailable))
    }

    fn start_in_registry(
        &mut self,
        registry: &LaunchRegistry,
        check_current: impl FnOnce() -> std::io::Result<()>,
    ) -> Result<(), LaunchCommitError<std::io::Error>> {
        let launch = self.launch;
        authorize_launch_set_in_registry(registry, &[(&launch, &[])], || {
            if self.started {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            check_current()?;
            // Commit before releasing the registry lock used by retirement.
            // No filesystem work or I/O is allowed in this state transition.
            self.started = true;
            Ok(())
        })
    }

    pub(crate) fn finish<T>(self, result: T) -> Option<T> {
        self.started.then_some(result)
    }
}

/// Record an authenticated user's decision for `app_id`'s use of
/// `capability`. This is the OS-owned consent path; launched processes have
/// no route to it.
pub fn record_user_decision(
    user: &Session,
    app_id: AppId,
    capability: &[u8],
    decision: GrantDecision,
) -> Result<(), LaunchFailure> {
    with_registry(|registry| registry.record_decision(user, app_id, capability, decision))
        .ok_or(LaunchFailure::ManifestsUnavailable)?
        .map_err(LaunchFailure::Registry)
}

/// Queue a prompt for the OS-owned consent dialog when `capability` needs
/// the user's answer. Any other grant state is returned unchanged.
#[cfg(feature = "consent-dialog")]
pub fn request_consent(
    app_id: AppId,
    app_session_id: nagi_model::AppSessionId,
    capability: &[u8],
) -> Result<ConsentRequest, GrantCheck> {
    with_registry(|registry| registry.request_consent(app_id, app_session_id, capability))
        .unwrap_or(Err(GrantCheck::NotLive))
}

/// The oldest prompt waiting for the consent dialog.
#[cfg(any(
    feature = "consent-dialog",
    all(
        target_os = "linux",
        any(linux_boot_owner_registration, linux_task24_owner_co_location)
    )
))]
pub fn next_consent_request() -> Option<ConsentRequest> {
    with_registry(|registry| registry.next_consent_request()).flatten()
}

/// Close a prompt with the user's answer from the OS-owned dialog. `None`
/// (dismissed) records nothing.
#[cfg(feature = "consent-dialog")]
pub fn resolve_consent(
    user: &Session,
    request: &ConsentRequest,
    decision: Option<GrantDecision>,
) -> Result<(), LaunchFailure> {
    with_registry(|registry| registry.resolve_consent(user, request, decision))
        .ok_or(LaunchFailure::ManifestsUnavailable)?
        .map_err(LaunchFailure::Registry)
}

/// Encode the decisions that persist across restarts.
#[cfg(feature = "consent-dialog")]
pub fn encode_decisions(output: &mut [u8; MAX_ENCODED_DECISIONS]) -> usize {
    with_registry(|registry| registry.encode_decisions(output)).unwrap_or(0)
}

/// The recorded decisions, for the settings view (ADR 0065).
#[cfg(feature = "consent-dialog")]
pub fn list_decisions(
    output: &mut [Option<libnagi::launch::DecisionView>; libnagi::launch::MAX_CONSENT_DECISIONS],
) -> usize {
    with_registry(|registry| registry.decisions(output)).unwrap_or(0)
}

/// Apply decisions persisted in the user's User Data.
#[cfg(feature = "consent-dialog")]
pub fn restore_decisions(user: &Session, bytes: &[u8]) -> Result<usize, DecisionStoreError> {
    with_registry(|registry| registry.restore_decisions(user, bytes))
        .unwrap_or(Err(DecisionStoreError::Malformed))
}

/// Supplies the synthetic account only for explicitly enabled acceptance scenarios.
#[cfg(any(
    feature = "consent-dialog-acceptance",
    feature = "isolated-process-acceptance"
))]
pub fn acceptance_user() -> Option<Session> {
    let mut accounts = AccountStore::new();
    accounts
        .add_account(b"user", Role::Standard, b"acceptance-user")
        .ok()?;
    accounts.authenticate(b"user", b"acceptance-user").ok()
}

#[cfg(not(any(
    feature = "consent-dialog-acceptance",
    feature = "isolated-process-acceptance"
)))]
pub fn acceptance_user() -> Option<Session> {
    None
}

/// The M19/M21/M22 acceptance user's decisions: allow each acceptance
/// application the capabilities its scenario exercises. Grants the signed
/// manifests do not request stay ineffective regardless.
#[cfg(feature = "m19-search-ipc")]
pub fn record_acceptance_consents() -> bool {
    const DECISIONS: [(&[u8], &[u8]); 6] = [
        (b"org.nagi.acceptance.m19-search", b"search.query"),
        (b"org.nagi.acceptance.m19-search", b"files.search"),
        (b"org.nagi.acceptance.m19-search", b"albert.history.search"),
        (b"org.nagi.acceptance.foreign-client", b"search.query"),
        (b"org.nagi.acceptance.m22-files", b"files.move"),
        (b"org.nagi.acceptance.m22-files", b"files.copy"),
    ];
    let Some(user) = acceptance_user() else {
        return false;
    };
    DECISIONS.iter().all(|(app, capability)| {
        record_user_decision(
            &user,
            AppId::from_identifier(app),
            capability,
            GrantDecision::Allow,
        )
        .is_ok()
    })
}

/// Check launch preconditions for `app_id` at `placement` without spawning.
#[cfg(feature = "isolated-process-acceptance")]
pub fn check(app_id: AppId, placement: LaunchPlacement) -> Result<(), LaunchFailure> {
    check_launch(app_id, placement)
}

/// Wait for the launched process to exit (`SYS_PROCESS_WAIT`, ADR 0048),
/// confirm the kernel closed its handles, then revoke its launch record and
/// release the endpoint. Returns the consumed exit status.
#[cfg(target_os = "nagi")]
pub fn reap(launched: Launched) -> Option<ProcessExitStatus> {
    let process_id = launched.record.process_id;
    let status = process_wait(process_id)?;
    // After exit no process can reach the peer endpoint.
    let peer_closed = !channel_send(launched.endpoint, &ChannelSendRequest::new(0, 0, 0, 0));
    let revoked = record_exit_if_matches(process_id, &launched.record);
    let closed = handle_close(launched.endpoint);
    (status.process_id == process_id
        && peer_closed
        && revoked
        && closed
        && resolve(process_id).is_none())
    .then_some(status)
}

/// Whether `status` is a clean `SYS_PROCESS_EXIT(0)`.
#[cfg(target_os = "nagi")]
pub fn exited_cleanly(status: &ProcessExitStatus) -> bool {
    status.kind == PROCESS_EXIT_KIND_EXITED && status.code == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use libnagi::launch::GrantCheck;

    #[test]
    fn acceptance_session_requires_an_explicit_acceptance_feature() {
        assert_eq!(
            acceptance_user().is_some(),
            cfg!(any(
                feature = "consent-dialog-acceptance",
                feature = "isolated-process-acceptance"
            ))
        );
    }
    use nagi_model::{AppSessionId, NodeId, WorkspaceId};

    const PLACEMENT: LaunchPlacement = LaunchPlacement {
        app_session_id: AppSessionId(0x51),
        node_id: NodeId(0x52),
        workspace_id: Some(WorkspaceId(0x53)),
    };

    fn authenticated_user() -> Session {
        let mut accounts = AccountStore::new();
        accounts
            .add_account(b"user", Role::Standard, b"user-pass")
            .expect("account");
        accounts.authenticate(b"user", b"user-pass").expect("login")
    }

    fn launch_with_once_grant(
        registry: &mut LaunchRegistry,
        identifier: &[u8],
        process_id: u32,
        placement: LaunchPlacement,
    ) -> (AppId, LaunchRecord) {
        let manifest =
            AppManifest::from_declaration(identifier, [&b"files.search"[..]]).expect("manifest");
        let app_id = registry.register_or_match(manifest).expect("register");
        let record = registry
            .record_launch(process_id, app_id, placement)
            .expect("launch");
        registry
            .record_decision(
                &authenticated_user(),
                app_id,
                b"files.search",
                GrantDecision::AllowOnce(placement.app_session_id),
            )
            .expect("consent");
        (app_id, record)
    }

    fn assert_live_session_has_search_consent(
        registry: &LaunchRegistry,
        app_id: AppId,
        session: AppSessionId,
    ) {
        assert_eq!(
            registry.check_grant(app_id, session, b"files.search"),
            GrantCheck::Granted
        );
    }

    #[test]
    fn checked_exit_revokes_only_the_matching_record() {
        let mut registry = LaunchRegistry::new();
        let (app_id, record) =
            launch_with_once_grant(&mut registry, b"org.nagi.checked-exit", 41, PLACEMENT);
        assert_live_session_has_search_consent(&registry, app_id, PLACEMENT.app_session_id);

        assert!(record_exit_if_matches_in_registry(
            &mut registry,
            record.process_id,
            &record
        ));
        assert_eq!(registry.resolve(record.process_id), None);
        assert_eq!(
            registry.check_grant(app_id, PLACEMENT.app_session_id, b"files.search"),
            GrantCheck::NotLive
        );
        assert!(!record_exit_if_matches_in_registry(
            &mut registry,
            record.process_id,
            &record
        ));
    }

    #[test]
    fn mismatched_exit_keeps_live_record_and_once_consent() {
        let mut registry = LaunchRegistry::new();
        let (app_id, record) =
            launch_with_once_grant(&mut registry, b"org.nagi.checked-mismatch", 42, PLACEMENT);
        let stale = LaunchRecord {
            node_id: NodeId(0x99),
            ..record
        };

        assert!(!record_exit_if_matches_in_registry(
            &mut registry,
            record.process_id,
            &stale
        ));
        assert!(!record_exit_if_matches_in_registry(
            &mut registry,
            record.process_id + 1,
            &record
        ));
        assert_eq!(registry.resolve(record.process_id), Some(record));
        assert_live_session_has_search_consent(&registry, app_id, PLACEMENT.app_session_id);
    }

    #[test]
    fn allow_once_consent_is_scoped_to_one_live_session_and_revoked_on_exit() {
        let mut registry = LaunchRegistry::new();
        let (app_id, record) =
            launch_with_once_grant(&mut registry, b"org.nagi.once-session", 44, PLACEMENT);
        assert_live_session_has_search_consent(&registry, app_id, PLACEMENT.app_session_id);

        let other_placement = LaunchPlacement {
            app_session_id: AppSessionId(0x54),
            ..PLACEMENT
        };
        let other_record = registry
            .record_launch(45, app_id, other_placement)
            .expect("a distinct app session may launch");
        assert_eq!(
            registry.check_grant(app_id, other_placement.app_session_id, b"files.search"),
            GrantCheck::ConsentRequired
        );

        assert!(record_exit_if_matches_in_registry(
            &mut registry,
            record.process_id,
            &record
        ));
        assert_eq!(
            registry.check_grant(app_id, PLACEMENT.app_session_id, b"files.search"),
            GrantCheck::NotLive
        );

        registry
            .record_launch(record.process_id, app_id, PLACEMENT)
            .expect("the exited app session can be launched again");
        assert_eq!(
            registry.check_grant(app_id, PLACEMENT.app_session_id, b"files.search"),
            GrantCheck::ConsentRequired
        );
        assert_eq!(
            registry.resolve(other_record.process_id),
            Some(other_record)
        );
    }

    #[test]
    fn reused_pid_with_a_different_record_is_not_revoked() {
        let mut registry = LaunchRegistry::new();
        let (_, old_record) =
            launch_with_once_grant(&mut registry, b"org.nagi.checked-old", 43, PLACEMENT);
        assert_eq!(
            registry.record_exit(old_record.process_id),
            Some(old_record)
        );

        let new_placement = LaunchPlacement {
            app_session_id: AppSessionId(0x61),
            ..PLACEMENT
        };
        let (new_app, new_record) = launch_with_once_grant(
            &mut registry,
            b"org.nagi.checked-new",
            old_record.process_id,
            new_placement,
        );
        assert_ne!(old_record, new_record);

        assert!(!record_exit_if_matches_in_registry(
            &mut registry,
            old_record.process_id,
            &old_record
        ));
        assert_eq!(registry.resolve(new_record.process_id), Some(new_record));
        assert_live_session_has_search_consent(&registry, new_app, new_placement.app_session_id);
    }

    #[test]
    fn launch_commit_calls_gate_once_without_consuming_session_allow_once() {
        let mut registry = LaunchRegistry::new();
        let (app_id, record) =
            launch_with_once_grant(&mut registry, b"org.nagi.commit-once", 51, PLACEMENT);
        let mut commits = 0;

        let result = authorize_launch_and_commit_in_registry(
            &mut registry,
            &record,
            &[b"files.search"],
            || {
                commits += 1;
                Ok::<(), ()>(())
            },
        );

        assert!(matches!(result, Ok(())));
        assert_eq!(commits, 1);
        assert_live_session_has_search_consent(&registry, app_id, PLACEMENT.app_session_id);
        registry
            .record_decision(
                &authenticated_user(),
                app_id,
                b"files.search",
                GrantDecision::Ask,
            )
            .expect("withdraw consent");
        assert_eq!(
            registry.check_grant(app_id, PLACEMENT.app_session_id, b"files.search"),
            GrantCheck::ConsentRequired
        );
    }

    #[test]
    fn ask_or_deny_before_launch_commit_never_calls_gate_or_changes_record() {
        fn verify(
            decision: GrantDecision,
            expected: GrantCheck,
            identifier: &[u8],
            process_id: u32,
        ) {
            let mut registry = LaunchRegistry::new();
            let (app_id, record) =
                launch_with_once_grant(&mut registry, identifier, process_id, PLACEMENT);
            registry
                .record_decision(&authenticated_user(), app_id, b"files.search", decision)
                .expect("update decision");
            let mut commits = 0;

            let result = authorize_launch_and_commit_in_registry(
                &mut registry,
                &record,
                &[b"files.search"],
                || {
                    commits += 1;
                    Ok::<(), ()>(())
                },
            );

            assert!(matches!(result, Err(LaunchCommitError::Grant(check)) if check == expected));
            assert_eq!(commits, 0);
            assert_eq!(registry.resolve(process_id), Some(record));
        }

        verify(
            GrantDecision::Ask,
            GrantCheck::ConsentRequired,
            b"org.nagi.commit-ask",
            52,
        );
        verify(
            GrantDecision::Deny,
            GrantCheck::Denied,
            b"org.nagi.commit-deny",
            53,
        );
    }

    #[test]
    fn files_search_consent_needs_a_fresh_request_for_each_launch() {
        let first = FilesSearchConsentState::default();
        let second = FilesSearchConsentState::default();
        assert!(!first.allow_once());
        first.request();
        assert!(first.pending());
        assert!(!first.allowed());
        assert!(first.allow_once());
        assert!(!first.allow_once());
        assert!(first.allowed());
        assert!(!second.allowed());

        second.request();
        second.dismiss();
        second.request();
        assert!(!second.pending());
        assert!(!second.allow_once());
        assert!(!second.allowed());
    }

    #[test]
    fn files_search_checks_both_declarations_and_the_exact_live_launch() {
        for missing in [b"search.query".as_slice(), b"files.search".as_slice()] {
            let mut registry = LaunchRegistry::new();
            let manifest = AppManifest::from_declaration(
                b"org.nagi.files",
                FILES_SEARCH_GRANTS
                    .iter()
                    .copied()
                    .filter(|grant| *grant != missing),
            )
            .unwrap();
            let app_id = registry.register_or_match(manifest).unwrap();
            let record = registry.record_launch(57, app_id, PLACEMENT).unwrap();
            assert!(matches!(
                with_files_search_declarations_in_registry(
                    &registry,
                    &record,
                    || -> Result<(), ()> { panic!("missing manifest declaration must reject") }
                ),
                Err(LaunchCommitError::<()>::Grant(GrantCheck::NotDeclared))
            ));
        }

        let mut registry = LaunchRegistry::new();
        let manifest =
            AppManifest::from_declaration(b"org.nagi.files", FILES_SEARCH_GRANTS.iter().copied())
                .unwrap();
        let app_id = registry.register_or_match(manifest).unwrap();
        let record = registry.record_launch(57, app_id, PLACEMENT).unwrap();
        let check = |registry: &LaunchRegistry, record: &LaunchRecord| {
            with_files_search_declarations_in_registry(registry, record, || Ok::<_, ()>(()))
        };
        assert!(check(&registry, &record).is_ok());

        let stale_record = LaunchRecord {
            node_id: NodeId(0x99),
            ..record
        };
        assert!(matches!(
            check(&registry, &stale_record),
            Err(LaunchCommitError::RecordMismatch)
        ));
        assert_eq!(registry.record_exit(record.process_id), Some(record));
        assert!(matches!(
            check(&registry, &record),
            Err(LaunchCommitError::RecordMismatch)
        ));
    }

    #[test]
    fn files_search_consent_commit_requires_the_exact_live_login() {
        let mut registry = LaunchRegistry::new();
        let login_app = registry
            .register_or_match(AppManifest::from_declaration(b"org.nagi.login", []).unwrap())
            .unwrap();
        let login = registry.record_launch(56, login_app, PLACEMENT).unwrap();
        let files_app = registry
            .register_or_match(
                AppManifest::from_declaration(
                    b"org.nagi.files",
                    FILES_SEARCH_GRANTS.iter().copied(),
                )
                .unwrap(),
            )
            .unwrap();
        let files = registry.record_launch(57, files_app, PLACEMENT).unwrap();
        let consent = FilesSearchConsentState::default();
        consent.request();

        let stale_login = LaunchRecord {
            node_id: NodeId(0x99),
            ..login
        };
        assert!(matches!(
            commit_files_search_consent_in_registry(&registry, &stale_login, &files, || {
                panic!("stale Login reached the commit")
            }),
            Err(LaunchCommitError::RecordMismatch)
        ));
        assert!(matches!(
            commit_files_search_consent_in_registry(&registry, &login, &files, || false),
            Err(LaunchCommitError::Commit(()))
        ));
        assert!(consent.pending());
        assert!(
            commit_files_search_consent_in_registry(&registry, &login, &files, || {
                consent.allow_once()
            })
            .is_ok()
        );
        assert!(consent.allowed());

        assert_eq!(registry.record_exit(login.process_id), Some(login));
        assert!(matches!(
            commit_files_search_consent_in_registry(&registry, &login, &files, || {
                panic!("retired Login reached the commit")
            }),
            Err(LaunchCommitError::RecordMismatch)
        ));
        assert_eq!(registry.record_exit(files.process_id), Some(files));
        let next_login = registry
            .record_launch(login.process_id, login_app, PLACEMENT)
            .unwrap();
        let next_files = registry
            .record_launch(files.process_id, files_app, PLACEMENT)
            .unwrap();
        assert_ne!(next_login, login);
        assert_ne!(next_files, files);
        let next_consent = FilesSearchConsentState::default();
        assert!(!next_consent.allowed());
        next_consent.request();
        assert!(matches!(
            commit_files_search_consent_in_registry(&registry, &next_login, &files, || {
                panic!("retired Files reached the commit after PID reuse")
            }),
            Err(LaunchCommitError::RecordMismatch)
        ));
        assert!(matches!(
            commit_files_search_consent_in_registry(&registry, &login, &next_files, || {
                panic!("retired Login reached the new Files commit after PID reuse")
            }),
            Err(LaunchCommitError::RecordMismatch)
        ));
        assert!(next_consent.pending());
        assert!(commit_files_search_consent_in_registry(
            &registry,
            &next_login,
            &next_files,
            || { next_consent.allow_once() }
        )
        .is_ok());
        assert!(next_consent.allowed());
    }

    #[test]
    fn files_delete_admission_commits_at_most_once_and_orders_with_launch_exit() {
        for retire_first in [true, false] {
            let mut registry = LaunchRegistry::new();
            let (_, record) =
                launch_with_once_grant(&mut registry, b"org.nagi.files", 73, PLACEMENT);
            let mut deletion = FilesDeleteAdmission::new(record);

            if retire_first {
                assert!(record_exit_if_matches_in_registry(
                    &mut registry,
                    73,
                    &record
                ));
                assert!(matches!(
                    deletion.start_in_registry(&registry, || panic!("retired launch checked")),
                    Err(LaunchCommitError::RecordMismatch)
                ));
                assert_eq!(deletion.finish("deleted"), None);
                continue;
            }

            assert!(matches!(
                deletion.start_in_registry(&registry, || Err(std::io::ErrorKind::TimedOut.into())),
                Err(LaunchCommitError::Commit(_))
            ));
            assert!(deletion.start_in_registry(&registry, || Ok(())).is_ok());
            assert!(matches!(
                deletion.start_in_registry(&registry, || panic!("confirmation reused")),
                Err(LaunchCommitError::Commit(_))
            ));
            assert!(record_exit_if_matches_in_registry(
                &mut registry,
                73,
                &record
            ));
            assert_eq!(deletion.finish("deleted"), Some("deleted"));
        }
    }

    #[test]
    fn mismatched_launch_commit_never_calls_gate_or_revokes_current_record() {
        let mut registry = LaunchRegistry::new();
        let (app_id, record) =
            launch_with_once_grant(&mut registry, b"org.nagi.commit-mismatch", 54, PLACEMENT);
        let stale = LaunchRecord {
            node_id: NodeId(0x99),
            ..record
        };
        let mut commits = 0;

        let result = authorize_launch_and_commit_in_registry(
            &mut registry,
            &stale,
            &[b"files.search"],
            || {
                commits += 1;
                Ok::<(), ()>(())
            },
        );

        assert!(matches!(result, Err(LaunchCommitError::RecordMismatch)));
        assert_eq!(commits, 0);
        assert_eq!(registry.resolve(record.process_id), Some(record));
        assert_live_session_has_search_consent(&registry, app_id, PLACEMENT.app_session_id);
    }

    #[test]
    fn failed_gate_commit_leaves_the_launch_registry_unchanged() {
        let mut registry = LaunchRegistry::new();
        let (_, expected) =
            launch_with_once_grant(&mut registry, b"org.nagi.commit-gate-fail", 58, PLACEMENT);
        let (_, unrelated) =
            launch_with_once_grant(&mut registry, b"org.nagi.commit-other", 59, PLACEMENT);

        let result = authorize_launch_and_commit_in_registry(
            &mut registry,
            &expected,
            &[b"files.search"],
            || Err::<(), _>(()),
        );

        assert!(matches!(result, Err(LaunchCommitError::Commit(()))));
        assert_eq!(registry.resolve(expected.process_id), Some(expected));
        assert_eq!(registry.resolve(unrelated.process_id), Some(unrelated));
    }

    #[test]
    fn shared_registry_commit_releases_lock_before_later_revoke() {
        let manifest =
            AppManifest::from_declaration(b"org.nagi.commit-global", [&b"files.search"[..]])
                .expect("manifest");
        let placement = LaunchPlacement {
            app_session_id: AppSessionId(0x70),
            node_id: NodeId(0x71),
            workspace_id: None,
        };
        register_or_match_manifest(manifest).expect("register manifest");
        let record = record_launch(55, manifest.app_id(), placement).expect("record launch");
        let user = authenticated_user();
        record_user_decision(
            &user,
            manifest.app_id(),
            b"files.search",
            GrantDecision::AllowOnce(placement.app_session_id),
        )
        .expect("allow session");
        let mut commits = 0;

        let result = authorize_launch_and_commit(&record, &[b"files.search"], || {
            commits += 1;
            Ok::<(), ()>(())
        });

        assert!(matches!(result, Ok(())));
        assert_eq!(commits, 1);
        assert_eq!(
            check_grant(manifest.app_id(), placement.app_session_id, b"files.search"),
            GrantCheck::Granted
        );
        record_user_decision(
            &user,
            manifest.app_id(),
            b"files.search",
            GrantDecision::Ask,
        )
        .expect("withdraw after commit");
        assert_eq!(
            check_grant(manifest.app_id(), placement.app_session_id, b"files.search"),
            GrantCheck::ConsentRequired
        );
        assert!(record_exit_if_matches(record.process_id, &record));
    }

    #[test]
    fn shared_registry_revoke_and_gate_commit_linearize_across_threads() {
        use std::sync::{mpsc, Arc, Barrier};
        use std::thread;

        fn register_allowed_launch(
            identifier: &[u8],
            process_id: u32,
            placement: LaunchPlacement,
        ) -> (AppId, LaunchRecord) {
            let manifest = AppManifest::from_declaration(identifier, [&b"files.search"[..]])
                .expect("manifest");
            let app_id = manifest.app_id();
            register_or_match_manifest(manifest).expect("register manifest");
            let record = record_launch(process_id, app_id, placement).expect("record launch");
            record_user_decision(
                &authenticated_user(),
                app_id,
                b"files.search",
                GrantDecision::AllowOnce(placement.app_session_id),
            )
            .expect("allow session");
            (app_id, record)
        }

        // Revoke first: the gate callback must not run after the grant changes
        // to Ask, even though the check and commit use the shared registry.
        let revoke_first_placement = LaunchPlacement {
            app_session_id: AppSessionId(0xA201),
            node_id: NodeId(0xA202),
            workspace_id: Some(WorkspaceId(0xA203)),
        };
        let (revoke_first_app, revoke_first_record) = register_allowed_launch(
            b"org.nagi.commit-race-revoke-first",
            0xA204_0001,
            revoke_first_placement,
        );
        let (revoke_done_tx, revoke_done_rx) = mpsc::channel();
        let revoke_first_revoker = thread::spawn(move || {
            record_user_decision(
                &authenticated_user(),
                revoke_first_app,
                b"files.search",
                GrantDecision::Ask,
            )
            .expect("revoke before gate");
            revoke_done_tx.send(()).expect("signal revoke completion");
        });
        let revoke_first_committer = thread::spawn(move || {
            revoke_done_rx.recv().expect("revoke completed first");
            let mut commits = 0;
            let result =
                authorize_launch_and_commit(&revoke_first_record, &[b"files.search"], || {
                    commits += 1;
                    Ok::<(), ()>(())
                });
            (
                matches!(
                    result,
                    Err(LaunchCommitError::Grant(GrantCheck::ConsentRequired))
                ),
                commits,
            )
        });
        revoke_first_revoker.join().expect("revoker thread");
        let (denied, commits) = revoke_first_committer.join().expect("committer thread");
        assert!(denied);
        assert_eq!(commits, 0);
        assert_eq!(
            check_grant(
                revoke_first_app,
                revoke_first_placement.app_session_id,
                b"files.search"
            ),
            GrantCheck::ConsentRequired
        );
        assert!(record_exit_if_matches(
            revoke_first_record.process_id,
            &revoke_first_record
        ));

        // Gate first: the callback signals the waiting revoker but does not
        // wait for it. The revoker then uses the same production registry path.
        let commit_first_placement = LaunchPlacement {
            app_session_id: AppSessionId(0xA211),
            node_id: NodeId(0xA212),
            workspace_id: Some(WorkspaceId(0xA213)),
        };
        let (commit_first_app, commit_first_record) = register_allowed_launch(
            b"org.nagi.commit-race-gate-first",
            0xA214_0001,
            commit_first_placement,
        );
        let (gate_committed_tx, gate_committed_rx) = mpsc::channel();
        let commit_first_revoker = thread::spawn(move || {
            gate_committed_rx
                .recv()
                .expect("gate callback ran before revoke");
            record_user_decision(
                &authenticated_user(),
                commit_first_app,
                b"files.search",
                GrantDecision::Ask,
            )
            .expect("revoke after gate");
        });
        let commit_first_committer = thread::spawn(move || {
            let mut commits = 0;
            let result =
                authorize_launch_and_commit(&commit_first_record, &[b"files.search"], || {
                    commits += 1;
                    assert!(super::SUPERVISOR.locked.load(super::Ordering::Acquire));
                    // An unbounded-channel send does not wait for the revoker;
                    // the callback remains short and does not re-enter Supervisor.
                    gate_committed_tx.send(()).expect("signal gate commit");
                    Ok::<(), ()>(())
                });
            (matches!(result, Ok(())), commits)
        });
        let (committed, commits) = commit_first_committer.join().expect("committer thread");
        commit_first_revoker.join().expect("revoker thread");
        assert!(committed);
        assert_eq!(commits, 1);
        assert_eq!(
            check_grant(
                commit_first_app,
                commit_first_placement.app_session_id,
                b"files.search"
            ),
            GrantCheck::ConsentRequired
        );
        assert!(record_exit_if_matches(
            commit_first_record.process_id,
            &commit_first_record
        ));

        // Also start both production operations together. Either lock order is
        // valid, but the result must match that one order and the final grant
        // must reflect the revoke.
        let racing_placement = LaunchPlacement {
            app_session_id: AppSessionId(0xA221),
            node_id: NodeId(0xA222),
            workspace_id: Some(WorkspaceId(0xA223)),
        };
        let (racing_app, racing_record) = register_allowed_launch(
            b"org.nagi.commit-race-simultaneous",
            0xA224_0001,
            racing_placement,
        );
        let start = Arc::new(Barrier::new(3));
        let commit_start = Arc::clone(&start);
        let revoke_start = Arc::clone(&start);
        let racing_committer = thread::spawn(move || {
            commit_start.wait();
            let mut commits = 0;
            let result = authorize_launch_and_commit(&racing_record, &[b"files.search"], || {
                commits += 1;
                assert!(super::SUPERVISOR.locked.load(super::Ordering::Acquire));
                Ok::<(), ()>(())
            });
            let authorized = result.is_ok();
            let denied = matches!(
                result,
                Err(LaunchCommitError::Grant(GrantCheck::ConsentRequired))
            );
            (authorized, denied, commits)
        });
        let racing_revoker = thread::spawn(move || {
            revoke_start.wait();
            record_user_decision(
                &authenticated_user(),
                racing_app,
                b"files.search",
                GrantDecision::Ask,
            )
            .expect("revoke during gate attempt");
        });
        start.wait();
        let (authorized, denied, commits) = racing_committer.join().expect("committer thread");
        racing_revoker.join().expect("revoker thread");
        assert!(authorized ^ denied);
        assert_eq!(commits, if authorized { 1 } else { 0 });
        assert_eq!(
            check_grant(racing_app, racing_placement.app_session_id, b"files.search"),
            GrantCheck::ConsentRequired
        );
        assert!(record_exit_if_matches(
            racing_record.process_id,
            &racing_record
        ));
    }

    #[test]
    fn registry_lock_is_released_when_operation_unwinds() {
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_registry(|_| panic!("injected registry operation panic"));
        }));

        assert!(panic.is_err());
        assert_eq!(with_registry(|_| 7), Some(7));
    }
}
