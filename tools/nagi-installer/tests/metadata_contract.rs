use nagi_installer::{
    AppSdkManifestAdapter, ErrorKind, FailureInjector, FailurePoint, Installer, InstallerError,
    ManifestAdapter, MetadataReferences, NoFailureInjector, NoopPolicy, PackageMetadata,
    PackageSource, VirtualFile,
};
use nagi_sdk::app_contract::{
    AppEntrypoint, AppIdentity, AppManifestContract, AppOrigin, AppStateVersion, ContractVersion,
    DisplayName, EntrypointKind, StateCompatibility, APP_MANIFEST_SCHEMA_VERSION, EN_US,
    SDK_CONTRACT_VERSION,
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

const APP: &str = "com.nagi.metadata-boundary";
const ENTRY: &str = "bin/app.napp";
static NEXT_ROOT: AtomicU64 = AtomicU64::new(1);
struct TestRoot(PathBuf);
impl TestRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "nagi-metadata-contract-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for TestRoot {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn manifest(version: &str) -> AppManifestContract<'_> {
    AppManifestContract {
        schema_version: APP_MANIFEST_SCHEMA_VERSION,
        sdk_contract_version: SDK_CONTRACT_VERSION,
        identity: AppIdentity::new(APP, version, AppOrigin::ThirdParty, None).unwrap(),
        display_name: DisplayName {
            en_us: "Synthetic package",
            ja_jp: None,
        },
        supported_locales: &[EN_US],
        icon: None,
        entrypoint: AppEntrypoint {
            kind: EntrypointKind::Native,
            target: ENTRY,
        },
        resources: &[],
        intents: &[],
        requested_capabilities: &[],
        background_services: &[],
        state: StateCompatibility {
            current: AppStateVersion(1),
            minimum_readable: AppStateVersion(1),
        },
    }
}
// A synthetic adapter exercises the public metadata boundary independently of SDK projection.
struct FakeAdapter;
impl ManifestAdapter<str> for FakeAdapter {
    fn adapt(&self, version: &str) -> Result<PackageMetadata, InstallerError> {
        Ok(PackageMetadata {
            app_id: APP.into(),
            version: version.into(),
            manifest_schema_version: APP_MANIFEST_SCHEMA_VERSION,
            entrypoint: ENTRY.into(),
            required_capabilities: vec![],
            references: MetadataReferences::default(),
        })
    }
}
fn package(version: &str) -> Result<PackageSource, InstallerError> {
    PackageSource::from_virtual_files(
        FakeAdapter.adapt(version)?,
        vec![VirtualFile {
            path: ENTRY.into(),
            contents: version.as_bytes().to_vec(),
            executable: true,
        }],
    )
}
fn assert_active(installer: &Installer, version: &str) {
    let active = installer.installed(APP).unwrap().unwrap();
    assert_eq!(active.version, version);
    assert_eq!(
        fs::read(installer.package_path(&active).unwrap().join(ENTRY)).unwrap(),
        version.as_bytes()
    );
    assert_eq!(installer.inventory().unwrap().len(), 1);
}

#[test]
fn oversized_core_components_fail_at_sdk_and_fake_metadata_boundaries() {
    for version in [
        "18446744073709551616.0.0",
        "0.18446744073709551616.0",
        "0.0.18446744073709551616",
    ] {
        let manifest = manifest(version);
        assert!(
            manifest.validate().is_ok(),
            "SDK syntax fixture must be valid"
        );
        assert_eq!(
            AppSdkManifestAdapter.adapt(&manifest).unwrap_err().kind(),
            ErrorKind::InvalidMetadata
        );
        let projected = FakeAdapter.adapt(version).unwrap();
        assert_eq!(
            projected.validate().unwrap_err().kind(),
            ErrorKind::InvalidMetadata
        );
        assert_eq!(
            package(version).unwrap_err().kind(),
            ErrorKind::InvalidMetadata
        );
        // Metadata must fail before attempting any source directory I/O.
        assert_eq!(
            PackageSource::from_directory("no-such-synthetic-package", projected)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidMetadata
        );
    }
}

#[test]
fn maximum_core_components_roundtrip_without_poisoning_inventory() {
    for version in [
        "18446744073709551615.0.0",
        "0.18446744073709551615.0",
        "0.0.18446744073709551615",
    ] {
        let root = TestRoot::new();
        let installer = Installer::open(&root.0).unwrap();
        assert!(AppSdkManifestAdapter.adapt(&manifest(version)).is_ok());
        installer.install(package(version).unwrap()).unwrap();
        drop(installer);
        let reopened = Installer::open(&root.0).unwrap();
        reopened.recover().unwrap();
        assert_active(&reopened, version);
    }
}

