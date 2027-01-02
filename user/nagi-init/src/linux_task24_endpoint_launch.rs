//! Assemble the maintained C3 launch slot and canonical C2 endpoint owner
//! inside the same PID 1 crate. The caller supplies the installed login
//! package and the existing policy owners.

use super::linux_boot_package_inputs::BootCatalogInputs;
use super::linux_c3_boot_launch::AuthenticatedBootService;
use super::linux_c3_boot_launch::TASK24_IDENTITY_PACKAGE_ID;
#[cfg(nagi_release_build)]
use super::linux_initial_login_c2::ReleaseSessionEnd;
use super::linux_owner_registration_console::BootConsentUiConnection;
#[path = "linux_task24_identity_readiness_wire.rs"]
mod wire;
use self::wire::{
    challenge_for as readiness_challenge, BROKER_APP, CHALLENGE_BYTES, REQUEST_TYPE, RESPONSE_TYPE,
};
use super::linux_x86_64_process::LinuxProcessOs;
use super::pid1_live_peer_supplier;
use super::pid1_owned_launch_lease::{BoundLaunchLease, ExactChildLaunchLease};
use super::task24_login_cancellation::{
    classify_login_denial_after_cleanup, LoginCleanupPoll, LoginCleanupWait,
    VerifiedLoginCancellation,
};
use super::BackendError;
use super::{
    ExecutablePayload, LinuxExecutionIdentity, ProcessEndpointPolicy, ProcessLaunch,
    ProcessLifecycle,
};
use super::{GateCommit, ProcessOs};
use libnagi::launch::LaunchRecord;
use libnagi::launch::{AppManifest, GrantCheck, LaunchPlacement};
#[cfg(nagi_release_build)]
use nagi_init_package_provider::package_trust::SystemPackageStore;
use nagi_init_package_provider::package_trust::{
    InstalledPackageBlobStore, PackageServiceGenerationLease, PackageServiceSessionOwner,
};
use nagi_init_spawn_contract::SpawnedProcessIdentity;
use nagi_sdk::app_contract::OrderingMetadata;
use nagi_sdk::AppId;
use nagi_service_contract::{
    CapabilityId, ContractVersion, OperationId, ServiceDescriptor, ServiceId, ServiceOperation,
};
use nagi_task37_receipt_supplier::service_effect::ServiceEffectOwnerId;
use pid1_live_peer_supplier::pidfd_process_instance::{
    LinuxPidfdKernel, PidfdProcessInstanceAuthority,
};
use pid1_live_peer_supplier::{LaunchRecordView, Pid1RunInstance, SupervisorLaunchAuthority};
use pid1_live_peer_supplier::{
    PeerDenial, PendingSpawnOwnedEndpoint, Pid1EndpointOwnerRegistry, Pid1LivePeerDirectory,
    Pid1RunOwnerLease, RouteConsentRequirement, ServiceHandshakeAttemptIds,
    ServiceHandshakeProtocol, Task24EndpointLaunchLease, TrustedInventory, TrustedManifest,
    TrustedNipcOperationRoute, TrustedRouteKey, TrustedServiceRequirements,
};
use std::num::NonZeroU64;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(any(
    all(linux_task24_initial_login_runtime, not(nagi_release_build)),
    all(nagi_release_build, feature = "desktop-login")
))]
use super::linux_initial_login_c2::C1InitialLoginAuthority;
#[cfg(linux_task24_initial_login_runtime)]
use super::linux_initial_login_c2::C2InitialLogin;
#[cfg(linux_task24_initial_login_runtime)]
use super::linux_initial_login_owner::LinuxInitialLoginOwner;
#[cfg(linux_task24_initial_login_runtime)]
use pid1_live_peer_supplier::SessionLease;

#[cfg(all(
    linux_task24_notes_consumer,
    linux_task24_initial_login_runtime,
    not(nagi_release_build)
))]
#[path = "linux_task24_notes_console.rs"]
mod notes_console;

#[cfg(all(
    linux_task24_notes_consumer,
    linux_task24_initial_login_runtime,
    linux_task24_desktop_shell,
    not(nagi_release_build)
))]
#[path = "linux_task24_desktop_shell.rs"]
mod desktop_shell;

#[cfg(any(
    all(
        feature = "linux-calendar-app",
        linux_task24_initial_login_runtime,
        not(nagi_release_build)
    ),
    all(
        linux_task24_notes_consumer,
        linux_task24_initial_login_runtime,
        linux_task24_desktop_shell,
        not(nagi_release_build)
    )
))]
impl crate::ui_console::NagiConsole for super::linux_owner_registration_console::BootOwnerConsole {
    fn present(&mut self, render: impl FnOnce(&mut crate::ui::Painter<'_>)) -> std::io::Result<()> {
        super::linux_owner_registration_console::BootOwnerConsole::present(self, render)
    }

    fn next_key_timeout(
        &mut self,
        timeout: std::time::Duration,
    ) -> std::io::Result<Option<libnagi::InputEvent>> {
        Ok(self.next_console_key_timeout(timeout)?.map(|key| key.event))
    }
}

#[cfg(all(linux_task24_calendar_app, not(nagi_release_build)))]
fn log_calendar_notice(notice: crate::calendar_console::CalendarNotice<'_>) {
    use sha2::{Digest, Sha256};
    match notice {
        crate::calendar_console::CalendarNotice::Ready { day, events } => {
            super::log_pid1_stderr(format_args!(
                "NAGI_DEV_CALENDAR_READY events={events} date={}",
                crate::calendar_console::date_label(day)
            ));
        }
        crate::calendar_console::CalendarNotice::Day { day, rows } => {
            let ids = rows
                .iter()
                .map(|event| event.id.as_str())
                .collect::<Vec<_>>()
                .join(",");
            super::log_pid1_stderr(format_args!(
                "NAGI_DEV_CALENDAR_DAY date={} rows={} ids={ids}",
                crate::calendar_console::date_label(day),
                rows.len()
            ));
        }
        crate::calendar_console::CalendarNotice::Saved { op, event, bytes } => {
            super::log_pid1_stderr(format_args!(
                "NAGI_DEV_CALENDAR_SAVED op={op} id={} bytes={} sha256={:x}",
                event.id.as_str(),
                bytes.len(),
                Sha256::digest(bytes)
            ));
        }
        crate::calendar_console::CalendarNotice::SaveFailed(reason) => {
            super::log_pid1_stderr(format_args!(
                "NAGI_DEV_CALENDAR_SAVE_FAILED reason={reason}"
            ));
        }
    }
}

#[cfg(all(
    linux_task24_notes_consumer,
    linux_task24_initial_login_runtime,
    linux_task24_desktop_shell,
    feature = "linux-files-desktop",
    not(nagi_release_build)
))]
#[path = "linux_task24_files_console.rs"]
mod files_console;

#[cfg(feature = "system-service-readiness")]
#[path = "linux_task24_identity_c2_adapter.rs"]
pub(super) mod identity_listener;

#[cfg(not(nagi_release_build))]
const LOGIN_PACKAGE_ID: &[u8] = b"org.nagi.dev.task24-login";
#[cfg(not(nagi_release_build))]
const LOGIN_PACKAGE_ENTRY: &[u8] = b"task24-login.elf";
#[cfg(nagi_release_build)]
const LOGIN_PACKAGE_ID: &[u8] = b"org.nagi.login";
#[cfg(nagi_release_build)]
const LOGIN_PACKAGE_ENTRY: &[u8] = b"login.elf";
const LOGIN_OPERATION: &str = "initial-login";
const LOGIN_PAYLOAD: &str = "nagi.auth.initial-login@1";
#[cfg(not(nagi_release_build))]
const LOGIN_PACKAGE_PIN: &str =
    include_str!(concat!(env!("OUT_DIR"), "/linux-dev-login-package-sha256"));

#[cfg(nagi_release_build)]
const RELEASE_SYSTEM_PACKAGES: &[(&str, &[u8])] = &[
    (
        "login.xapp",
        include_bytes!("../manifests/org.nagi.login.manifest"),
    ),
    (
        "notes.xapp",
        include_bytes!("../manifests/org.nagi.notes.manifest"),
    ),
    (
        "files.xapp",
        concat!(
            include_str!("../../nagi-isolated-app/manifests/org.nagi.files.manifest"),
            "entry=files.elf\n"
        )
        .as_bytes(),
    ),
    (
        "settings.xapp",
        include_bytes!("../../../apps/nagi-settings/manifests/org.nagi.settings.manifest"),
    ),
    (
        "calendar.xapp",
        include_bytes!("../manifests/org.nagi.calendar.manifest"),
    ),
    #[cfg(all(
        nagi_dev_home_input_acceptance,
        not(nagi_dev_home_search_acceptance),
        feature = "linux-home-app"
    ))]
    (
        "home.xapp",
        include_bytes!("../manifests/org.nagi.home.manifest"),
    ),
    #[cfg(all(
        nagi_dev_home_input_acceptance,
        nagi_dev_home_search_acceptance,
        feature = "linux-home-app"
    ))]
    (
        "home.xapp",
        include_bytes!("../manifests/org.nagi.home.search-dev.manifest"),
    ),
    #[cfg(all(nagi_dev_terminal_input_acceptance, feature = "linux-terminal-app"))]
    (
        "terminal.xapp",
        include_bytes!("../manifests/org.nagi.terminal.manifest"),
    ),
];

/// The packages that one release boot can launch.
#[cfg(nagi_release_build)]
pub(super) struct ReleasePackages<'key> {
    /// Built-in apps, selected only by this boot's verified System image.
    pub(super) system: PackageServiceSessionOwner<'key>,
    pub(super) system_store: SystemPackageStore,
    /// The development sample stays an app installed on Data.
    #[cfg(nagi_dev_sdk_sample)]
    pub(super) installed: PackageServiceSessionOwner<'key>,
    #[cfg(nagi_dev_sdk_sample)]
    pub(super) installed_store: super::LinuxInstalledPackagePersistence,
}

#[cfg(nagi_release_build)]
pub(super) fn restore_release_system_packages<'key>(
    product_key: &'key [u8; 32],
    system: &std::fs::File,
    root: &std::fs::File,
) -> Result<ReleasePackages<'key>, BackendError> {
    let open_store = || {
        let directory = root.try_clone().map_err(|_| BackendError::Unavailable)?;
        super::LinuxInstalledPackagePersistence::from_trusted_directory(directory, 0)
            .map_err(|_| BackendError::Unavailable)
    };
    let policy = nagi_package::InstallPolicy {
        developer_mode: false,
        require_signature: true,
    };
    let persistence = open_store()?;
    #[cfg(all(
        feature = "linux-dev-package-bootstrap-interruption",
        nagi_dev_package_bootstrap_interrupt
    ))]
    persistence
        .initialize_empty_index_with_development_pause(&mut || {
            super::log_pid1_stderr(format_args!(
                "NAGI_DEV_PACKAGE_BOOTSTRAP staged_before_publish"
            ));
            // The development runner stops the guest here. A subsequent boot
            // with the persisted staging file does not enter the pause.
            loop {
                std::thread::park();
            }
        })
        .map_err(|_| BackendError::IdentityRejected)?;
    #[cfg(not(all(
        feature = "linux-dev-package-bootstrap-interruption",
        nagi_dev_package_bootstrap_interrupt
    )))]
    persistence
        .initialize_empty_index()
        .map_err(|_| BackendError::IdentityRejected)?;
    // This is the first open of the release Data inventory for this boot.
    persistence
        .reclaim_unreferenced_at_boot()
        .map_err(|_| BackendError::IdentityRejected)?;
    // Data may still hold the built-in packages an earlier System installed.
    // They stay for that System to use after a rollback; this boot verifies
    // them with the rest of the inventory but never launches them.
    let installed = PackageServiceSessionOwner::restore_from_persistent_storage(
        Some(product_key),
        policy,
        &persistence,
        &persistence,
    )
    .map_err(|_| BackendError::IdentityRejected)?;
    let (owner, system_store, admitted) =
        admit_release_system_packages(product_key, system, &installed)?;
    // The sample is written to Data, so a System that this boot refuses must
    // be refused first.
    #[cfg(nagi_dev_sdk_sample)]
    let installed = {
        let mut installed = installed;
        install_development_sample(system, product_key, &mut installed, &open_store)?;
        installed
    };
    for line in admitted {
        super::log_pid1_stderr(format_args!("nagi-init: System package admitted {line}"));
    }
    Ok(ReleasePackages {
        system: owner,
        system_store,
        #[cfg(nagi_dev_sdk_sample)]
        installed,
        #[cfg(nagi_dev_sdk_sample)]
        installed_store: persistence,
    })
}