#[test]
fn incompatible_manifest_and_sdk_are_rejected_without_active_state_changes() {
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    installer.install(package("1.0.0").unwrap()).unwrap();
    let before = fs::read(root.0.join("inventory.json")).unwrap();
    for schema in [0, APP_MANIFEST_SCHEMA_VERSION + 1, u16::MAX] {
        let mut input = manifest("2.0.0");
        input.schema_version = schema;
        assert!(
            matches!(AppSdkManifestAdapter.adapt(&input), Err(InstallerError::UnsupportedSchema { kind: "app manifest", version }) if version == u32::from(schema))
        );
    }
    let mut input = manifest("2.0.0");
    input.sdk_contract_version = ContractVersion {
        major: SDK_CONTRACT_VERSION.major + 1,
        minor: 0,
    };
    assert_eq!(
        AppSdkManifestAdapter.adapt(&input).unwrap_err().kind(),
        ErrorKind::InvalidMetadata
    );
    assert_eq!(fs::read(root.0.join("inventory.json")).unwrap(), before);
    assert_active(&installer, "1.0.0");
}

#[test]
fn prerelease_and_build_precedence_rejections_preserve_state_and_allow_upgrade() {
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    installer
        .install(package("1.0.0-rc.10+old").unwrap())
        .unwrap();
    let before = fs::read(root.0.join("inventory.json")).unwrap();
    for (version, expected) in [
        ("1.0.0-rc.2", ErrorKind::DowngradeRejected),
        ("1.0.0-rc.10+new", ErrorKind::VersionConflict),
    ] {
        assert_eq!(
            installer
                .install(package(version).unwrap())
                .unwrap_err()
                .kind(),
            expected
        );
        assert_eq!(fs::read(root.0.join("inventory.json")).unwrap(), before);
        assert_active(&installer, "1.0.0-rc.10+old");
        for dir in ["staging", "transactions"] {
            assert_eq!(fs::read_dir(root.0.join(dir)).unwrap().count(), 0);
        }
    }
    installer.install(package("1.0.0").unwrap()).unwrap();
    assert_active(&installer, "1.0.0");
}

struct FailAt(FailurePoint);
impl FailureInjector for FailAt {
    fn check(&mut self, point: FailurePoint) -> Result<(), String> {
        if point == self.0 {
            Err("synthetic interruption".into())
        } else {
            Ok(())
        }
    }
}
#[test]
fn interrupted_first_install_recovers_to_empty_then_accepts_retry() {
    for point in [
        FailurePoint::AfterJournalCreated,
        FailurePoint::AfterStaging,
        FailurePoint::BeforeJournalCommit,
    ] {
        let root = TestRoot::new();
        let installer = Installer::open(&root.0).unwrap();
        assert_eq!(
            installer
                .install_with(
                    package("1.0.0").unwrap(),
                    &mut NoopPolicy,
                    &mut FailAt(point)
                )
                .unwrap_err()
                .kind(),
            ErrorKind::InjectedFailure
        );
        drop(installer);
        let reopened = Installer::open(&root.0).unwrap();
        reopened.recover().unwrap();
        let recovered = reopened.inventory().unwrap();
        assert!(recovered.is_empty());
        reopened.recover().unwrap();
        assert_eq!(reopened.inventory().unwrap(), recovered);
        for dir in ["staging", "transactions"] {
            assert_eq!(fs::read_dir(root.0.join(dir)).unwrap().count(), 0);
        }
        reopened.install(package("1.0.0").unwrap()).unwrap();
        assert_active(&reopened, "1.0.0");
    }
}

struct CorruptStagedEntry(PathBuf);

impl FailureInjector for CorruptStagedEntry {
    fn check(&mut self, point: FailurePoint) -> Result<(), String> {
        if point == FailurePoint::AfterStaging {
            // Keep the length and executable bit so file integrity must detect the change.
            assert_eq!(fs::read(&self.0).unwrap(), b"2.0.0");
            fs::write(&self.0, b"9.0.0").unwrap();
        }
        Ok(())
    }
}