/// Check every built-in package of this System without writing anything. The
/// last value has one line for the boot log for each package.
#[cfg(nagi_release_build)]
fn admit_release_system_packages<'key>(
    product_key: &'key [u8; 32],
    system: &std::fs::File,
    installed: &PackageServiceSessionOwner<'key>,
) -> Result<
    (
        PackageServiceSessionOwner<'key>,
        SystemPackageStore,
        Vec<String>,
    ),
    BackendError,
> {
    let directory = system.try_clone().map_err(|_| BackendError::Unavailable)?;
    let (owner, system_store) = PackageServiceSessionOwner::from_system_packages(
        product_key,
        installed,
        RELEASE_SYSTEM_PACKAGES.len(),
        Box::new(move |index| {
            let (filename, _) = RELEASE_SYSTEM_PACKAGES.get(index)?;
            read_release_system_package(&directory, filename).ok()
        }),
    )
    .map_err(|_| BackendError::IdentityRejected)?;
    let mut lines = Vec::with_capacity(RELEASE_SYSTEM_PACKAGES.len());
    for &(_, manifest) in RELEASE_SYSTEM_PACKAGES {
        let id = nagi_package::PackageManifest::parse(manifest)
            .map_err(|_| BackendError::IdentityRejected)?;
        // Check the bytes a launch will read, not a separate earlier copy.
        let bytes = owner
            .read_installed_system_service_package(id.id(), &system_store)
            .map_err(|_| BackendError::IdentityRejected)?;
        verify_release_system_package(&bytes, product_key, manifest)?;
        let admitted = owner
            .capture_for_system_service(&bytes, id.id())
            .map_err(|_| BackendError::IdentityRejected)?;
        let hex = |digest: &[u8; 32]| -> String {
            digest.iter().map(|byte| format!("{byte:02x}")).collect()
        };
        lines.push(format!(
            "{} {} {} {}",
            String::from_utf8_lossy(id.id()),
            admitted.generation(),
            hex(admitted.signed_package_sha256()),
            hex(admitted.executable_sha256()),
        ));
    }
    Ok((owner, system_store, lines))
}

/// Install the development sample on Data, or reuse an identical copy.
#[cfg(all(nagi_release_build, nagi_dev_sdk_sample))]
fn install_development_sample(
    system: &std::fs::File,
    product_key: &[u8; 32],
    installed: &mut PackageServiceSessionOwner<'_>,
    open_store: &dyn Fn() -> Result<super::LinuxInstalledPackagePersistence, BackendError>,
) -> Result<(), BackendError> {
    use nagi_init_package_provider::package_trust::PackageServiceSessionOwnerError;

    let bytes = read_release_system_package(system, "hello-nagi-dev.xapp")?;
    let expected = verify_release_system_package(
        &bytes,
        product_key,
        include_bytes!("../../../samples/hello-nagi/manifest-linux-dev.manifest"),
    )?;
    match installed.read_installed_system_service_package(expected.id(), &open_store()?) {
        Ok(current) if current == bytes => Ok(()),
        Err(PackageServiceSessionOwnerError::NotInstalled) => installed
            .install_with_persistent_storage(
                &bytes,
                nagi_package::InstallPolicy {
                    developer_mode: false,
                    require_signature: true,
                },
                &mut open_store()?,
                &mut open_store()?,
            )
            .map(|_| ())
            .map_err(|_| BackendError::IdentityRejected),
        _ => Err(BackendError::IdentityRejected),
    }
}

#[cfg(nagi_release_build)]
fn read_release_system_package(
    system: &std::fs::File,
    filename: &str,
) -> Result<Vec<u8>, BackendError> {
    use rustix::fs::{openat2, Mode, OFlags, ResolveFlags};
    use std::io::Read;

    let file = openat2(
        system,
        filename,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .map(std::fs::File::from)
    .map_err(|_| BackendError::Unavailable)?;
    if !file
        .metadata()
        .map_err(|_| BackendError::Unavailable)?
        .is_file()
    {
        return Err(BackendError::IdentityRejected);
    }
    let mut bytes = Vec::new();
    file.take((nagi_package::MAX_PACKAGE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| BackendError::Unavailable)?;
    Ok(bytes)
}

#[cfg(nagi_release_build)]
fn verify_release_system_package(
    bytes: &[u8],
    product_key: &[u8; 32],
    manifest: &[u8],
) -> Result<nagi_package::PackageManifest, BackendError> {
    let package =
        nagi_package::PackageView::parse(bytes).map_err(|_| BackendError::IdentityRejected)?;
    let expected = nagi_package::PackageManifest::parse(manifest)
        .map_err(|_| BackendError::IdentityRejected)?;
    if !package.is_signed_by(product_key)
        || package.manifest() != expected
        || !package.resources().is_empty()
        || !package.schemas().is_empty()
    {
        return Err(BackendError::IdentityRejected);
    }
    super::ExecutablePayload::from_package_executable(package.executable())
        .map_err(|_| BackendError::IdentityRejected)?;
    Ok(expected)
}

/// A boot-selected Login package with its exact installed generation retained.
pub(super) struct VerifiedLoginChild<'owner> {
    executable: Box<[u8]>,
    manifest: AppManifest,
    trusted_manifest: TrustedManifest,
    owner: &'owner PackageServiceSessionOwner<'owner>,
    generation: PackageServiceGenerationLease<'owner>,
}

impl<'owner> VerifiedLoginChild<'owner> {
    #[cfg(not(nagi_release_build))]
    pub(super) fn load(
        owner: &'owner PackageServiceSessionOwner<'owner>,
        blobs: &dyn InstalledPackageBlobStore,
    ) -> Result<Option<Self>, BackendError> {
        if LOGIN_PACKAGE_PIN.is_empty() {
            return Ok(None);
        }
        let bytes = owner
            .read_installed_system_service_package(LOGIN_PACKAGE_ID, blobs)
            .map_err(|_| BackendError::Unavailable)?;
        use sha2::{Digest, Sha256};
        if format!("{:x}", Sha256::digest(&bytes)) != LOGIN_PACKAGE_PIN {
            return Err(BackendError::IdentityRejected);
        }
        Self::bind(owner, &bytes).map(Some)
    }

    #[cfg(nagi_release_build)]
    pub(super) fn load_release(
        owner: &'owner PackageServiceSessionOwner<'owner>,
        blobs: &dyn InstalledPackageBlobStore,
    ) -> Result<Self, BackendError> {
        let bytes = owner
            .read_installed_system_service_package(LOGIN_PACKAGE_ID, blobs)
            .map_err(|_| BackendError::Unavailable)?;
        Self::bind(owner, &bytes)
    }

    fn bind(
        owner: &'owner PackageServiceSessionOwner<'owner>,
        bytes: &[u8],
    ) -> Result<Self, BackendError> {
        let snapshot = owner
            .capture_for_system_service(bytes, LOGIN_PACKAGE_ID)
            .map_err(|_| BackendError::IdentityRejected)?;
        let package =
            nagi_package::PackageView::parse(bytes).map_err(|_| BackendError::IdentityRejected)?;
        let signed = package.manifest();
        if signed.entry() != LOGIN_PACKAGE_ENTRY || signed.grants().next().is_some() {
            return Err(BackendError::IdentityRejected);
        }
        let manifest = AppManifest::from_declaration(signed.id(), signed.grants())
            .map_err(|_| BackendError::IdentityRejected)?;
        let trusted_manifest = TrustedManifest::from_verified_installed_manifest(
            snapshot.app_id().0,
            snapshot.generation(),
            signed.grants().map(|grant| grant.to_vec()),
        )
        .ok_or(BackendError::IdentityRejected)?;
        let executable = Box::from(package.executable());
        ExecutablePayload::from_package_executable(&executable)
            .map_err(|_| BackendError::ProtocolViolation)?;
        let generation = owner
            .lease_for_system_service_dispatch(&snapshot)
            .map_err(|_| BackendError::IdentityRejected)?;
        Ok(Self {
            executable,
            manifest,
            trusted_manifest,
            owner,
            generation,
        })
    }

    pub(super) fn package_generation(&self) -> u64 {
        self.generation.snapshot().generation()
    }
}

impl TrustedInventory for VerifiedLoginChild<'_> {
    fn installed_manifest(&self, app_id: u64) -> Result<Option<TrustedManifest>, PeerDenial> {
        if app_id != self.generation.snapshot().app_id().0 {
            return Ok(None);
        }
        self.owner
            .lease_for_system_service_dispatch(self.generation.snapshot())
            .map_err(|_| PeerDenial::InventoryUnavailable)?;
        Ok(Some(self.trusted_manifest.clone()))
    }

    fn generation_is_current(
        &self,
        app_id: u64,
        generation: NonZeroU64,
    ) -> Result<bool, PeerDenial> {
        let current = self.generation.snapshot();
        if app_id != current.app_id().0 || generation.get() != current.generation() {
            return Ok(false);
        }
        self.owner
            .lease_for_system_service_dispatch(current)
            .map_err(|_| PeerDenial::InventoryUnavailable)?;
        Ok(true)
    }

    fn with_current_manifests(
        &self,
        requested: &[(u64, NonZeroU64)],
        inspect: &mut dyn FnMut(&[TrustedManifest]) -> Result<(), PeerDenial>,
    ) -> Result<(), PeerDenial> {
        let [(app_id, generation)] = requested else {
            return Err(PeerDenial::StaleManifest);
        };
        let current = self.generation.snapshot();
        if *app_id != current.app_id().0 || generation.get() != current.generation() {
            return Err(PeerDenial::StaleManifest);
        }
        let _lease = self
            .owner
            .lease_for_system_service_dispatch(current)
            .map_err(|_| PeerDenial::InventoryUnavailable)?;
        inspect(std::slice::from_ref(&self.trusted_manifest))
    }
}

pub(super) struct BootLoginSupervisor;

impl SupervisorLaunchAuthority for BootLoginSupervisor {
    type Record = LaunchRecord;

    fn resolve(&self, process_id: u32) -> Option<LaunchRecord> {
        crate::supervisor::resolve(process_id)
    }

    fn authorize_and_commit<T>(
        &self,
        record: LaunchRecord,
        capabilities: &[&[u8]],
        commit: impl FnOnce() -> Result<T, PeerDenial>,
    ) -> Result<T, PeerDenial> {
        use crate::supervisor::LaunchCommitError;
        let mut result = None;
        crate::supervisor::authorize_launch_and_commit(&record, capabilities, || {
            result = Some(commit()?);
            Ok(())
        })
        .map_err(|error| match error {
            LaunchCommitError::RegistryUnavailable => PeerDenial::Unavailable,
            LaunchCommitError::RecordMismatch | LaunchCommitError::Grant(GrantCheck::NotLive) => {
                PeerDenial::NotLive
            }
            LaunchCommitError::Grant(GrantCheck::NotDeclared) => PeerDenial::NotDeclared,
            LaunchCommitError::Grant(GrantCheck::ConsentRequired) => PeerDenial::ConsentRequired,
            LaunchCommitError::Grant(GrantCheck::Denied) => PeerDenial::ConsentDenied,
            LaunchCommitError::Grant(GrantCheck::Granted) => PeerDenial::Unavailable,
            LaunchCommitError::Commit(error) => error,
        })?;
        result.ok_or(PeerDenial::Unavailable)
    }
}

#[path = "../candidates/linux-broker-stage25/stage25/task24_gate_callsite.rs"]
mod gate;

impl<R: LaunchRecordView> ExactChildLaunchLease<R> for Task24EndpointLaunchLease<R> {
    fn matches_spawn(&self, process: &SpawnedProcessIdentity, record: &R) -> bool {
        Task24EndpointLaunchLease::matches_spawn(self, process, record)
    }
}

pub(super) type LoginLease = Task24EndpointLaunchLease<LaunchRecord>;
pub(super) type LoginLifecycle =
    ProcessLifecycle<LinuxProcessOs, ServiceId, LaunchRecord, LoginLease>;

#[cfg(all(
    linux_task24_initial_login_runtime,
    feature = "system-service-readiness"
))]
pub(super) type BootIdentityHandshakes<'a> =
    pid1_live_peer_supplier::Pid1CompletedServiceHandshakeOwner<
        'a,
        PidfdProcessInstanceAuthority<LinuxPidfdKernel>,
    >;

pub(super) struct BootLoginRun {
    pub(super) directory: Pid1LivePeerDirectory<LaunchRecord>,
    pub(super) run_owner: Pid1RunOwnerLease,
    pub(super) instances: PidfdProcessInstanceAuthority<LinuxPidfdKernel>,
    pub(super) registry: Pid1EndpointOwnerRegistry,
    pub(super) identity_ready: Option<IdentityReadyProtocol>,
}

impl BootLoginRun {
    pub(super) fn begin(catalogs: &BootCatalogInputs) -> Result<Self, BackendError> {
        let directory = Pid1LivePeerDirectory::new();
        let run_owner = directory
            .begin_run_owner_lease()
            .map_err(|_| BackendError::Unavailable)?;
        #[cfg(not(nagi_release_build))]
        let identity_ready = IdentityReadyProtocol::from_verified_catalog(catalogs, &run_owner);
        #[cfg(nagi_release_build)]
        let identity_ready =
            IdentityReadyProtocol::from_release_catalog(&catalogs.catalog, &run_owner);
        #[cfg(not(nagi_release_build))]
        if catalogs.ready_plan.is_some() && identity_ready.is_none() {
            super::log_pid1_stderr(format_args!(
                "nagi-init: development READY plan does not select the boot Identity operation"
            ));
        }
        Ok(Self {
            directory,
            run_owner,
            instances: PidfdProcessInstanceAuthority::new(LinuxPidfdKernel),
            registry: Pid1EndpointOwnerRegistry::new(),
            identity_ready,
        })
    }

    /// Bind the pending service listener to the run that owns its signed plan.
    #[cfg(any(linux_task24_initial_login_runtime, nagi_release_build))]
    pub(super) fn prepare_identity_listener(
        &self,
    ) -> Result<PendingSpawnOwnedEndpoint, BackendError> {
        self.identity_ready
            .as_ref()
            .ok_or(BackendError::Unavailable)?
            .prepare_listener(&self.run_owner)
    }
}

/// The fixed read-only Identity readiness operation selected by the signed
/// release catalog or, in Developer Preview, by its signed Task24 plan.
pub(super) struct IdentityReadyProtocol {
    route: TrustedRouteKey,
    service_id: String,
    catalog_generation: NonZeroU64,
    destination: AppId,
    credentials: (u32, u32),
    attempt: Mutex<Option<IdentityHandshakeAttempt>>,
}

struct IdentityHandshakeAttempt {
    challenge: [u8; CHALLENGE_BYTES],
    confirmed_on_control: bool,
}

impl IdentityReadyProtocol {
    #[cfg(not(nagi_release_build))]
    fn from_verified_catalog(
        catalogs: &BootCatalogInputs,
        run: &Pid1RunOwnerLease,
    ) -> Option<Self> {
        let plan = catalogs.ready_plan.as_ref()?;
        let [mandatory] = plan.mandatory_routes() else {
            return None;
        };
        let descriptor = catalogs.catalog.descriptor();
        let service_id = descriptor.service_id().as_str();
        let service_selector = AppId::from_identifier(service_id.as_bytes());
        let operation = AppId::from_identifier(REQUEST_TYPE.as_bytes());
        if descriptor.package_id() != TASK24_IDENTITY_PACKAGE_ID
            || descriptor.generation() != plan.generation()
            || mandatory.service_id.get() != service_selector.0
            || mandatory.operation_id.get() != operation.0
            || (mandatory.version_major, mandatory.version_minor) != (1, 0)
        {
            return None;
        }
        Some(Self {
            route: TrustedRouteKey::from_canonical_route(
                service_selector.0,
                operation.0,
                1,
                0,
                run.generation().get(),
            )?,
            service_id: service_id.to_owned(),
            catalog_generation: plan.generation(),
            destination: AppId::from_identifier(TASK24_IDENTITY_PACKAGE_ID.as_bytes()),
            credentials: descriptor.credentials(),
            attempt: Mutex::new(None),
        })
    }

    /// Release Identity's readiness route is a fixed product NIPC contract.
    /// Its service ID, package generation and credentials come only from the
    /// already signature-verified boot catalog; Developer Preview's optional
    /// ReadyPlan is not a release input.
    #[cfg(nagi_release_build)]
    fn from_release_catalog(
        catalog: &nagi_system_service_launch::VerifiedBootCatalog,
        run: &Pid1RunOwnerLease,
    ) -> Option<Self> {
        let descriptor = catalog.descriptor();
        if descriptor.package_id() != TASK24_IDENTITY_PACKAGE_ID {
            return None;
        }
        let service_id = descriptor.service_id().as_str();
        let service_selector = AppId::from_identifier(service_id.as_bytes());
        let operation = AppId::from_identifier(REQUEST_TYPE.as_bytes());
        Some(Self {
            route: TrustedRouteKey::from_canonical_route(
                service_selector.0,
                operation.0,
                1,
                0,
                run.generation().get(),
            )?,
            service_id: service_id.to_owned(),
            catalog_generation: descriptor.generation(),
            destination: AppId::from_identifier(TASK24_IDENTITY_PACKAGE_ID.as_bytes()),
            credentials: descriptor.credentials(),
            attempt: Mutex::new(None),
        })
    }

    pub(super) fn confirm_control_challenge(
        &self,
        challenge: &[u8; CHALLENGE_BYTES],
    ) -> Result<(), PeerDenial> {
        let mut attempt = self
            .attempt
            .try_lock()
            .map_err(|_| PeerDenial::Unavailable)?;
        let attempt = attempt.as_mut().ok_or(PeerDenial::HandshakeIncomplete)?;
        if attempt.confirmed_on_control || &attempt.challenge != challenge {
            return Err(PeerDenial::HandshakeIncomplete);
        }
        attempt.confirmed_on_control = true;
        Ok(())
    }

    /// Prepare the owner-derived service locator and retain its listener
    /// for C3's pre-exec gate. This does not publish a live registration.
    #[cfg(any(linux_task24_initial_login_runtime, nagi_release_build))]
    fn prepare_listener(
        &self,
        run: &Pid1RunOwnerLease,
    ) -> Result<PendingSpawnOwnedEndpoint, BackendError> {
        use sha2::{Digest, Sha256};

        let service = ServiceId::new(self.service_id.as_str())
            .map_err(|_| BackendError::ProtocolViolation)?;
        let version = ContractVersion::new(1, 0).map_err(|_| BackendError::ProtocolViolation)?;
        let operation =
            OperationId::new("readiness").map_err(|_| BackendError::ProtocolViolation)?;
        let label = CapabilityId::new("auth.identity-readiness")
            .map_err(|_| BackendError::ProtocolViolation)?;
        let descriptor = ServiceDescriptor::new(
            service,
            [version],
            [ServiceOperation::new(operation.clone(), Some(label))],
        )
        .map_err(|_| BackendError::ProtocolViolation)?;
        let mut binding = Sha256::new();
        binding.update(b"Nagi Task24 Identity readiness owner v1\0");
        binding.update(self.service_id.as_bytes());
        binding.update(self.catalog_generation.get().to_be_bytes());
        binding.update(run.generation().get().to_be_bytes());
        let mut owner = [0; 16];
        owner.copy_from_slice(&binding.finalize()[..16]);
        let route = TrustedNipcOperationRoute::from_service_contract(
            self.route,
            self.destination.0,
            REQUEST_TYPE,
            &descriptor,
            version,
            &operation,
            ServiceEffectOwnerId::new(owner),
        )
        .map_err(|_| BackendError::ProtocolViolation)?;
        prepare_task24_endpoint_directory()?;
        PendingSpawnOwnedEndpoint::bind_for_spawn(
            run.run(),
            route,
            self.credentials.0,
            self.credentials.1,
        )
        .map_err(|_| BackendError::Unavailable)
    }
}

impl ServiceHandshakeProtocol for IdentityReadyProtocol {
    fn route(&self) -> TrustedRouteKey {
        self.route
    }

    fn system_service_slot(&self) -> Option<(&str, NonZeroU64)> {
        Some((&self.service_id, self.catalog_generation))
    }

    fn source_app_id(&self) -> AppId {
        BROKER_APP
    }

    fn destination_app_id(&self) -> AppId {
        self.destination
    }

    fn request_payload_type(&self) -> &str {
        REQUEST_TYPE
    }

    fn response_payload_type(&self) -> &str {
        RESPONSE_TYPE
    }

    fn ordering(&self) -> OrderingMetadata {
        OrderingMetadata {
            timestamp_micros: None,
            sequence: None,
        }
    }

    fn build_request_payload(
        &self,
        ids: ServiceHandshakeAttemptIds,
    ) -> Result<Vec<u8>, PeerDenial> {
        let mut attempt = self
            .attempt
            .try_lock()
            .map_err(|_| PeerDenial::Unavailable)?;
        if attempt.is_some() {
            return Err(PeerDenial::HandshakeIncomplete);
        }
        *attempt = Some(IdentityHandshakeAttempt {
            challenge: readiness_challenge(ids.request_id(), ids.correlation_id()),
            confirmed_on_control: false,
        });
        Ok(Vec::new())
    }

    fn validate_response_payload(&self, payload: &[u8]) -> Result<(), PeerDenial> {
        let attempt = self
            .attempt
            .try_lock()
            .map_err(|_| PeerDenial::Unavailable)?;
        if !attempt.as_ref().is_some_and(|attempt| {
            attempt.confirmed_on_control && attempt.challenge.as_slice() == payload
        }) {
            return Err(PeerDenial::HandshakeIncomplete);
        }
        Ok(())
    }
}

/// Pre-Session route from the recovered system-service binding and this
/// exact C2 run. Only the first-checkout path can take its broker route.
pub(super) struct BootInitialLoginRoute {
    run: Pid1RunInstance,
    boot_binding: [u8; 32],
    pub(super) destination: nagi_sdk::AppId,
    route: TrustedNipcOperationRoute,
}

impl BootInitialLoginRoute {
    pub(super) fn from_recovered_boot(
        boot: &AuthenticatedBootService<'_>,
        run: &BootLoginRun,
    ) -> Result<Self, PeerDenial> {
        use sha2::{Digest, Sha256};

        let instance = run.run_owner.run();
        if !instance.is_active() {
            return Err(PeerDenial::StaleRun);
        }
        let scope = boot.recovery_scope();
        let service =
            ServiceId::new(scope.service_id()).map_err(|_| PeerDenial::UnknownNipcRoute)?;
        let operation =
            OperationId::new(LOGIN_OPERATION).map_err(|_| PeerDenial::UnknownNipcOperation)?;
        let version = ContractVersion::new(1, 0).map_err(|_| PeerDenial::UnknownNipcOperation)?;
        let service_selector = nagi_model::AppId::from_identifier(service.as_str().as_bytes());
        let operation_selector = nagi_model::AppId::from_identifier(LOGIN_PAYLOAD.as_bytes());
        let key = TrustedRouteKey::from_canonical_route(
            service_selector.0,
            operation_selector.0,
            version.major(),
            version.minor(),
            instance.generation().get(),
        )
        .ok_or(PeerDenial::UnknownNipcRoute)?;

        // The generic C2 route descriptor requires a capability label. This
        // operation enters only the pre-Session checkout, is excluded from
        // the general mapper, and the pinned child declares no grants.
        let label = CapabilityId::new("auth.initial-login").map_err(|_| PeerDenial::NotDeclared)?;
        let descriptor = ServiceDescriptor::new(
            service,
            [version],
            [ServiceOperation::new(operation.clone(), Some(label))],
        )
        .map_err(|_| PeerDenial::UnknownNipcOperation)?;
        let mut binding = Sha256::new();
        binding.update(b"Nagi initial login route owner v1\0");
        binding.update(scope.binding_digest());
        binding.update(instance.generation().get().to_be_bytes());
        let digest = binding.finalize();
        let mut owner = [0; 16];
        owner.copy_from_slice(&digest[..16]);
        let route = TrustedNipcOperationRoute::from_service_contract(
            key,
            scope.package_app_id(),
            LOGIN_PAYLOAD,
            &descriptor,
            version,
            &operation,
            ServiceEffectOwnerId::new(owner),
        )?;
        Ok(Self {
            run: instance.clone(),
            boot_binding: *scope.binding_digest(),
            destination: nagi_sdk::AppId(scope.package_app_id()),
            route,
        })
    }