#[test]
fn corrupted_staged_update_preserves_previous_inventory_and_accepts_retry() {
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    let previous = installer.install(package("1.0.0").unwrap()).unwrap();
    let plan = installer.plan_install(package("2.0.0").unwrap()).unwrap();
    let staged_entry = root
        .0
        .join(plan.staged_destination())
        .join("payload")
        .join(ENTRY);
    let candidate_path = root.0.join(plan.active_destination());

    let error = installer
        .execute_install_with(plan, &mut NoopPolicy, &mut CorruptStagedEntry(staged_entry))
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StagingFailure);
    assert!(!candidate_path.try_exists().unwrap());

    drop(installer);
    let reopened = Installer::open(&root.0).unwrap();
    assert_eq!(reopened.installed(APP).unwrap(), Some(previous.clone()));
    reopened.recover().unwrap();
    assert_eq!(reopened.installed(APP).unwrap(), Some(previous));
    assert_active(&reopened, "1.0.0");
    for dir in ["staging", "transactions"] {
        assert_eq!(fs::read_dir(root.0.join(dir)).unwrap().count(), 0);
    }

    reopened.install(package("2.0.0").unwrap()).unwrap();
    assert_active(&reopened, "2.0.0");
}

fn sdk_package(version: &str) -> PackageSource {
    sdk_package_for(APP, version)
}

fn sdk_package_for(app: &str, version: &str) -> PackageSource {
    let contract = AppManifestContract {
        identity: AppIdentity::new(app, version, AppOrigin::ThirdParty, None).unwrap(),
        ..manifest(version)
    };
    let metadata = AppSdkManifestAdapter.adapt(&contract).unwrap();
    PackageSource::from_virtual_files(
        metadata,
        vec![
            VirtualFile {
                path: ENTRY.into(),
                contents: version.as_bytes().to_vec(),
                executable: true,
            },
            VirtualFile {
                path: "share/resource.txt".into(),
                contents: b"synthetic resource".to_vec(),
                executable: false,
            },
        ],
    )
    .unwrap()
}

#[test]
fn partial_sdk_update_recovers_without_publishing_an_incomplete_package() {
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    let old = installer.install(sdk_package("1.0.0")).unwrap();
    let plan = installer.plan_install(sdk_package("2.0.0")).unwrap();
    let partial = root.0.join(plan.staged_destination()).join("payload");
    let candidate = root.0.join(plan.active_destination());

    assert_eq!(
        installer
            .execute_install_with(
                plan,
                &mut NoopPolicy,
                &mut FailAt(FailurePoint::AfterFirstStagedFile),
            )
            .unwrap_err()
            .kind(),
        ErrorKind::InjectedFailure
    );
    let written = [ENTRY, "share/resource.txt"]
        .iter()
        .filter(|path| partial.join(path).is_file())
        .count();
    assert_eq!(written, 1);
    assert!(!candidate.exists());
    drop(installer);

    let reopened = Installer::open(&root.0).unwrap();
    reopened.recover().unwrap();
    assert_eq!(reopened.installed(APP).unwrap(), Some(old));
    assert_active(&reopened, "1.0.0");
    assert!(!partial.exists());
    assert!(!candidate.exists());
    let installed = reopened.install(sdk_package("2.0.0")).unwrap();
    assert_eq!(
        fs::read(
            reopened
                .package_path(&installed)
                .unwrap()
                .join("share/resource.txt")
        )
        .unwrap(),
        b"synthetic resource"
    );
    assert_active(&reopened, "2.0.0");
}

#[test]
fn sdk_update_recovery_removes_a_promoted_package_before_inventory_switch() {
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    let old = installer.install(sdk_package("1.0.0")).unwrap();
    let inventory_path = root.0.join("inventory.json");
    let before = fs::read(&inventory_path).unwrap();
    let plan = installer.plan_install(sdk_package("2.0.0")).unwrap();
    let candidate = root.0.join(plan.active_destination());
    assert_eq!(
        installer
            .execute_install_with(
                plan,
                &mut NoopPolicy,
                &mut FailAt(FailurePoint::BeforeActiveSwitch),
            )
            .unwrap_err()
            .kind(),
        ErrorKind::InjectedFailure
    );
    assert_eq!(fs::read(candidate.join(ENTRY)).unwrap(), b"2.0.0");
    assert_eq!(fs::read(&inventory_path).unwrap(), before);
    drop(installer);

    let reopened = Installer::open(&root.0).unwrap();
    reopened.recover().unwrap();
    assert_eq!(reopened.installed(APP).unwrap(), Some(old));
    assert_active(&reopened, "1.0.0");
    assert!(!candidate.exists());
    assert_eq!(
        fs::read_dir(root.0.join("transactions")).unwrap().count(),
        0
    );
}