    pub(super) fn matches(&self, boot: &AuthenticatedBootService<'_>, run: &BootLoginRun) -> bool {
        self.run.is_active()
            && self.run.is_same_run(run.run_owner.run())
            && &self.boot_binding == boot.recovery_scope().binding_digest()
    }
}

pub(super) struct EndpointOwners<'a> {
    pub(super) run: &'a BootLoginRun,
    pub(super) consent: &'a BootConsentUiConnection,
}

impl EndpointOwners<'_> {
    fn retire(
        &self,
        lease: &mut BoundLaunchLease<LoginLease, LaunchRecord>,
    ) -> Result<(), BackendError> {
        gate::retire_task41_endpoint_after_exact_reap(
            lease,
            &self.run.directory,
            &self.run.instances,
            self.run.run_owner.readiness_boundary(),
        )
    }
}

pub(super) fn revoke_login_record(pid: u32, launch: &LaunchRecord) -> Result<(), BackendError> {
    if crate::supervisor::record_exit_if_matches(pid, launch) {
        Ok(())
    } else {
        Err(BackendError::Revoked)
    }
}

pub(super) fn new_lifecycle() -> LoginLifecycle {
    LoginLifecycle::new_with_launch_lease(LinuxProcessOs)
}

pub(super) struct LoginChildLaunch {
    pub(super) service: ServiceId,
    pub(super) credentials: LinuxExecutionIdentity,
    pub(super) placement: LaunchPlacement,
}

#[cfg(any(
    all(linux_task24_initial_login_runtime, not(nagi_release_build)),
    all(nagi_release_build, feature = "desktop-login")
))]
pub(super) type BootLoginIssuer<'boot> = C1InitialLoginAuthority<
    'boot,
    nagi_identity_session::LinuxIdentitySnapshotStore,
    nagi_identity_session::LinuxIdentityIdSource,
    nagi_identity_session::LinuxIdentityClock,
    nagi_identity_session::C1LinuxBootIdentityAuthorizer,
    nagi_identity_session::C1LinuxGuestProfileCleanupUnavailable,
    nagi_identity_session::LinuxIdentityEventSink,
>;

#[cfg(all(
    nagi_release_build,
    linux_task24_initial_login_runtime,
    linux_boot_owner_registration,
    feature = "system-service-readiness"
))]
#[allow(clippy::too_many_arguments)]
pub(super) fn run_release_login(
    boot: &AuthenticatedBootService<'_>,
    mut recovered: super::linux_c3_boot_launch::linux_c1_boot_recovery::SelectedBootIdentityRuntime<
        '_,
        '_,
    >,
    package: &VerifiedLoginChild<'_>,
    run: &BootLoginRun,
    identity_handshakes: &BootIdentityHandshakes<'_>,
    identity_listener: &identity_listener::PendingIdentityListener,
    packages: &ReleasePackages<'_>,
    storage: &mut crate::profile_volume_notes_owner::AppStorageOwners,
    startup_stop: &mut Option<super::linux_startup_stop::StartupStop>,
    #[cfg(nagi_dev_local_ai)] development_model_mount: Option<
        &std::sync::Arc<super::linux_mount_prerequisites::development_model::DevelopmentModelMount>,
    >,
    #[cfg(nagi_dev_servo_media)] development_servo_media: Option<
        &std::sync::Arc<super::linux_mount_prerequisites::development_servo::VerifiedServoWorker>,
    >,
) -> Result<(), BackendError> {
    use super::linux_owner_registration_console::{
        task24_input::RequestRoute, BootOwnerConsole, UnlockInputOutcome,
    };

    let route = BootInitialLoginRoute::from_recovered_boot(boot, run)
        .map_err(|_| BackendError::IdentityRejected)?;
    if !route.matches(boot, run) {
        return Err(BackendError::IdentityRejected);
    }
    let mut console = BootOwnerConsole::open().map_err(|_| BackendError::Unavailable)?;
    let name = recovered
        .release_owner_login_name(&mut console)
        .map_err(|_| BackendError::Unavailable)?;
    #[cfg(all(feature = "linux-dev-second-profile", nagi_dev_second_profile))]
    {
        recovered
            .register_development_second_profile()
            .and_then(|(user, profile)| storage.prepare_development_second_profile(user, &profile))
            .map_err(|error| {
                super::log_pid1_stderr(format_args!("NAGI_DEV_SECOND_PROFILE_FAILED {error}"));
                BackendError::Unavailable
            })?;
        super::log_pid1_stderr(format_args!("NAGI_DEV_SECOND_PROFILE_READY"));
    }
    let mut locale = recovered.system_locale();
    let mut unlock = crate::login_screen::LinuxOwnerUnlock::new(&name, locale);
    // Failing earlier than this leaves the reason for the caller to show.
    super::linux_startup_stop::hand_over_display(startup_stop, || console.present_unlock(&unlock))
        .map_err(|_| BackendError::Unavailable)?;
    let consent = console
        .consent_connection()
        .map_err(|_| BackendError::Unavailable)?;
    let owners = EndpointOwners {
        run,
        consent: &consent,
    };
    let (mut request, key) = new_release_unlock_request()?;
    let mut authority = recovered
        .into_initial_login_authority(key, None)
        .map_err(|_| BackendError::IdentityRejected)?;
    unlock.resume_throttle(
        authority
            .login_failures()
            .map_err(|_| BackendError::Unavailable)?,
    );

    let mut selection = LoginChildLaunch {
        service: ServiceId::new("org.nagi.login").map_err(|_| BackendError::ProtocolViolation)?,
        credentials: LinuxExecutionIdentity {
            uid: 65_534,
            gid: 65_534,
        },
        placement: LaunchPlacement {
            app_session_id: nagi_model::AppSessionId(1),
            node_id: nagi_model::NodeId(1),
            workspace_id: None,
        },
    };
    let mut lifecycle = new_lifecycle();
    let mut lifecycle_ready = false;
    loop {
        let input = console
            .read_unlock(&mut unlock, || boot.poll_task24_required_identity_exit())
            .map_err(|_| BackendError::Unavailable)?;
        match boot.poll_task24_required_identity_exit() {
            Ok(false) => {}
            Ok(true) => {
                return Err(super::linux_release_desktop::release_login_revoked(
                    "unlock",
                    "identity_exited",
                ))
            }
            Err(_) => {
                return Err(super::linux_release_desktop::release_login_revoked(
                    "unlock",
                    "identity_monitor",
                ))
            }
        }
        let UnlockInputOutcome::Submitted(submission) = input else {
            // read_unlock has already erased the password and repainted the form.
            confirm_release_unlock_idle(&authority, &lifecycle, run)?;
            continue;
        };
        let deadline = Instant::now() + Duration::from_secs(300);
        let wire = RequestRoute {
            destination: route.destination,
            request,
        };
        match start_verified_login(
            &mut lifecycle,
            &selection,
            package,
            &route,
            &owners,
            &authority,
            |channel| submission.submit(channel, wire, deadline),
            deadline,
        ) {
            Ok(attached) => {
                let desktop = (|| {
                    let mut login_live =
                        super::task24_login_cancellation::ReleaseLoginChildLiveness::new();
                    if !login_live.observe(|| attached.child.is_current()) {
                        return Err(super::linux_release_desktop::release_login_revoked(
                            "after_session_commit",
                            "login_child",
                        ));
                    }
                    authority
                        .reset_login_failures()
                        .map_err(|_| BackendError::Unavailable)?;
                    let _readiness = if !lifecycle_ready {
                        Some(
                            boot.complete_and_publish_identity_ready(
                                &authority,
                                attached.lease,
                                run,
                                identity_handshakes,
                                identity_listener,
                                || {
                                    // The Identity handshake can outlive Login. Check the
                                    // retained pidfd inside the final readiness callback,
                                    // without re-entering lifecycle or Supervisor gates.
                                    login_live.publish_if_live(
                                        || attached.child.pidfd_is_live(),
                                        PeerDenial::NotLive,
                                        || {
                                            super::publish_lifecycle_ready(&mut lifecycle_ready)
                                                .map_err(|_| PeerDenial::Unavailable)
                                        },
                                    )
                                },
                            )
                            .map_err(|error| {
                                super::log_pid1_stderr(format_args!(
                                    "nagi-init: release Identity readiness failed ({error:?})"
                                ));
                                BackendError::IdentityRejected
                            })?,
                        )
                    } else {
                        None
                    };
                    if !login_live.observe(|| attached.child.is_current()) {
                        return Err(super::linux_release_desktop::release_login_revoked(
                            "after_identity_ready",
                            "login_child",
                        ));
                    }
                    #[cfg(all(
                        feature = "linux-dev-package-bootstrap-interruption",
                        nagi_dev_package_bootstrap_interrupt
                    ))]
                    if _readiness.is_some() {
                        // The development runner matches this live Login package
                        // lease against the signed inventory after guest shutdown.
                        let snapshot = package.generation.snapshot();
                        let hex = |digest: &[u8; 32]| -> String {
                            digest.iter().map(|byte| format!("{byte:02x}")).collect()
                        };
                        super::log_pid1_stderr(format_args!(
                            "NAGI_DEV_PACKAGE_BOOTSTRAP_LOGIN {} {} {}",
                            snapshot.generation(),
                            hex(snapshot.signed_package_sha256()),
                            hex(snapshot.executable_sha256()),
                        ));
                    }
                    #[cfg(feature = "linux-notification-owner")]
                    let notifications = {
                        use super::linux_notification_runtime::DesktopNotificationOwner;

                        let owner = authority
                            .request_notification_snapshot(attached.lease, storage)
                            .ok()
                            .and_then(|snapshot| {
                                DesktopNotificationOwner::new(snapshot, attached.lease).ok()
                            });
                        if let (Some(owner), Some(readiness)) = (&owner, _readiness) {
                            if let Err(error) = owner.publish_identity_ready(readiness) {
                                // READY already committed. An uncertain notification write
                                // does not replay the lifecycle event or revoke the Desktop.
                                super::log_pid1_stderr(format_args!(
                                    "nagi-init: Identity notification {}",
                                    error.code()
                                ));
                            }
                        }
                        owner
                    };
                    super::linux_release_desktop::run(
                        &mut console,
                        boot,
                        &authority,
                        attached.lease,
                        packages,
                        storage,
                        #[cfg(nagi_dev_local_ai)]
                        development_model_mount,
                        #[cfg(nagi_dev_servo_media)]
                        development_servo_media,
                        #[cfg(feature = "linux-notification-owner")]
                        notifications.as_ref(),
                        locale,
                        #[cfg(feature = "linux-files-app")]
                        &attached.child,
                        || {
                            login_live.observe(|| {
                                attached.child.is_current()
                                    && lifecycle.active_len() == 1
                                    && matches!(
                                        lifecycle.poll_with_launch_lease(
                                            revoke_login_record,
                                            |lease, _| owners.retire(lease),
                                        ),
                                        Ok(None)
                                    )
                            })
                        },
                    )
                })();
                // Clear immediately, then retry after exact child cleanup if
                // the output path reported that neither a neutral frame nor a
                // hardware blank was confirmed. Unlock stays closed until a
                // safe display state is confirmed.
                let mut display_cleared =
                    super::linux_release_desktop::clear_surface_view(&mut console).is_ok();
                let _ = lifecycle.shutdown_with_launch_lease(revoke_login_record, |lease, _| {
                    owners.retire(lease)
                });
                let mut next_display_retry = Instant::now();
                let cleaned = matches!(
                    super::task24_login_cancellation::wait_for_release_child_cleanup(|| {
                        if !display_cleared && Instant::now() >= next_display_retry {
                            display_cleared =
                                super::linux_release_desktop::clear_surface_view(&mut console)
                                    .is_ok();
                            next_display_retry = Instant::now() + Duration::from_millis(250);
                        }
                        let login = poll_login_cleanup(&mut lifecycle, &owners);
                        #[cfg(nagi_dev_local_ai)]
                        if login == LoginCleanupPoll::Complete
                            && !super::linux_x86_64_process::poll_local_ai_retired()
                        {
                            return LoginCleanupPoll::Pending;
                        }
                        login
                    }),
                    LoginCleanupWait::Complete
                );
                if !display_cleared {
                    display_cleared =
                        super::linux_release_desktop::clear_surface_view(&mut console).is_ok();
                }
                if !display_cleared {
                    super::log_pid1_stderr(format_args!(
                        "nagi-init: release display could not be cleared; unlock remains closed"
                    ));
                }
                let end = match &desktop {
                    Ok(_) => ReleaseSessionEnd::UserLogout,
                    Err(_) => ReleaseSessionEnd::Revoked,
                };
                if cleaned
                    && display_cleared
                    && authority
                        .finish_release_session(attached.lease, end)
                        .is_ok()
                {
                    if desktop.is_ok() {
                        if storage.end_session_for_release_unlock().is_ok() {
                            if storage.terminal_is_refused() {
                                super::log_pid1_stderr(format_args!(
                                    "nagi-init: Terminal storage was not ended; it is refused until the next boot"
                                ));
                            }
                            let (next_request, next_key) = new_release_unlock_request()?;
                            authority
                                .prepare_release_unlock(attached.lease, next_key)
                                .map_err(|_| BackendError::IdentityRejected)?;
                            request = next_request;
                            let placement = &mut selection.placement.app_session_id;
                            placement.0 = placement
                                .0
                                .checked_add(1)
                                .ok_or(BackendError::Unavailable)?;
                            drop(attached);
                            // Settings may have changed it during this Session.
                            locale = authority.system_locale().unwrap_or(locale);
                            unlock = crate::login_screen::LinuxOwnerUnlock::new(&name, locale);
                            unlock.resume_throttle(
                                authority
                                    .login_failures()
                                    .map_err(|_| BackendError::Unavailable)?,
                            );
                            console
                                .present_unlock_after_discard(|console| {
                                    console.present_unlock(&unlock)
                                })
                                .map_err(|_| BackendError::Unavailable)?;
                            continue;
                        }
                    } else if storage.end().is_ok() {
                        return desktop.map(|_| ());
                    }
                }
                super::wait_in_pid1(move || {
                    let _retained = (&attached, &authority, &lifecycle);
                    if !display_cleared {
                        display_cleared =
                            super::linux_release_desktop::clear_surface_view(&mut console).is_ok();
                        if !display_cleared {
                            std::thread::park_timeout(Duration::from_millis(250));
                            return;
                        }
                    }
                    super::wait_for_pid1_os_event();
                });
            }
            Err(error @ (PeerDenial::AccountRejected | PeerDenial::AccountThrottled)) => {
                let failures = authority
                    .login_failures()
                    .map_err(|_| BackendError::Unavailable)?;
                if matches!(error, PeerDenial::AccountThrottled) {
                    unlock.resume_throttle(failures);
                } else {
                    unlock.rejected(failures);
                }
                console
                    .present_unlock(&unlock)
                    .map_err(|_| BackendError::Unavailable)?;
            }
            Err(PeerDenial::RequestDeadlineExpired) => {
                confirm_release_unlock_idle(&authority, &lifecycle, run)?;
            }
            Err(_)
                if lifecycle.active_len() != 0
                    || run.instances.has_unresolved_cleanup().unwrap_or(true) =>
            {
                super::wait_in_pid1(move || {
                    let _retained = (&authority, &lifecycle);
                    super::wait_for_pid1_os_event();
                });
            }
            Err(_) => return Err(BackendError::IdentityRejected),
        }
    }
}

#[cfg(all(
    nagi_release_build,
    linux_task24_initial_login_runtime,
    linux_boot_owner_registration
))]
fn confirm_release_unlock_idle(
    authority: &BootLoginIssuer<'_>,
    lifecycle: &LoginLifecycle,
    run: &BootLoginRun,
) -> Result<(), BackendError> {
    VerifiedLoginCancellation::from_input_close(
        || authority.require_unattached(),
        || lifecycle.active_len(),
        || run.instances.has_unresolved_cleanup(),
        PeerDenial::UnresolvedSpawnCleanup,
    )
    .map(|_| ())
    .map_err(|_| BackendError::IdentityRejected)
}

#[cfg(all(
    nagi_release_build,
    linux_task24_initial_login_runtime,
    linux_boot_owner_registration
))]
fn new_release_unlock_request(
) -> Result<([u8; 16], nagi_identity_session::IdempotencyKey), BackendError> {
    use std::io::Read;

    let mut request = [0; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut request))
        .map_err(|_| BackendError::Unavailable)?;
    let key = nagi_identity_session::IdempotencyKey::new(
        request
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
    )
    .map_err(|_| BackendError::ProtocolViolation)?;
    Ok((request, key))
}

#[cfg(all(
    linux_task24_initial_login_runtime,
    linux_boot_owner_registration,
    not(nagi_release_build)
))]
pub(super) fn run_owner_login(
    mut runtime: super::linux_c3_boot_launch::linux_c1_boot_recovery::SelectedBootIdentityRuntime<
        '_,
        '_,
    >,
    package: &VerifiedLoginChild<'_>,
    route: BootInitialLoginRoute,
    run: &BootLoginRun,
    #[cfg(feature = "system-service-readiness")] identity_listener: Option<
        &identity_listener::PendingIdentityListener,
    >,
    console: &mut super::linux_owner_registration_console::BootOwnerConsole,
) -> ! {
    use super::linux_owner_registration_console::task24_input::RequestRoute;
    use std::io::Read;

    #[cfg(feature = "system-service-readiness")]
    let mut lifecycle_ready = false;
    #[cfg(all(
        linux_task24_notes_consumer,
        not(all(linux_task24_desktop_shell, not(nagi_release_build)))
    ))]
    let mut retained_notes_draft = None;
    #[cfg(all(
        linux_task24_notes_consumer,
        linux_task24_desktop_shell,
        not(nagi_release_build)
    ))]
    let mut retained_notes_draft = Vec::new();
    let mut execute = || -> Result<(), BackendError> {
        #[cfg(all(linux_dev_ws10, not(nagi_release_build), linux_task24_notes_consumer))]
        let ws10 = ws10_mode().map_err(|_| BackendError::ProtocolViolation)?;
        #[cfg(all(linux_dev_ws10, not(nagi_release_build), linux_task24_notes_consumer))]
        if ws10 == Some(Ws10Mode::StopIdentity) && run.identity_ready.is_none() {
            return Err(BackendError::Unavailable);
        }
        #[cfg(all(linux_dev_ws10, not(nagi_release_build), linux_task24_notes_consumer))]
        if ws10 == Some(Ws10Mode::CheckPreviousLogout) {
            runtime
                .ws10_check_previous_logout()
                .map_err(|_| BackendError::Unavailable)?;
        }
        #[cfg(all(linux_task24_settings, not(nagi_release_build)))]
        if let Some(previous) =
            l9_previous_session().map_err(|_| BackendError::ProtocolViolation)?
        {
            runtime
                .l9_check_previous_logout(&previous)
                .map_err(|_| BackendError::Unavailable)?;
        }
        if runtime
            .owner_registration_required()
            .map_err(|_| BackendError::Unavailable)?
        {
            runtime
                .run_owner_registration(console)
                .map_err(|_| BackendError::Unavailable)?;
            super::log_pid1_stderr(format_args!("NAGI_LINUX_OWNER_REGISTRATION_SAVED"));
        }
        let account = runtime
            .owner_login_name()
            .map_err(|_| BackendError::Unavailable)?;
        let system_locale = runtime.system_locale();
        let mut unlock = crate::login_screen::LinuxOwnerUnlock::new(&account, system_locale);
        console
            .present_unlock(&unlock)
            .map_err(|_| BackendError::Unavailable)?;
        let consent = console
            .consent_connection()
            .map_err(|_| BackendError::Unavailable)?;
        let mut request = [0; 16];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut random| random.read_exact(&mut request))
            .map_err(|_| BackendError::Unavailable)?;
        let request_key = nagi_identity_session::IdempotencyKey::new(
            request
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
        )
        .map_err(|_| BackendError::ProtocolViolation)?;
        let input = RequestRoute {
            destination: route.destination,
            request,
        };
        let placement = LaunchPlacement {
            app_session_id: nagi_model::AppSessionId(1),
            node_id: nagi_model::NodeId(1),
            workspace_id: None,
        };
        let selection = LoginChildLaunch {
            service: ServiceId::new("dev.task24-login")
                .map_err(|_| BackendError::ProtocolViolation)?,
            credentials: LinuxExecutionIdentity::DEV_SERVICE,
            placement,
        };
        let owners = EndpointOwners {
            run,
            consent: &consent,
        };
        let mut lifecycle = new_lifecycle();
        let (runtime, attached) = runtime
            .start_task24_login(
                &mut lifecycle,
                selection,
                package,
                route,
                &owners,
                request_key,
                None,
                console,
                &mut unlock,
                input,
            )
            .map_err(|_| BackendError::Unavailable)?;
        let reconcile_after_identity_exit = || match runtime.poll_task24_required_identity_exit() {
            Ok(false) => runtime.reconcile_after_normal_exit(package.owner),
            Ok(true) => Err(std::io::Error::other(
                "required Identity exited before reconciliation",
            )),
            Err(error) => Err(error),
        };
        let reconcile_normal_exit = || {
            match reconcile_after_identity_exit() {
                Ok(receipt) => {
                    super::linux_c3_boot_launch::linux_c1_boot_recovery::log_task24_c3_normal_exit_receipt(
                        "NAGI_DEV_TASK24_IDENTITY_TERMINAL_CONSUMED",
                        &receipt,
                    )
                }
                Err(error) => {
                    super::log_pid1_stderr(format_args!(
                        "NAGI_DEV_TASK24_IDENTITY_TERMINAL_UNAVAILABLE ({error})"
                    ));
                    super::wait_in_pid1(super::wait_for_pid1_os_event);
                }
            }
        };
        match attached {
            Ok(LoginCompletion::Attached(session)) => {
                super::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_SESSION_ATTACHED"));
                let notes_allowed = if run.identity_ready.is_some() {
                    #[cfg(feature = "system-service-readiness")]
                    let readiness = identity_listener
                        .ok_or(PeerDenial::RequiredServiceMissing)
                        .and_then(|identity| {
                            runtime.complete_and_publish_task24_ready(
                                session.lease,
                                run,
                                identity,
                                || {
                                    super::publish_lifecycle_ready(&mut lifecycle_ready)
                                        .map_err(|_| PeerDenial::Unavailable)
                                },
                            )
                        });
                    #[cfg(not(feature = "system-service-readiness"))]
                    let readiness: Result<(), PeerDenial> = Err(PeerDenial::Unavailable);
                    if let Err(error) = &readiness {
                        super::log_pid1_stderr(format_args!(
                            "NAGI_DEV_TASK24_IDENTITY_READY_UNAVAILABLE ({error:?})"
                        ));
                    }
                    readiness.is_ok()
                } else {
                    true
                };
                #[cfg(linux_task24_notes_consumer)]
                let mut notes_exit = None;
                if notes_allowed {
                    let mut app_owners = runtime.app_storage_owners().map_err(|_| {
                        crate::profile_volume_notes_owner::ProfileVolumeNotesOwnerError::Unavailable
                    });
                    match app_owners
                        .as_mut()
                        .map_err(|error| *error)
                        .and_then(|owners| {
                            runtime
                                .request_notes_attachment(session.lease, owners)
                                .map(|inputs| (inputs, owners))
                        }) {
                        Ok((inputs, owners)) => {
                            super::log_pid1_stderr(format_args!(
                                "NAGI_NOTES_PROFILE_ATTACHMENT_CHECKED"
                            ));
                            #[cfg(linux_task24_notes_consumer)]
                            {
                                let issued = std::sync::Arc::clone(&inputs.2);
                                #[cfg(all(linux_dev_ws10, not(nagi_release_build)))]
                                let mut revoked = false;
                                #[allow(unused_mut)]
                                let mut run_notes = |
                                    console: &mut super::linux_owner_registration_console::BootOwnerConsole,
                                    inputs,
                                    locale,
                                    owners: &mut crate::profile_volume_notes_owner::AppStorageOwners,
                                | notes_console::run(
                                    console,
                                    inputs,
                                    locale,
                                    || runtime.poll_task24_required_identity_exit(),
                                    || runtime.check_notes_session(session.lease),
                                    #[cfg(all(linux_dev_ws10, not(nagi_release_build)))]
                                    || match ws10 {
                                        Some(Ws10Mode::StopIdentity) => {
                                            runtime.ws10_stop_identity()?;
                                            super::log_pid1_stderr(format_args!(
                                                "NAGI_DEV_WS10_IDENTITY_REAPED signal=SIGKILL"
                                            ));
                                            Ok(Some(
                                                super::NotesConsoleExit::RequiredIdentityExited,
                                            ))
                                        }
                                        Some(Ws10Mode::RevokeSession) if !revoked => {
                                            let reason = match runtime
                                                .revoke_app_sessions(&issued, owners)
                                            {
                                                Ok(reason) => reason,
                                                Err(_) => wait_for_unconfirmed_notes_session_end(),
                                            };
                                            revoked = true;
                                            super::log_pid1_stderr(format_args!(
                                                "NAGI_DEV_WS10_SESSION_REVOKED reason={reason:?}"
                                            ));
                                            Ok(None)
                                        }
                                        _ => Ok(None),
                                    },
                                );
                                #[cfg(not(all(
                                    linux_task24_desktop_shell,
                                    not(nagi_release_build)
                                )))]
                                let result = run_notes(
                                    console,
                                    inputs,
                                    nagi_localization::Locale::EnUs,
                                    owners,
                                );

                                #[cfg(all(linux_task24_desktop_shell, not(nagi_release_build)))]
                                let mut logout_completed = false;
                                #[cfg(all(linux_task24_desktop_shell, not(nagi_release_build)))]
                                let result = {
                                    use super::NotesConsoleExit;
                                    use desktop_shell::ShellExit;
                                    let mut first = Some(inputs);
                                    let owners = std::cell::RefCell::new(&mut *owners);
                                    desktop_shell::run(
                                        console,
                                        || runtime.poll_task24_required_identity_exit(),
                                        || runtime.check_notes_session(session.lease),
                                        || {
                                            // Do not return an unconfirmed cleanup error through
                                            // the shell: the caller would then write control EOF.
                                            let cleanup = {
                                                let mut owners = match owners.try_borrow_mut() {
                                                    Ok(owners) => owners,
                                                    Err(_) => wait_for_unconfirmed_notes_session_end(),
                                                };
                                                runtime.end_app_sessions(&issued, &mut **owners)
                                            };
                                            let reason = match cleanup {
                                                Ok(reason) => reason,
                                                Err(_) => wait_for_unconfirmed_notes_session_end(),
                                            };
                                            logout_completed = true;
                                            super::log_pid1_stderr(format_args!(
                                                "NAGI_DEV_NOTES_SESSION_ENDED reason={reason:?}"
                                            ));
                                            #[cfg(all(linux_task24_settings, not(nagi_release_build)))]
                                            if reason == nagi_identity_session::SessionEndReason::UserLogout {
                                                super::log_pid1_stderr(format_args!(
                                                    "NAGI_DEV_L9_LOGGED_OUT session={}",
                                                    issued.session_id().as_str()
                                                ));
                                            }
                                            Ok(())
                                        },
                                        |app, console, locale| {
                                            #[cfg(all(linux_task24_calendar_app, not(nagi_release_build)))]
                                            if matches!(app, crate::desktop_shell_model::AppId::Calendar) {
                                                use crate::calendar_console::{CalendarClock, CalendarExit};
                                                use crate::calendar_session::CalendarSession;
                                                let mut owner = owners.try_borrow_mut()
                                                    .map_err(|_| std::io::Error::other("storage owner busy"))?;
                                                let owners = &mut **owner;
                                                let poll = || runtime.poll_task24_required_identity_exit();
                                                let check = || runtime.check_notes_session(session.lease);
                                                if poll()? {
                                                    return Ok(desktop_shell::AppExit::Calendar(CalendarExit::RequiredIdentityExited));
                                                }
                                                let opened = runtime.request_calendar_snapshot(session.lease, owners)
                                                    .map_err(|_| "scope_unavailable")
                                                    .and_then(|scope| CalendarSession::open(scope, CalendarClock).map_err(|error| match error {
                                                        crate::calendar_session::LoadRejected::Missing => "missing",
                                                        crate::calendar_session::LoadRejected::Invalid(_) => "invalid",
                                                        crate::calendar_session::LoadRejected::UnverifiedInitialization => "initialization_unconfirmed",
                                                        crate::calendar_session::LoadRejected::Io => "io",
                                                    }));
                                                let exit = match opened {
                                                    Ok(mut calendar) => crate::calendar_console::run(console, &mut calendar, &CalendarClock, locale, poll, check, log_calendar_notice)?,
                                                    Err(reason) => {
                                                        super::log_pid1_stderr(format_args!("NAGI_DEV_CALENDAR_LOAD_REJECTED reason={reason}"));
                                                        crate::calendar_console::unavailable(console, locale, poll, check)?
                                                    }
                                                };
                                                return Ok(desktop_shell::AppExit::Calendar(exit));
                                            }
                                            #[cfg(all(
                                                feature = "linux-files-desktop",
                                                not(nagi_release_build)
                                            ))]
                                            if matches!(app, crate::desktop_shell_model::AppId::Files) {
                                                use crate::profile_volume_notes_owner::AuthorizedFilesRoot;
                                                use files_console::FilesExit;
                                                if runtime.poll_task24_required_identity_exit()? {
                                                    return Ok(desktop_shell::AppExit::Files(
                                                        FilesExit::RequiredIdentityExited,
                                                    ));
                                                }
                                                if runtime.check_notes_session(session.lease).is_err() {
                                                    return Ok(desktop_shell::AppExit::Files(
                                                        FilesExit::StateUnknown,
                                                    ));
                                                }
                                                let opened = {
                                                    let mut owner = owners.try_borrow_mut()
                                                        .map_err(|_| std::io::Error::other("storage owner busy"))?;
                                                    runtime.request_files_root(session.lease, &mut **owner)
                                                };
                                                let root: AuthorizedFilesRoot = match opened {
                                                    Ok(root) => root,
                                                    Err(_) => {
                                                        super::log_pid1_stderr(format_args!(
                                                            "NAGI_DEV_FILES_ROOT_UNAVAILABLE"
                                                        ));
                                                        return Ok(desktop_shell::AppExit::Files(
                                                            FilesExit::StateUnknown,
                                                        ));
                                                    }
                                                };
                                                let poll = || runtime.poll_task24_required_identity_exit();
                                                let check = || runtime.check_notes_session(session.lease);
                                                let exit = files_console::run(
                                                    console,
                                                    &root,
                                                    locale,
                                                    poll,
                                                    check,
                                                )?;
                                                return Ok(desktop_shell::AppExit::Files(exit));
                                            }
                                            #[cfg(not(all(linux_task24_calendar_app, not(nagi_release_build))))]
                                            let _ = app;
                                            let mut owner = owners.try_borrow_mut()
                                                .map_err(|_| std::io::Error::other("storage owner busy"))?;
                                            let owners = &mut **owner;
                                            let inputs = match first.take() {
                                                Some(inputs) => inputs,
                                                None => {
                                                    let inputs = runtime.request_notes_attachment(session.lease, owners).map_err(|error| {
                                                        super::log_pid1_stderr(format_args!(
                                                            "NAGI_DEV_DESKTOP_NOTES_ATTACHMENT_REISSUE_FAILED ({error})"
                                                        ));
                                                        std::io::Error::other(error)
                                                    })?;
                                                    super::log_pid1_stderr(format_args!(
                                                        "NAGI_DEV_DESKTOP_NOTES_ATTACHMENT_REISSUED"
                                                    ));
                                                    inputs
                                                }
                                            };
                                            run_notes(console, inputs, locale, owners).map(|(exit, draft)| {
                                                desktop_shell::AppExit::Notes(exit, draft)
                                            })
                                        },
                                        &mut retained_notes_draft,
                                        #[cfg(linux_task24_settings)]
                                        Some(desktop_shell::SettingsRuntime {
                                            pre_login_locale: system_locale,
                                            open: &mut || {
                                                use crate::settings_store::preferences::{PreferencesError, SettingsStore};
                                                let mut owner = owners.try_borrow_mut().map_err(|_| PreferencesError::Unavailable)?;
                                                runtime.request_settings_snapshot(session.lease, &mut **owner)
                                                    .map(SettingsStore::new)
                                                    .map_err(|_| PreferencesError::Unavailable)
                                            },
                                            mirror: &mut |locale| runtime.mirror_settings_locale(session.lease, locale),
                                            change_password: &mut |current, next| {
                                                runtime.change_owner_password(session.lease, current, next)
                                            },
                                        }),
                                    )
                                    .map(|exit| {
                                        let notes_exit = match exit {
                                            ShellExit::Logout => NotesConsoleExit::ClosedByUser,
                                            ShellExit::ClosedWithoutSaveAfterSessionEnded => NotesConsoleExit::ClosedWithoutSave,
                                            ShellExit::RequiredIdentityExited => NotesConsoleExit::RequiredIdentityExited,
                                            ShellExit::StateUnknown => NotesConsoleExit::StateUnknown,
                                        };
                                        (notes_exit, None::<notes_files_codec_candidate::NoteDocument>)
                                    })
                                };
                                let (exit, draft) = match result {
                                    Ok(exit) => exit,
                                    Err(error) => {
                                        super::log_pid1_stderr(format_args!(
                                            "NAGI_DEV_NOTES_CONSOLE_UNAVAILABLE ({error})"
                                        ));
                                        (super::NotesConsoleExit::StateUnknown, None)
                                    }
                                };
                                #[cfg(not(all(
                                    linux_task24_desktop_shell,
                                    not(nagi_release_build)
                                )))]
                                {
                                    retained_notes_draft = draft;
                                }
                                #[cfg(all(linux_task24_desktop_shell, not(nagi_release_build)))]
                                debug_assert!(draft.is_none(), "the shell retains its own drafts");
                                #[cfg(all(linux_task24_desktop_shell, not(nagi_release_build)))]
                                let needs_logout_cleanup = !logout_completed;
                                #[cfg(not(all(
                                    linux_task24_desktop_shell,
                                    not(nagi_release_build)
                                )))]
                                let needs_logout_cleanup = true;
                                if needs_logout_cleanup
                                    && matches!(
                                        exit,
                                        super::NotesConsoleExit::ClosedByUser
                                            | super::NotesConsoleExit::ClosedWithoutSave
                                    )
                                {
                                    match runtime.end_app_sessions(&issued, owners) {
                                        Ok(reason) => {
                                            super::log_pid1_stderr(format_args!(
                                                "NAGI_DEV_NOTES_SESSION_ENDED reason={reason:?}"
                                            ));
                                            #[cfg(all(linux_task24_settings, not(nagi_release_build)))]
                                            if reason == nagi_identity_session::SessionEndReason::UserLogout {
                                                super::log_pid1_stderr(format_args!(
                                                    "NAGI_DEV_L9_LOGGED_OUT session={}",
                                                    issued.session_id().as_str()
                                                ));
                                            }
                                        }
                                        Err(_) => wait_for_unconfirmed_notes_session_end(),
                                    }
                                }
                                notes_exit = Some(exit);
                            }
                            #[cfg(not(linux_task24_notes_consumer))]
                            let _ = (inputs, owners);
                        }
                        Err(error) => {
                            super::log_pid1_stderr(format_args!(
                                "NAGI_NOTES_PROFILE_VOLUME_UNAVAILABLE error={error} fallback=none"
                            ));
                        }
                    };
                }
                let normal_exit = close_attached_login(session, &mut lifecycle, &owners);
                // Abnormal or unknown Notes exit leaves durable state for recovery.
                #[cfg(linux_task24_notes_consumer)]
                let normal_exit = super::NotesConsoleExit::allows_normal_login_reconciliation(
                    notes_exit,
                    normal_exit,
                );
                if normal_exit {
                    reconcile_normal_exit();
                }
            }
            Ok(LoginCompletion::ThrottleResetFailed(session)) => {
                super::log_pid1_stderr(format_args!(
                    "NAGI_DEV_TASK24_LOGIN_THROTTLE_PERSISTENCE_FAILED stage=reset"
                ));
                if close_attached_login(session, &mut lifecycle, &owners) {
                    reconcile_normal_exit();
                }
            }
            Ok(LoginCompletion::Cancelled(_)) => {
                super::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_LOGIN_CANCELLED_NORMALLY"));
                reconcile_normal_exit();
            }
            Err(error) => {
                super::log_pid1_stderr(format_args!(
                    "NAGI_DEV_TASK24_LOGIN_UNAVAILABLE ({error:?})"
                ));
                // A bounded retirement failure can leave the exact child
                // and broker lease in this lifecycle's quarantine.
                wait_for_login_cleanup(&mut lifecycle, &owners);
            }
        }
        Ok(())
    };
    if execute().is_err() {
        super::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_LOGIN_STOPPED"));
    }
    super::wait_in_pid1(move || {
        #[cfg(linux_task24_notes_consumer)]
        let _retained_draft = &retained_notes_draft;
        super::wait_for_pid1_os_event();
    })
}