#[test]
fn sdk_update_retains_app_data_and_keeps_inventory_aligned_with_the_active_package() {
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    let old = installer.install(sdk_package("1.0.0")).unwrap();
    let data = root.0.join("data").join(APP);
    fs::create_dir_all(&data).unwrap();
    let note = data.join("note.txt");
    fs::write(&note, b"keep this note").unwrap();
    #[cfg(unix)]
    let original_identity = {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::metadata(&note).unwrap();
        (metadata.dev(), metadata.ino())
    };
    let assert_data = |expected: &[u8]| {
        assert_eq!(fs::read(&note).unwrap(), expected);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = fs::metadata(&note).unwrap();
            assert_eq!((metadata.dev(), metadata.ino()), original_identity);
        }
    };

    let error = installer
        .install_with(
            sdk_package("2.0.0"),
            &mut NoopPolicy,
            &mut FailAt(FailurePoint::AfterActiveSwitch),
        )
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InjectedFailure);
    drop(installer);
    assert_data(b"keep this note");

    // The app can save new data before the installer runs recovery.
    let edited = b"revision 2 saved after the interruption";
    fs::write(&note, edited).unwrap();

    let reopened = Installer::open(&root.0).unwrap();
    reopened.recover().unwrap();
    assert_active(&reopened, "1.0.0");
    assert_eq!(reopened.installed(APP).unwrap(), Some(old));
    assert_data(edited);
    let recovered = reopened.inventory().unwrap();
    reopened.recover().unwrap();
    assert_eq!(reopened.inventory().unwrap(), recovered);
    assert_data(edited);

    let before_retry = b"revision 3 saved after recovery";
    fs::write(&note, before_retry).unwrap();
    let updated = reopened.install(sdk_package("2.0.0")).unwrap();
    drop(reopened);
    let reopened = Installer::open(&root.0).unwrap();
    assert_active(&reopened, "2.0.0");
    assert_eq!(reopened.installed(APP).unwrap(), Some(updated));
    assert_data(before_retry);
    assert_eq!(fs::read_dir(&data).unwrap().count(), 1);
}

#[test]
fn rollback_restores_only_the_interrupted_sdk_update() {
    const PEER: &str = "com.nagi.metadata-peer";
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    let old = installer.install(sdk_package("1.0.0")).unwrap();
    installer.install(sdk_package_for(PEER, "1.0.0")).unwrap();
    let pending = installer.plan_install(sdk_package("2.0.0")).unwrap();
    let peer = installer.install(sdk_package_for(PEER, "2.0.0")).unwrap();
    let peer_entry = installer.package_path(&peer).unwrap().join(ENTRY);
    let candidate = root.0.join(pending.active_destination());

    assert_eq!(
        installer
            .execute_install_with(
                pending,
                &mut NoopPolicy,
                &mut FailAt(FailurePoint::AfterActiveSwitch),
            )
            .unwrap_err()
            .kind(),
        ErrorKind::InjectedFailure
    );
    drop(installer);

    let reopened = Installer::open(&root.0).unwrap();
    reopened.recover().unwrap();
    assert_eq!(reopened.installed(APP).unwrap(), Some(old));
    assert_eq!(reopened.installed(PEER).unwrap(), Some(peer.clone()));
    assert_eq!(fs::read(&peer_entry).unwrap(), b"2.0.0");
    assert!(!candidate.exists());
    assert_eq!(reopened.inventory().unwrap().len(), 2);

    let peer_data = root.0.join("data").join(PEER).join("revision");
    fs::create_dir_all(peer_data.parent().unwrap()).unwrap();
    fs::write(&peer_data, b"peer data after its committed update").unwrap();
    let updated = reopened.install(sdk_package("2.0.0")).unwrap();
    drop(reopened);

    let again = Installer::open(&root.0).unwrap();
    assert_eq!(again.installed(APP).unwrap(), Some(updated));
    assert_eq!(again.installed(PEER).unwrap(), Some(peer));
    assert_eq!(fs::read(peer_entry).unwrap(), b"2.0.0");
    assert_eq!(
        fs::read(peer_data).unwrap(),
        b"peer data after its committed update"
    );
}