#[cfg(all(nagi_release_build, linux_task24_initial_login_runtime))]
pub(super) struct RetainedLoginChild {
    pidfd: nagi_init_spawn_contract::SpawnedProcessPidfd,
    record: LaunchRecord,
}

#[cfg(all(nagi_release_build, linux_task24_initial_login_runtime))]
impl RetainedLoginChild {
    #[cfg(feature = "linux-files-app")]
    pub(super) fn record(&self) -> &LaunchRecord {
        &self.record
    }

    pub(super) fn pidfd_is_live(&self) -> bool {
        if self.pidfd.process_id() != self.record.process_id {
            return false;
        }
        let Ok(fd) = self.pidfd.as_raw_fd() else {
            return false;
        };
        let mut descriptor = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: the retained pidfd stays open for this nonblocking poll.
        unsafe { libc::poll(&mut descriptor, 1, 0) == 0 }
    }

    fn is_current(&self) -> bool {
        crate::supervisor::resolve(self.record.process_id) == Some(self.record)
            && self.pidfd_is_live()
    }
}

#[cfg(linux_task24_initial_login_runtime)]
pub(super) struct AttachedLogin {
    lease: SessionLease,
    control: std::os::unix::net::UnixStream,
    #[cfg(nagi_release_build)]
    child: RetainedLoginChild,
}

#[cfg(all(linux_task24_initial_login_runtime, not(nagi_release_build)))]
pub(super) enum LoginCompletion {
    Attached(AttachedLogin),
    ThrottleResetFailed(AttachedLogin),
    Cancelled(VerifiedLoginCancellation),
}

#[cfg(all(linux_task24_initial_login_runtime, not(nagi_release_build)))]
fn wait_for_rejected_login_cleanup(
    lifecycle: &mut LoginLifecycle,
    owners: &EndpointOwners<'_>,
    deadline: Instant,
) -> LoginCleanupWait {
    super::task24_login_cancellation::wait_for_login_cleanup_until(
        deadline,
        || poll_login_cleanup(lifecycle, owners),
        |remaining| {
            // Re-poll the same owned child at a short bounded cadence so this
            // wait cannot overshoot the login attempt's absolute deadline.
            std::thread::park_timeout(remaining.min(std::time::Duration::from_millis(10)));
        },
    )
}

#[cfg(linux_task24_initial_login_runtime)]
fn poll_login_cleanup(
    lifecycle: &mut LoginLifecycle,
    owners: &EndpointOwners<'_>,
) -> LoginCleanupPoll {
    if lifecycle.active_len() != 0 {
        // Keep using this lifecycle's one reaper and the exact C2
        // record/endpoint retirement callbacks. Errors remain pending
        // only while the same child stays owned here.
        let _ = lifecycle
            .poll_with_launch_lease(revoke_login_record, |lease, _status| owners.retire(lease));
    }
    if lifecycle.active_len() != 0 {
        return LoginCleanupPoll::Pending;
    }
    match owners.run.instances.has_unresolved_cleanup() {
        Ok(false) => LoginCleanupPoll::Complete,
        Ok(true) | Err(_) => LoginCleanupPoll::Unknown,
    }
}

#[cfg(all(linux_task24_initial_login_runtime, not(nagi_release_build)))]
fn close_attached_login(
    session: AttachedLogin,
    lifecycle: &mut LoginLifecycle,
    owners: &EndpointOwners<'_>,
) -> bool {
    // Keep the control socket until the exact signed child is reaped and retired.
    let eof_sent = match session.control.shutdown(std::net::Shutdown::Write) {
        Ok(()) => true,
        Err(error) => {
            super::log_pid1_stderr(format_args!(
                "NAGI_DEV_TASK24_CONTROL_EOF_UNAVAILABLE ({})",
                error.kind()
            ));
            false
        }
    };
    wait_for_login_cleanup(lifecycle, owners) && eof_sent
}

#[cfg(all(linux_task24_initial_login_runtime, not(nagi_release_build)))]
fn wait_for_login_cleanup(lifecycle: &mut LoginLifecycle, owners: &EndpointOwners<'_>) -> bool {
    let mut cleanup_warned = false;
    let mut normal_exit = false;
    while lifecycle.active_len() != 0 {
        super::wait_for_pid1_os_event();
        match lifecycle
            .poll_with_launch_lease(revoke_login_record, |lease, _status| owners.retire(lease))
        {
            Ok(Some(super::LifecycleEvent::ServiceExited { status, .. })) => {
                normal_exit = status.exit_code == Some(0) && status.signal.is_none();
                super::log_pid1_stderr(format_args!(
                    "NAGI_DEV_TASK24_CHILD_REAPED_AND_RETIRED status={status:?}"
                ));
            }
            Err(error) if !cleanup_warned => {
                cleanup_warned = true;
                super::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_CLEANUP_PENDING ({error:?})"));
            }
            _ => {}
        }
    }
    normal_exit
}

#[cfg(linux_task24_initial_login_runtime)]
#[derive(Debug)]
enum LoginStartError {
    DeadlineExpired,
    Backend(BackendError),
}

#[cfg(linux_task24_initial_login_runtime)]
impl LoginStartError {
    fn from_spawn(error: BackendError, deadline_cancelled_spawn: bool) -> Self {
        if error == BackendError::Cancelled && deadline_cancelled_spawn {
            Self::DeadlineExpired
        } else {
            Self::Backend(error)
        }
    }

    fn into_denial(self) -> PeerDenial {
        match self {
            Self::DeadlineExpired => PeerDenial::RequestDeadlineExpired,
            Self::Backend(BackendError::Revoked) => PeerDenial::NotLive,
            Self::Backend(BackendError::ConsentDenied) => PeerDenial::ConsentDenied,
            Self::Backend(_) => PeerDenial::Unavailable,
        }
    }
}

#[cfg(linux_task24_initial_login_runtime)]
impl From<BackendError> for LoginStartError {
    fn from(error: BackendError) -> Self {
        Self::Backend(error)
    }
}

/// Start and check out the exact child while the caller retains the recovered
/// C1 issuer, signed package, and C3 process lifecycle.
#[cfg(linux_task24_initial_login_runtime)]
pub(super) fn start_verified_login(
    lifecycle: &mut LoginLifecycle,
    selection: &LoginChildLaunch,
    package: &VerifiedLoginChild<'_>,
    route: &BootInitialLoginRoute,
    owners: &EndpointOwners<'_>,
    issuer: &BootLoginIssuer<'_>,
    submit: impl FnOnce(
        &mut std::os::unix::net::UnixStream,
    )
        -> Result<(), super::linux_owner_registration_console::UnlockSubmissionError>,
    deadline: Instant,
) -> Result<AttachedLogin, PeerDenial> {
    let mut input_channel = None;
    #[cfg(nagi_release_build)]
    let mut retained_child = None;
    let result = C2InitialLogin {
        directory: &owners.run.directory,
        start_login_child: Some(|deadline| {
            start_and_borrow(
                lifecycle,
                selection,
                package,
                route,
                owners,
                |channel, _pidfd, _record| {
                    #[cfg(nagi_release_build)]
                    {
                        retained_child = Some(RetainedLoginChild {
                            pidfd: _pidfd,
                            record: _record,
                        });
                    }
                    let stream = input_channel.insert(channel);
                    use super::linux_owner_registration_console::UnlockSubmissionError;
                    submit(stream).map_err(|error| match error {
                        UnlockSubmissionError::DeadlineExpired => LoginStartError::DeadlineExpired,
                        UnlockSubmissionError::Unavailable => BackendError::Unavailable.into(),
                    })
                },
                deadline,
            )
            .map_err(LoginStartError::into_denial)
        }),
        consent: owners.consent,
        process_instances: &owners.run.instances,
        supervisor: &BootLoginSupervisor,
        readiness_boundary: owners.run.run_owner.readiness_boundary(),
        deadline,
    }
    .start_and_accept(issuer);
    match result {
        Ok(session) => Ok(AttachedLogin {
            lease: session,
            control: input_channel.ok_or(PeerDenial::RequestOutcomeUnknown)?,
            #[cfg(nagi_release_build)]
            child: retained_child.ok_or(PeerDenial::RequestOutcomeUnknown)?,
        }),
        Err(error) => {
            // Preserve the admission failure even if bounded cleanup has
            // an independently unresolved outcome.
            if !matches!(error, PeerDenial::AccountRejected) {
                #[cfg(not(nagi_release_build))]
                super::log_pid1_stderr(format_args!(
                    "NAGI_DEV_TASK24_INITIAL_ADMISSION_FAILED ({error:?})"
                ));
            }
            let cleanup = lifecycle
                .shutdown_with_launch_lease(revoke_login_record, |lease, _| owners.retire(lease));
            let mut cleanup_confirmed = cleanup.is_ok()
                && !owners
                    .run
                    .instances
                    .has_unresolved_cleanup()
                    .unwrap_or(true);
            let may_retry_after_cleanup = is_retryable_login_denial(&error);
            if !cleanup_confirmed && may_retry_after_cleanup {
                #[cfg(nagi_release_build)]
                let cleanup =
                    super::task24_login_cancellation::wait_for_release_child_cleanup(|| {
                        poll_login_cleanup(lifecycle, owners)
                    });
                #[cfg(not(nagi_release_build))]
                let cleanup = wait_for_rejected_login_cleanup(lifecycle, owners, deadline);
                cleanup_confirmed = matches!(cleanup, LoginCleanupWait::Complete);
                if !cleanup_confirmed {
                    #[cfg(not(nagi_release_build))]
                    super::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_CLEANUP_PENDING"));
                }
            }
            let error = login_attempt_denial_after_cleanup(error, cleanup_confirmed);
            Err(error)
        }
    }
}

#[cfg(linux_task24_initial_login_runtime)]
fn login_attempt_denial_after_cleanup(error: PeerDenial, cleanup_confirmed: bool) -> PeerDenial {
    classify_login_denial_after_cleanup(
        error,
        cleanup_confirmed,
        is_retryable_login_denial,
        PeerDenial::UnresolvedSpawnCleanup,
        PeerDenial::RequestOutcomeUnknown,
    )
}

#[cfg(linux_task24_initial_login_runtime)]
fn is_retryable_login_denial(error: &PeerDenial) -> bool {
    matches!(
        error,
        PeerDenial::AccountRejected
            | PeerDenial::AccountThrottled
            | PeerDenial::RequestDeadlineExpired
    )
}

#[cfg(all(test, linux_task24_initial_login_runtime, not(nagi_release_build)))]
mod login_attempt_cleanup_tests {
    use super::*;