#[test]
fn sdk_plan_can_proceed_after_recovery_restores_its_original_base() {
    let root = TestRoot::new();
    let planner = Installer::open(&root.0).unwrap();
    planner.install(sdk_package("1.0.0")).unwrap();
    let pending = planner.plan_install(sdk_package("3.0.0")).unwrap();
    let stale = planner.plan_install(sdk_package("4.0.0")).unwrap();
    let stale_destination = root.0.join(stale.active_destination());

    let writer = Installer::open(&root.0).unwrap();
    let interrupted = writer.plan_install(sdk_package("2.0.0")).unwrap();
    let rejected_payload = root.0.join(interrupted.active_destination());
    assert_eq!(
        writer
            .execute_install_with(
                interrupted,
                &mut NoopPolicy,
                &mut FailAt(FailurePoint::AfterActiveSwitch),
            )
            .unwrap_err()
            .kind(),
        ErrorKind::InjectedFailure
    );
    assert!(rejected_payload.exists());
    drop(writer);

    // Executing the retained plan first recovers the interrupted writer.
    planner
        .execute_install_with(pending, &mut NoopPolicy, &mut NoFailureInjector)
        .unwrap();
    assert!(!rejected_payload.exists());
    assert_active(&planner, "3.0.0");
    let settled = planner.inventory().unwrap();
    assert_eq!(
        planner
            .execute_install_with(stale, &mut NoopPolicy, &mut NoFailureInjector)
            .unwrap_err()
            .kind(),
        ErrorKind::ConcurrentModification
    );
    assert_eq!(planner.inventory().unwrap(), settled);
    assert!(!stale_destination.exists());
    assert_eq!(fs::read_dir(root.0.join("staging")).unwrap().count(), 0);
    assert_eq!(
        fs::read_dir(root.0.join("transactions")).unwrap().count(),
        0
    );
}

#[test]
fn sdk_plan_cannot_reuse_a_same_version_reinstall_as_its_base() {
    let root = TestRoot::new();
    let planner = Installer::open(&root.0).unwrap();
    let first = planner.install(sdk_package("1.0.0")).unwrap();
    let stale = planner.plan_install(sdk_package("2.0.0")).unwrap();

    let writer = Installer::open(&root.0).unwrap();
    writer.uninstall(APP).unwrap();
    let reinstalled = writer.install(sdk_package("1.0.0")).unwrap();
    assert_eq!(reinstalled.version, first.version);
    assert_ne!(reinstalled.transaction_id, first.transaction_id);
    let before = writer.inventory().unwrap();

    assert_eq!(
        planner
            .execute_install_with(stale, &mut NoopPolicy, &mut NoFailureInjector)
            .unwrap_err()
            .kind(),
        ErrorKind::ConcurrentModification
    );
    assert_eq!(planner.installed(APP).unwrap(), Some(reinstalled));
    assert_eq!(planner.inventory().unwrap(), before);
    assert_active(&planner, "1.0.0");
}

#[test]
fn sdk_adapter_preserves_the_manifest_rejection_reason() {
    use nagi_sdk::app_contract::{CapabilityRequest, ManifestDiagnostic};

    let mut invalid_target = manifest("1.0.0");
    invalid_target.entrypoint.target = "../app.napp";
    let capabilities = [CapabilityRequest {
        id: "storage/read",
        purpose_key: None,
    }];
    let mut invalid_capability = manifest("1.0.0");
    invalid_capability.requested_capabilities = &capabilities;
    for (candidate, expected) in [
        (invalid_target, ManifestDiagnostic::InvalidTarget),
        (
            invalid_capability,
            ManifestDiagnostic::InvalidCapabilityId(0),
        ),
    ] {
        assert_eq!(candidate.validate_detailed(), Err(expected));
        assert_eq!(
            AppSdkManifestAdapter
                .adapt(&candidate)
                .unwrap_err()
                .to_string(),
            format!("SDK manifest: {expected}")
        );
    }
}

#[test]
fn sdk_adapter_projects_the_installer_fields_from_the_same_manifest() {
    use nagi_sdk::app_contract::CapabilityRequest;

    let mut sdk = manifest("1.2.3");
    sdk.requested_capabilities = &[
        CapabilityRequest {
            id: "storage.read",
            purpose_key: None,
        },
        CapabilityRequest {
            id: "files.search",
            purpose_key: Some("permission.search"),
        },
    ];
    let projected = AppSdkManifestAdapter.adapt(&sdk).unwrap();
    assert_eq!(projected.app_id, sdk.identity.identifier());
    assert_eq!(projected.version, sdk.identity.version());
    assert_eq!(projected.manifest_schema_version, sdk.schema_version);
    assert_eq!(projected.entrypoint, sdk.entrypoint.target);
    assert_eq!(
        projected.required_capabilities,
        ["files.search", "storage.read"]
    );
}