    #[test]
    fn only_an_explicit_attempt_deadline_is_retryable() {
        use PeerDenial::*;
        assert!(matches!(
            LoginStartError::from_spawn(BackendError::Cancelled, true).into_denial(),
            RequestDeadlineExpired
        ));
        assert!(matches!(
            LoginStartError::from_spawn(BackendError::Cancelled, false).into_denial(),
            Unavailable
        ));
        for error in [
            BackendError::IdentityRejected,
            BackendError::TransportFailure,
            BackendError::ProtocolViolation,
            BackendError::Unavailable,
        ] {
            assert!(matches!(
                LoginStartError::from_spawn(error, true).into_denial(),
                Unavailable
            ));
        }
        assert!(matches!(
            LoginStartError::from_spawn(BackendError::Revoked, true).into_denial(),
            NotLive
        ));
        assert!(matches!(
            LoginStartError::from_spawn(BackendError::ConsentDenied, true).into_denial(),
            ConsentDenied
        ));
    }

    #[test]
    fn throttled_attempt_returns_to_input_only_after_exact_cleanup() {
        use PeerDenial::*;
        assert!(matches!(
            login_attempt_denial_after_cleanup(AccountThrottled, true),
            AccountThrottled
        ));
        assert!(matches!(
            login_attempt_denial_after_cleanup(AccountThrottled, false),
            UnresolvedSpawnCleanup
        ));
    }

    #[test]
    fn expired_attempt_returns_to_input_only_after_exact_cleanup() {
        use PeerDenial::*;
        assert!(matches!(
            login_attempt_denial_after_cleanup(RequestDeadlineExpired, true),
            RequestDeadlineExpired
        ));
        assert!(matches!(
            login_attempt_denial_after_cleanup(RequestDeadlineExpired, false),
            UnresolvedSpawnCleanup
        ));
        assert!(matches!(
            login_attempt_denial_after_cleanup(RequestOutcomeUnknown, true),
            RequestOutcomeUnknown
        ));
    }
}

#[cfg(linux_task24_initial_login_runtime)]
fn start_and_borrow<'slot>(
    lifecycle: &'slot mut LoginLifecycle,
    selection: &LoginChildLaunch,
    package: &VerifiedLoginChild<'_>,
    route: &BootInitialLoginRoute,
    owners: &EndpointOwners<'_>,
    receive_control: impl FnOnce(
        std::os::unix::net::UnixStream,
        nagi_init_spawn_contract::SpawnedProcessPidfd,
        LaunchRecord,
    ) -> Result<(), LoginStartError>,
    deadline: Instant,
) -> Result<&'slot LoginLease, LoginStartError> {
    let release_wait_budget = deadline.saturating_duration_since(Instant::now());
    if release_wait_budget.is_zero() {
        return Err(LoginStartError::DeadlineExpired);
    }
    let app_id = package.generation.snapshot().app_id();
    let readiness = owners.run.run_owner.readiness_boundary();
    if package.manifest.app_id() != app_id {
        #[cfg(not(nagi_release_build))]
        super::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_LAUNCH_PACKAGE_ID_MISMATCH"));
        return Err(BackendError::IdentityRejected.into());
    }
    crate::supervisor::register_or_match_manifest(package.manifest).map_err(|error| {
        #[cfg(not(nagi_release_build))]
        super::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_LAUNCH_MANIFEST ({error:?})"));
        BackendError::IdentityRejected
    })?;
    crate::supervisor::check_launch(app_id, selection.placement).map_err(|error| {
        #[cfg(not(nagi_release_build))]
        super::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_LAUNCH_CHECK ({error:?})"));
        BackendError::IdentityRejected
    })?;
    // The route owner supplies the canonical login route. This listener is
    // checked out only for first Session issuance. Application capabilities
    // and decisions are handled after C1 attaches the issued Session.
    let requirements = TrustedServiceRequirements::from_canonical_route(
        route.route.route_key(),
        &[],
        RouteConsentRequirement::NotRequired,
    );
    prepare_task24_endpoint_directory()?;
    let pending = PendingSpawnOwnedEndpoint::bind_for_spawn(
        owners.run.run_owner.run(),
        route.route.clone(),
        selection.credentials.uid,
        selection.credentials.gid,
    )
    .map_err(|_| BackendError::Unavailable)?;
    let argv = pending
        .child_arguments(&[])
        .map_err(|_| BackendError::ProtocolViolation)?;
    let arguments: Vec<&str> = argv.iter().map(String::as_str).collect();
    let launch = ProcessLaunch {
        service: selection.service.clone(),
        executable: ExecutablePayload::from_package_executable(&package.executable)
            .map_err(|_| BackendError::ProtocolViolation)?,
        arguments: &arguments,
        execution_identity: selection.credentials,
        endpoint_policy: ProcessEndpointPolicy::InheritedPeerChannel,
        filesystem_policy: crate::linux_init::ProcessFilesystemPolicy::Inherited,
        required: false,
        release_wait_budget,
        cancel_check_interval: Duration::from_millis(10),
    };

    let mut boot_proof = None;
    let mut record = None;
    let retire =
        |saved: &mut BoundLaunchLease<LoginLease, LaunchRecord>, _status| owners.retire(saved);
    let mut deadline_cancelled_spawn = false;
    let pid = lifecycle
        .spawn_authorized_with_prepared_and_launch_lease(
            launch,
            || {
                deadline_cancelled_spawn = Instant::now() >= deadline;
                deadline_cancelled_spawn
            },
            |pid, _, _| {
                crate::supervisor::record_launch(pid, app_id, selection.placement).map_err(
                    |error| {
                        #[cfg(not(nagi_release_build))]
                        super::log_pid1_stderr(format_args!(
                            "NAGI_DEV_TASK24_LAUNCH_RECORD ({error:?})"
                        ));
                        BackendError::IdentityRejected
                    },
                )
            },
            |_, live, gate| {
                boot_proof = Some(gate::retain_task41_endpoint_before_gate(
                    gate,
                    pending,
                    owners.run.run_owner.run(),
                    &owners.run.instances,
                )?);
                record = Some(*live);
                BootLoginSupervisor
                    .authorize_and_commit(*live, &[], || {
                        gate.commit().map_err(|_| PeerDenial::Unavailable)
                    })
                    .map_err(|_| BackendError::Unavailable)
            },
            revoke_login_record,
            retire,
        )
        .map_err(|error| {
            #[cfg(not(nagi_release_build))]
            super::log_pid1_stderr(format_args!(
                "NAGI_DEV_TASK24_CHILD_START_FAILED ({error:?})"
            ));
            LoginStartError::from_spawn(error, deadline_cancelled_spawn)
        })?;
    #[cfg(not(nagi_release_build))]
    super::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_CHILD_EXEC_ACK"));
    let proof = boot_proof.ok_or(BackendError::ProtocolViolation)?;
    let record = record.ok_or(BackendError::ProtocolViolation)?;
    let activation = if Instant::now() >= deadline {
        Err(LoginStartError::DeadlineExpired)
    } else {
        lifecycle
            .activate_current_launch_lease(&proof, record, |lease, attestation| {
                gate::activate_task41_endpoint_after_exec_ack(
                    lease,
                    &proof,
                    record,
                    attestation,
                    owners.run.run_owner.run(),
                    &owners.run.instances,
                    &owners.run.registry,
                    &owners.run.directory,
                    &requirements,
                    package,
                    owners.consent,
                    &BootLoginSupervisor,
                    readiness,
                )
            })
            .map_err(LoginStartError::from)
    };
    if let Err(error) = activation {
        #[cfg(not(nagi_release_build))]
        super::log_pid1_stderr(format_args!(
            "NAGI_DEV_TASK24_CHILD_ACTIVATE_FAILED ({error:?})"
        ));
        lifecycle.terminate_exact_with_launch_lease(pid, record, revoke_login_record, retire)?;
        return Err(error);
    }
    lifecycle.borrow_current_launch_lease(&proof, record)?;
    #[cfg(not(nagi_release_build))]
    super::log_pid1_stderr(format_args!(
        "NAGI_DEV_TASK24_CHILD_ACK_ATTESTED_AND_BORROWED"
    ));
    let owner_channel = lifecycle
        .take_live_endpoint(pid, record)
        .map_err(|_| BackendError::Unavailable)?;
    use std::io::Read;
    let mut channel: std::os::unix::net::UnixStream = owner_channel.endpoint.into();
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(LoginStartError::DeadlineExpired);
    }
    let ack_limit = Duration::from_secs(2);
    channel
        .set_read_timeout(Some(remaining.min(ack_limit)))
        .map_err(|_| BackendError::Unavailable)?;
    let mut ready = [0u8; 1];
    channel.read_exact(&mut ready).map_err(|error| {
        use std::io::ErrorKind;
        let window_expired = error.kind() == ErrorKind::TimedOut
            || (error.kind() == ErrorKind::WouldBlock && Instant::now() >= deadline);
        if remaining <= ack_limit && window_expired {
            LoginStartError::DeadlineExpired
        } else {
            BackendError::Unavailable.into()
        }
    })?;
    if ready != [super::linux_owner_registration_console::task24_input::CONNECTED] {
        return Err(BackendError::ProtocolViolation.into());
    }
    #[cfg(not(nagi_release_build))]
    super::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_CHILD_BROKER_CONNECTED"));
    receive_control(channel, owner_channel.pidfd, record)?;
    lifecycle
        .borrow_current_launch_lease(&proof, record)
        .map_err(LoginStartError::from)
}

#[cfg(any(linux_task24_initial_login_runtime, nagi_release_build))]
fn prepare_task24_endpoint_directory() -> Result<(), BackendError> {
    use std::io::ErrorKind;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    // Validate the parent namespace without changing the Data owner's
    // private /run/nagi. C3 exposes only its listener inside the child.
    for parent in ["/run", "/run/nagi"] {
        let metadata = std::fs::symlink_metadata(parent).map_err(|_| BackendError::Unavailable)?;
        if !metadata.is_dir()
            || metadata.uid() != 0
            || metadata.mode() & 0o022 != 0
            || metadata.mode() & 0o100 == 0
        {
            return Err(BackendError::IdentityRejected);
        }
    }
    match std::fs::DirBuilder::new()
        .mode(0o755)
        .create("/run/nagi/ipc")
    {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(_) => Err(BackendError::Unavailable),
    }
    // C2 independently validates the IPC directory before binding.
}

#[cfg(all(linux_dev_ws10, not(nagi_release_build), linux_task24_notes_consumer))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ws10Mode {
    StopIdentity,
    RevokeSession,
    CheckPreviousLogout,
}

#[cfg(all(linux_dev_ws10, not(nagi_release_build), linux_task24_notes_consumer))]
fn ws10_mode() -> std::io::Result<Option<Ws10Mode>> {
    let command_line = std::fs::read_to_string("/proc/cmdline")?;
    let mut selected = None;
    for value in command_line
        .split_ascii_whitespace()
        .filter_map(|argument| argument.strip_prefix("nagi.dev_ws10="))
    {
        let mode = match value {
            "stop-identity" => Ws10Mode::StopIdentity,
            "revoke-session" => Ws10Mode::RevokeSession,
            "check-previous-logout" => Ws10Mode::CheckPreviousLogout,
            _ => return Err(std::io::Error::other("unknown WS-10 development mode")),
        };
        if selected.replace(mode).is_some() {
            return Err(std::io::Error::other("duplicate WS-10 development mode"));
        }
    }
    Ok(selected)
}

#[cfg(all(linux_task24_settings, not(nagi_release_build)))]
fn l9_previous_session() -> std::io::Result<Option<nagi_identity_session::SessionId>> {
    let command_line = std::fs::read_to_string("/proc/cmdline")?;
    let mut sessions = command_line
        .split_ascii_whitespace()
        .filter_map(|arg| arg.strip_prefix("nagi.dev_l9_previous_session="));
    match (sessions.next(), sessions.next()) {
        (None, None) => Ok(None),
        (Some(id), None) => nagi_identity_session::SessionId::new(id)
            .map(Some)
            .map_err(|_| std::io::Error::other("invalid L9 previous Session ID")),
        _ => Err(std::io::Error::other("duplicate L9 previous Session ID")),
    }
}

#[cfg(all(linux_task24_notes_consumer, not(nagi_release_build)))]
fn wait_for_unconfirmed_notes_session_end() -> ! {
    super::log_pid1_stderr(format_args!("NAGI_DEV_NOTES_SESSION_END_UNCONFIRMED"));
    // Keep the login control FD alive until both Session and storage cleanup
    // are confirmed. An unconfirmed termination must not publish EOF.
    super::wait_in_pid1(super::wait_for_pid1_os_event);
}
