use nagi_installer::{
    AppSdkManifestAdapter, ErrorKind, FailureInjector, FailurePoint, Installer, InstallerError,
    ManifestAdapter, MetadataReferences, NoFailureInjector, NoopPolicy, PackageMetadata,
    PackageSource, VirtualFile,
};
use nagi_sdk::app_contract::{
    AppEntrypoint, AppIdentity, AppManifestContract, AppOrigin, AppStateVersion, ContractVersion,
    DisplayName, EntrypointKind, ManifestDiagnostic, StateCompatibility,
    APP_MANIFEST_SCHEMA_VERSION, EN_US, SDK_CONTRACT_VERSION,
};
use std::{
    fs,
    path::{Path, PathBuf},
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
fn oversized_core_components_share_the_sdk_and_metadata_version_diagnostic() {
    for version in [
        "18446744073709551616.0.0",
        "0.18446744073709551616.0",
        "0.0.18446744073709551616",
    ] {
        let reason =
            AppIdentity::new_detailed(APP, version, AppOrigin::ThirdParty, None).unwrap_err();
        assert_eq!(reason, ManifestDiagnostic::InvalidVersion);
        let projected = FakeAdapter.adapt(version).unwrap();
        assert!(matches!(
            projected.validate(),
            Err(InstallerError::InvalidMetadata(message)) if message == reason.to_string()
        ));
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
    for (point, promoted) in [
        (FailurePoint::AfterJournalCreated, false),
        (FailurePoint::AfterStaging, false),
        (FailurePoint::BeforeActiveSwitch, true),
        (FailurePoint::BeforeJournalCommit, true),
    ] {
        let root = TestRoot::new();
        let installer = Installer::open(&root.0).unwrap();
        let plan = installer.plan_install(package("1.0.0").unwrap()).unwrap();
        let candidate = root.0.join(plan.active_destination());
        let data = root.0.join("data").join(APP);
        fs::create_dir_all(&data).unwrap();
        let retained = data.join("note");
        fs::write(&retained, b"Data retained from a previous install").unwrap();

        assert_eq!(
            installer
                .execute_install_with(plan, &mut NoopPolicy, &mut FailAt(point))
                .unwrap_err()
                .kind(),
            ErrorKind::InjectedFailure
        );
        assert_eq!(candidate.is_dir(), promoted);
        drop(installer);
        let reopened = Installer::open(&root.0).unwrap();
        reopened.recover().unwrap();
        let recovered = reopened.inventory().unwrap();
        assert!(recovered.is_empty());
        assert!(!candidate.exists());
        reopened.recover().unwrap();
        assert_eq!(reopened.inventory().unwrap(), recovered);
        for dir in ["staging", "transactions"] {
            assert_eq!(fs::read_dir(root.0.join(dir)).unwrap().count(), 0);
        }
        reopened.install(package("1.0.0").unwrap()).unwrap();
        assert_active(&reopened, "1.0.0");
        assert_eq!(
            fs::read(retained).unwrap(),
            b"Data retained from a previous install"
        );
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
    for (point, expected_files) in [
        (FailurePoint::AfterFirstStagedFile, 1),
        (FailurePoint::AfterStaging, 2),
    ] {
        let root = TestRoot::new();
        let installer = Installer::open(&root.0).unwrap();
        let old = installer.install(sdk_package("1.0.0")).unwrap();
        let plan = installer.plan_install(sdk_package("2.0.0")).unwrap();
        let partial = root.0.join(plan.staged_destination()).join("payload");
        let candidate = root.0.join(plan.active_destination());

        assert_eq!(
            installer
                .execute_install_with(plan, &mut NoopPolicy, &mut FailAt(point),)
                .unwrap_err()
                .kind(),
            ErrorKind::InjectedFailure
        );
        let written = [ENTRY, "share/resource.txt"]
            .iter()
            .filter(|path| partial.join(path).is_file())
            .count();
        assert_eq!(written, expected_files, "{point:?}");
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
fn update_preserves_an_occupied_version_destination() {
    const PEER: &str = "com.nagi.metadata-peer";
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    let original = installer.install(sdk_package("1.0.0")).unwrap();
    let peer = installer.install(sdk_package_for(PEER, "2.0.0")).unwrap();
    let data = root.0.join("data").join(APP);
    fs::create_dir_all(&data).unwrap();
    let saved = data.join("saved");
    fs::write(&saved, b"saved data").unwrap();

    let plan = installer.plan_install(sdk_package("2.0.0")).unwrap();
    let destination = root.0.join(plan.active_destination());
    fs::create_dir(&destination).unwrap();
    let existing = destination.join("existing");
    fs::write(&existing, b"unrelated directory content").unwrap();
    let inventory = root.0.join("inventory.json");
    let before = fs::read(&inventory).unwrap();

    let error = installer
        .execute_install_with(plan, &mut NoopPolicy, &mut NoFailureInjector)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::CommitFailure);
    assert_eq!(fs::read(&existing).unwrap(), b"unrelated directory content");
    assert_eq!(fs::read(&inventory).unwrap(), before);
    assert_eq!(
        fs::read_dir(root.0.join("transactions")).unwrap().count(),
        0
    );
    assert_eq!(fs::read_dir(root.0.join("staging")).unwrap().count(), 0);

    drop(installer);
    let reopened = Installer::open(&root.0).unwrap();
    assert_eq!(reopened.installed(APP).unwrap(), Some(original));
    assert_eq!(reopened.installed(PEER).unwrap(), Some(peer.clone()));
    let updated = reopened.install(sdk_package("2.0.0")).unwrap();
    assert_eq!(reopened.installed(APP).unwrap(), Some(updated));
    assert_eq!(reopened.installed(PEER).unwrap(), Some(peer));
    assert_eq!(fs::read(existing).unwrap(), b"unrelated directory content");
    assert_eq!(fs::read(saved).unwrap(), b"saved data");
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
    let inventory_path = root.0.join("inventory.json");
    let read_inventory = || -> serde_json::Value {
        serde_json::from_slice(&fs::read(&inventory_path).unwrap()).unwrap()
    };
    let committed_inventory = read_inventory();

    assert_eq!(
        installer
            .execute_install_with(
                pending,
                &mut NoopPolicy,
                &mut FailAt(FailurePoint::BeforeJournalCommit),
            )
            .unwrap_err()
            .kind(),
        ErrorKind::InjectedFailure
    );
    let uncommitted_inventory = read_inventory();
    assert_eq!(uncommitted_inventory["packages"][APP]["version"], "2.0.0");
    assert_eq!(fs::read(candidate.join(ENTRY)).unwrap(), b"2.0.0");
    drop(installer);

    let peer_data = root.0.join("data").join(PEER).join("revision");
    fs::create_dir_all(peer_data.parent().unwrap()).unwrap();
    fs::write(&peer_data, b"peer data after its committed update").unwrap();

    let reopened = Installer::open(&root.0).unwrap();
    reopened.recover().unwrap();
    let recovered_inventory = read_inventory();
    assert_eq!(
        recovered_inventory["packages"],
        committed_inventory["packages"]
    );
    assert!(
        recovered_inventory["generation"].as_u64().unwrap()
            > uncommitted_inventory["generation"].as_u64().unwrap()
    );
    assert_eq!(reopened.installed(APP).unwrap(), Some(old));
    assert_eq!(reopened.installed(PEER).unwrap(), Some(peer.clone()));
    assert_eq!(fs::read(&peer_entry).unwrap(), b"2.0.0");
    assert!(!candidate.exists());
    assert_eq!(reopened.inventory().unwrap().len(), 2);

    reopened.recover().unwrap();
    assert_eq!(read_inventory(), recovered_inventory);
    assert_eq!(
        fs::read(&peer_data).unwrap(),
        b"peer data after its committed update"
    );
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

const PACKAGE_CHILD_ROOT: &str = "NAGI_INSTALLER_TEST_PACKAGE_ROOT";
const PACKAGE_CHILD_BOUNDARY: &str = "NAGI_INSTALLER_TEST_PACKAGE_BOUNDARY";
const PACKAGE_INTERRUPTED: i32 = 74;

struct ExitAt(FailurePoint);

impl FailureInjector for ExitAt {
    fn check(&mut self, point: FailurePoint) -> Result<(), String> {
        if point == self.0 {
            // Terminate the subprocess without returning through the installer
            // or running its destructors.
            std::process::exit(PACKAGE_INTERRUPTED);
        }
        Ok(())
    }
}

#[test]
#[ignore = "subprocess for SDK package interruption tests"]
fn sdk_package_interruption_child() {
    let root = PathBuf::from(std::env::var_os(PACKAGE_CHILD_ROOT).expect("fixture root"));
    let installer = Installer::open(root).unwrap();
    let boundary = std::env::var(PACKAGE_CHILD_BOUNDARY).expect("package interruption boundary");
    let point = match boundary.as_str() {
        "first-staged-file" => FailurePoint::AfterFirstStagedFile,
        "before-active-switch" => FailurePoint::BeforeActiveSwitch,
        "active-switch" => FailurePoint::AfterActiveSwitch,
        "uninstall-before-commit" => FailurePoint::BeforeJournalCommit,
        "uninstall-after-commit" => FailurePoint::BeforeUninstallPackageCleanup,
        _ => panic!("unknown package interruption boundary"),
    };
    let mut exit = ExitAt(point);
    match point {
        FailurePoint::BeforeJournalCommit | FailurePoint::BeforeUninstallPackageCleanup => {
            installer
                .uninstall_with(APP, &mut NoopPolicy, &mut exit)
                .unwrap();
        }
        _ => {
            installer
                .install_with(sdk_package("2.0.0"), &mut NoopPolicy, &mut exit)
                .unwrap();
        }
    }
    panic!("package operation completed without reaching the selected boundary");
}

fn interrupt_package_at(root: &Path, boundary: &str) {
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "sdk_package_interruption_child", "--ignored"])
        .env(PACKAGE_CHILD_ROOT, root)
        .env(PACKAGE_CHILD_BOUNDARY, boundary)
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(PACKAGE_INTERRUPTED),
        "child did not reach {boundary}: {} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr),
    );
}

#[test]
fn sdk_update_recovers_after_the_installer_process_exits() {
    const PEER: &str = "com.nagi.metadata-peer";
    for (boundary, app_version_while_interrupted, candidate_promoted) in [
        ("first-staged-file", "1.0.0", false),
        ("before-active-switch", "1.0.0", true),
        ("active-switch", "2.0.0", true),
    ] {
        let root = TestRoot::new();
        let installer = Installer::open(&root.0).unwrap();
        let old = installer.install(sdk_package("1.0.0")).unwrap();
        installer.install(sdk_package_for(PEER, "1.0.0")).unwrap();
        let peer = installer.install(sdk_package_for(PEER, "2.0.0")).unwrap();
        drop(installer);

        let data = root.0.join("data").join(APP);
        fs::create_dir_all(&data).unwrap();
        let note = data.join("note.txt");
        fs::write(&note, b"saved before update").unwrap();
        interrupt_package_at(&root.0, boundary);

        let mut journals = fs::read_dir(root.0.join("transactions")).unwrap();
        let journal: serde_json::Value =
            serde_json::from_slice(&fs::read(journals.next().unwrap().unwrap().path()).unwrap())
                .unwrap();
        assert!(journals.next().is_none());
        let candidate = root
            .0
            .join(journal["target"]["active_location"].as_str().unwrap());
        assert_eq!(candidate.exists(), candidate_promoted, "{boundary}");
        if candidate_promoted {
            assert_eq!(fs::read(candidate.join(ENTRY)).unwrap(), b"2.0.0");
        }

        let inventory: serde_json::Value =
            serde_json::from_slice(&fs::read(root.0.join("inventory.json")).unwrap()).unwrap();
        assert_eq!(
            inventory["packages"][APP]["version"],
            app_version_while_interrupted
        );
        assert_eq!(inventory["packages"][PEER]["version"], "2.0.0");
        assert_eq!(fs::read(&note).unwrap(), b"saved before update");
        fs::write(&note, b"saved after the interruption").unwrap();
        #[cfg(unix)]
        let original_note = {
            use std::os::unix::fs::MetadataExt;
            let metadata = fs::metadata(&note).unwrap();
            (metadata.dev(), metadata.ino())
        };

        let reopened = Installer::open(&root.0).unwrap();
        // Listing is the first operation after the child exits.
        let recovered = reopened.inventory().unwrap();
        assert_eq!(recovered.len(), 2);
        assert_eq!(recovered.get(APP), Some(&old));
        assert_eq!(recovered.get(PEER), Some(&peer));
        assert_eq!(recovered.pending_cleanup_app_ids().count(), 0);
        assert!(!candidate.exists(), "{boundary}");
        assert_eq!(reopened.inventory().unwrap(), recovered);
        assert_eq!(
            fs::read(reopened.package_path(&old).unwrap().join(ENTRY)).unwrap(),
            b"1.0.0"
        );
        assert_eq!(fs::read(&note).unwrap(), b"saved after the interruption");
        assert_eq!(
            fs::read_dir(root.0.join("transactions")).unwrap().count(),
            0
        );

        let updated = reopened.install(sdk_package("2.0.0")).unwrap();
        drop(reopened);
        let reopened = Installer::open(&root.0).unwrap();
        let after_update = reopened.inventory().unwrap();
        assert_eq!(after_update.len(), 2);
        assert_eq!(after_update.get(APP), Some(&updated));
        assert_eq!(after_update.get(PEER), Some(&peer));
        let updated_directory = reopened.package_path(&updated).unwrap();
        assert_eq!(fs::read(updated_directory.join(ENTRY)).unwrap(), b"2.0.0");
        let uninstall = reopened.uninstall(APP).unwrap();
        assert_eq!(uninstall.removed_version, updated.version);
        assert!(uninstall.package_files_removed);
        drop(reopened);
        let reopened = Installer::open(&root.0).unwrap();
        let after_uninstall = reopened.inventory().unwrap();
        assert_eq!(after_uninstall.len(), 1);
        assert_eq!(after_uninstall.get(PEER), Some(&peer));
        assert!(!updated_directory.exists());
        assert_eq!(after_uninstall.pending_cleanup_app_ids().count(), 0);
        assert_eq!(
            fs::read(reopened.package_path(&peer).unwrap().join(ENTRY)).unwrap(),
            b"2.0.0"
        );
        assert_eq!(fs::read(&note).unwrap(), b"saved after the interruption");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = fs::metadata(&note).unwrap();
            assert_eq!((metadata.dev(), metadata.ino()), original_note);
        }
    }
}

#[test]
fn inventory_finishes_a_committed_sdk_update_after_process_exit() {
    const PEER: &str = "com.nagi.metadata-peer";
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    let old = installer.install(sdk_package("1.0.0")).unwrap();
    let peer = installer.install(sdk_package_for(PEER, "3.0.0")).unwrap();
    let note = root.0.join("data").join(APP).join("note");
    fs::create_dir_all(note.parent().unwrap()).unwrap();
    fs::write(&note, b"before the update").unwrap();
    drop(installer);

    interrupt_package_at(&root.0, "active-switch");
    let journals = root.0.join("transactions");
    let mut pending = fs::read_dir(&journals).unwrap();
    let journal_path = pending.next().unwrap().unwrap().path();
    assert!(pending.next().is_none());
    let mut journal: serde_json::Value =
        serde_json::from_slice(&fs::read(&journal_path).unwrap()).unwrap();
    let inventory_path = root.0.join("inventory.json");
    let durable_inventory = fs::read(&inventory_path).unwrap();
    let inventory: serde_json::Value = serde_json::from_slice(&durable_inventory).unwrap();
    assert_eq!(journal["phase"], "committing");
    assert_eq!(journal["target"], inventory["packages"][APP]);
    assert_eq!(journal["target"]["version"], "2.0.0");
    assert_eq!(journal["prior"]["transaction_id"], old.transaction_id);

    // Model a durable commit marker with cleanup still pending. The child
    // above produced the actual pre-cleanup inventory and payload on disk.
    journal["phase"] = "committed".into();
    let committed_marker = serde_json::to_vec(&journal).unwrap();
    fs::write(&journal_path, &committed_marker).unwrap();
    fs::write(&note, b"saved after the interruption").unwrap();
    let staging = root.0.join(journal["staging_location"].as_str().unwrap());
    let candidate = root
        .0
        .join(journal["target"]["active_location"].as_str().unwrap());
    let candidate = candidate.canonicalize().unwrap();
    assert_eq!(fs::read(candidate.join(ENTRY)).unwrap(), b"2.0.0");

    assert!(staging.is_dir());
    for interrupted_after_staging_cleanup in [false, true] {
        if interrupted_after_staging_cleanup {
            // Model an interruption after staging removal and before
            // removal of the durable journal.
            fs::write(&journal_path, &committed_marker).unwrap();
            assert!(!staging.exists());
        }
        let reopened = Installer::open(&root.0).unwrap();
        let inventory = reopened.inventory().unwrap();
        let active = inventory.get(APP).unwrap();
        assert_eq!(inventory.len(), 2);
        assert_eq!(active.version, "2.0.0");
        assert_eq!(
            Some(active.transaction_id.as_str()),
            journal["target"]["transaction_id"].as_str()
        );
        assert_eq!(reopened.package_path(active).unwrap(), candidate);
        assert_eq!(fs::read(candidate.join(ENTRY)).unwrap(), b"2.0.0");
        assert_eq!(inventory.get(PEER), Some(&peer));
        assert_eq!(
            fs::read(reopened.package_path(&peer).unwrap().join(ENTRY)).unwrap(),
            b"3.0.0"
        );
        assert_eq!(fs::read(&note).unwrap(), b"saved after the interruption");
        assert_eq!(fs::read(&inventory_path).unwrap(), durable_inventory);
        assert_eq!(inventory.pending_cleanup_app_ids().count(), 0);
        assert_eq!(fs::read_dir(&journals).unwrap().count(), 0);
        assert!(!staging.exists());
    }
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
    let duplicate_requests = [
        CapabilityRequest {
            id: "storage.read",
            purpose_key: None,
        },
        CapabilityRequest {
            id: "storage.read",
            purpose_key: Some("permission.read"),
        },
    ];
    let mut duplicate_capability = manifest("1.0.0");
    duplicate_capability.requested_capabilities = &duplicate_requests;
    let mut unreadable_state = manifest("1.0.0");
    unreadable_state.state.minimum_readable = AppStateVersion(2);
    for (candidate, expected) in [
        (invalid_target, ManifestDiagnostic::InvalidTarget),
        (
            invalid_capability,
            ManifestDiagnostic::InvalidCapabilityId(0),
        ),
        (
            duplicate_capability,
            ManifestDiagnostic::DuplicateCapability(1),
        ),
        (
            unreadable_state,
            ManifestDiagnostic::UnreadableCurrentVersion,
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
    assert_eq!(sdk.requested_capabilities[0].id, "storage.read");
    assert_eq!(
        sdk.requested_capabilities[1].purpose_key,
        Some("permission.search")
    );

    let mut localized_sdk = sdk;
    localized_sdk.display_name.ja_jp = Some("合成パッケージ");
    localized_sdk.supported_locales = &[EN_US, "ja-JP"];
    let reversed_capabilities = [sdk.requested_capabilities[1], sdk.requested_capabilities[0]];
    localized_sdk.requested_capabilities = &reversed_capabilities;
    assert_eq!(
        AppSdkManifestAdapter.adapt(&localized_sdk).unwrap(),
        projected
    );
    assert_eq!(localized_sdk.display_name.ja_jp, Some("合成パッケージ"));

    let package = PackageSource::from_virtual_files(
        projected,
        vec![VirtualFile {
            path: sdk.entrypoint.target.into(),
            contents: b"projected SDK package".to_vec(),
            executable: true,
        }],
    )
    .unwrap();
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    let installed = installer.install(package).unwrap();
    drop(installer);

    let reopened = Installer::open(&root.0).unwrap();
    let restored = reopened
        .installed(sdk.identity.identifier())
        .unwrap()
        .unwrap();
    assert_eq!(restored, installed);
    assert_eq!(restored.version, sdk.identity.version());
    assert_eq!(
        restored.required_capabilities,
        ["files.search", "storage.read"]
    );
    assert_eq!(
        fs::read(
            reopened
                .package_path(&restored)
                .unwrap()
                .join(sdk.entrypoint.target)
        )
        .unwrap(),
        b"projected SDK package"
    );
}

#[test]
fn sdk_uninstall_recovers_according_to_the_commit_after_process_exit() {
    const PEER: &str = "com.nagi.metadata-peer";
    for (boundary, committed) in [
        ("uninstall-before-commit", false),
        ("uninstall-after-commit", true),
    ] {
        let root = TestRoot::new();
        let installer = Installer::open(&root.0).unwrap();
        let active = installer.install(sdk_package("1.0.0")).unwrap();
        let peer = installer.install(sdk_package_for(PEER, "1.0.0")).unwrap();
        let package = installer.package_path(&active).unwrap();
        let peer_entry = installer.package_path(&peer).unwrap().join(ENTRY);
        let note = root.0.join("data").join(APP).join("note");
        fs::create_dir_all(note.parent().unwrap()).unwrap();
        fs::write(&note, b"before uninstall").unwrap();
        drop(installer);

        interrupt_package_at(&root.0, boundary);
        assert!(package.is_dir());
        let raw: serde_json::Value =
            serde_json::from_slice(&fs::read(root.0.join("inventory.json")).unwrap()).unwrap();
        assert!(raw["packages"].get(APP).is_none(), "{boundary}");
        assert_eq!(raw["packages"][PEER]["version"], "1.0.0");
        fs::write(&note, b"updated after process exit").unwrap();

        let reopened = Installer::open(&root.0).unwrap();
        let inventory = reopened.inventory().unwrap();
        assert_eq!(
            inventory.get(APP),
            (!committed).then_some(&active),
            "{boundary}"
        );
        assert_eq!(inventory.get(PEER), Some(&peer));
        assert_eq!(inventory.pending_cleanup_app_ids().count(), 0);
        assert_eq!(package.exists(), !committed, "{boundary}");
        if !committed {
            assert_eq!(fs::read(package.join(ENTRY)).unwrap(), b"1.0.0");
        }
        assert_eq!(fs::read(peer_entry).unwrap(), b"1.0.0");
        assert_eq!(fs::read(note).unwrap(), b"updated after process exit");
    }
}

#[test]
fn inventory_reopens_an_interrupted_sdk_uninstall_before_commit() {
    for point in [
        FailurePoint::BeforeUninstallActiveSwitch,
        FailurePoint::AfterUninstallActiveSwitch,
        FailurePoint::BeforeJournalCommit,
    ] {
        let root = TestRoot::new();
        let installer = Installer::open(&root.0).unwrap();
        let active = installer.install(sdk_package("1.0.0")).unwrap();
        let active_directory = installer.package_path(&active).unwrap();
        let active_payload = active_directory.join(ENTRY);
        let original_payload = fs::read(&active_payload).unwrap();
        let retry_plan = installer.plan_uninstall(APP).unwrap();
        let data = root.0.join("data").join(APP);
        fs::create_dir_all(&data).unwrap();
        let note = data.join("note");
        fs::write(&note, b"original Data").unwrap();

        assert_eq!(
            installer
                .uninstall_with(APP, &mut NoopPolicy, &mut FailAt(point))
                .unwrap_err()
                .kind(),
            ErrorKind::InjectedFailure
        );
        drop(installer);
        fs::write(&note, b"Data saved after interruption").unwrap();

        let reopened = Installer::open(&root.0).unwrap();
        let recovered = reopened.inventory().unwrap();
        assert_eq!(recovered.get(APP), Some(&active));
        assert_eq!(recovered.pending_cleanup_app_ids().count(), 0);
        assert_eq!(reopened.package_path(&active).unwrap(), active_directory);
        assert_eq!(fs::read(&active_payload).unwrap(), original_payload);
        assert_active(&reopened, "1.0.0");
        assert_eq!(fs::read(&note).unwrap(), b"Data saved after interruption");
        drop(reopened);

        let reopened_again = Installer::open(&root.0).unwrap();
        assert_eq!(reopened_again.inventory().unwrap(), recovered);
        let outcome = reopened_again
            .execute_uninstall_with(retry_plan, &mut NoopPolicy, &mut NoFailureInjector)
            .unwrap();
        assert_eq!(outcome.removed_version, active.version);
        assert!(outcome.package_files_removed);
        drop(reopened_again);

        let after_retry = Installer::open(&root.0).unwrap();
        let inventory = after_retry.inventory().unwrap();
        assert!(inventory.is_empty());
        assert_eq!(inventory.pending_cleanup_app_ids().count(), 0);
        assert!(!active_directory.exists());
        assert_eq!(fs::read(note).unwrap(), b"Data saved after interruption");
    }
}

#[test]
fn inventory_reopens_a_committed_sdk_uninstall_without_touching_peer_data() {
    const PEER: &str = "com.nagi.metadata-peer";
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    let active = installer.install(sdk_package("1.0.0")).unwrap();
    let active_directory = installer.package_path(&active).unwrap();
    let peer_before = installer.install(sdk_package_for(PEER, "1.0.0")).unwrap();
    let peer_before_executable = installer.package_path(&peer_before).unwrap().join(ENTRY);
    let data = root.0.join("data");
    let app_note = data.join(APP).join("note");
    let peer_note = data.join(PEER).join("note");
    for (note, contents) in [
        (&app_note, &b"retained app Data"[..]),
        (&peer_note, &b"retained peer Data"[..]),
    ] {
        fs::create_dir_all(note.parent().unwrap()).unwrap();
        fs::write(note, contents).unwrap();
    }

    assert_eq!(
        installer
            .uninstall_with(
                APP,
                &mut NoopPolicy,
                &mut FailAt(FailurePoint::BeforeUninstallPackageCleanup),
            )
            .unwrap_err()
            .kind(),
        ErrorKind::InjectedFailure
    );
    assert!(active_directory.is_dir());
    drop(installer);
    fs::write(&app_note, b"app Data saved after interruption").unwrap();
    fs::write(&peer_note, b"peer Data saved after interruption").unwrap();

    let reopened = Installer::open(&root.0).unwrap();
    let recovered = reopened.inventory().unwrap();
    assert!(recovered.get(APP).is_none());
    assert_eq!(recovered.get(PEER), Some(&peer_before));
    assert_eq!(fs::read(peer_before_executable).unwrap(), b"1.0.0");
    assert_eq!(recovered.pending_cleanup_app_ids().count(), 0);
    assert!(!active_directory.exists());
    let peer = reopened.install(sdk_package_for(PEER, "2.0.0")).unwrap();
    drop(reopened);

    let reopened_again = Installer::open(&root.0).unwrap();
    let inventory = reopened_again.inventory().unwrap();
    assert!(inventory.get(APP).is_none());
    assert_eq!(inventory.get(PEER), Some(&peer));
    assert_eq!(inventory.len(), 1);
    let peer_executable = reopened_again.package_path(&peer).unwrap().join(ENTRY);
    assert_eq!(fs::read(peer_executable).unwrap(), b"2.0.0");
    let replacement = reopened_again.install(sdk_package("2.0.0")).unwrap();
    assert_ne!(
        reopened_again.package_path(&replacement).unwrap(),
        active_directory
    );
    drop(reopened_again);

    let after_reinstall = Installer::open(&root.0).unwrap();
    let inventory = after_reinstall.inventory().unwrap();
    assert_eq!(inventory.len(), 2);
    assert_eq!(inventory.get(APP), Some(&replacement));
    assert_eq!(inventory.get(PEER), Some(&peer));
    assert_eq!(inventory.pending_cleanup_app_ids().count(), 0);
    let executable = after_reinstall
        .package_path(&replacement)
        .unwrap()
        .join(ENTRY);
    assert_eq!(fs::read(executable).unwrap(), b"2.0.0");
    assert_eq!(
        fs::read(app_note).unwrap(),
        b"app Data saved after interruption"
    );
    assert_eq!(
        fs::read(peer_note).unwrap(),
        b"peer Data saved after interruption"
    );
}

#[test]
fn stale_uninstall_plan_does_not_remove_a_same_version_reinstall() {
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    let first = installer.install(sdk_package("1.0.0")).unwrap();
    let old_directory = installer.package_path(&first).unwrap();
    let stale = installer.plan_uninstall(APP).unwrap();
    let data = root.0.join("data").join(APP);
    fs::create_dir_all(&data).unwrap();
    let note = data.join("note");
    fs::write(&note, b"Data from the first install").unwrap();

    let writer = Installer::open(&root.0).unwrap();
    writer.uninstall(APP).unwrap();
    let replacement = writer.install(sdk_package("1.0.0")).unwrap();
    assert_ne!(first, replacement);
    let new_directory = writer.package_path(&replacement).unwrap();
    assert_ne!(old_directory, new_directory);
    let new_payload = new_directory.join(ENTRY);
    let expected_payload = fs::read(&new_payload).unwrap();
    let installed = writer.inventory().unwrap();
    assert_eq!(
        installer
            .execute_uninstall_with(stale, &mut NoopPolicy, &mut NoFailureInjector)
            .unwrap_err()
            .kind(),
        ErrorKind::ConcurrentModification
    );

    let reopened = Installer::open(&root.0).unwrap();
    assert_eq!(reopened.inventory().unwrap(), installed);
    assert_eq!(reopened.installed(APP).unwrap(), Some(replacement));
    assert!(!old_directory.exists());
    assert_eq!(fs::read(&new_payload).unwrap(), expected_payload);
    assert_eq!(installed.pending_cleanup_app_ids().count(), 0);
    assert_active(&reopened, "1.0.0");
    assert_eq!(fs::read(&note).unwrap(), b"Data from the first install");

    reopened.uninstall(APP).unwrap();
    assert!(reopened.inventory().unwrap().is_empty());
    assert_eq!(fs::read(note).unwrap(), b"Data from the first install");
}

#[test]
fn uninstall_plan_remains_valid_after_a_peer_update() {
    const PEER: &str = "com.nagi.metadata-peer";
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    let target = installer.install(sdk_package("1.0.0")).unwrap();
    let target_directory = installer.package_path(&target).unwrap();
    installer.install(sdk_package_for(PEER, "1.0.0")).unwrap();
    let plan = installer.plan_uninstall(APP).unwrap();

    let writer = Installer::open(&root.0).unwrap();
    let peer = writer.install(sdk_package_for(PEER, "2.0.0")).unwrap();
    drop(writer);
    let outcome = installer
        .execute_uninstall_with(plan, &mut NoopPolicy, &mut NoFailureInjector)
        .unwrap();
    assert_eq!(outcome.app_id, APP);
    assert_eq!(outcome.removed_version, target.version);
    assert!(outcome.package_files_removed);
    drop(installer);

    let reopened = Installer::open(&root.0).unwrap();
    let inventory = reopened.inventory().unwrap();
    assert_eq!(inventory.len(), 1);
    assert_eq!(inventory.get(PEER), Some(&peer));
    assert_eq!(inventory.pending_cleanup_app_ids().count(), 0);
    assert!(!target_directory.exists());
    let executable = reopened.package_path(&peer).unwrap().join(ENTRY);
    assert_eq!(fs::read(executable).unwrap(), b"2.0.0");
}

#[test]
fn install_plan_remains_valid_after_a_peer_update() {
    const PEER: &str = "com.nagi.metadata-peer";
    let root = TestRoot::new();
    let planner = Installer::open(&root.0).unwrap();
    planner.install(sdk_package("1.0.0")).unwrap();
    planner.install(sdk_package_for(PEER, "1.0.0")).unwrap();
    let plan = planner.plan_install(sdk_package("2.0.0")).unwrap();
    let planned_path = planner.root().join(plan.active_destination());

    let writer = Installer::open(&root.0).unwrap();
    let peer = writer.install(sdk_package_for(PEER, "3.0.0")).unwrap();
    drop(writer);

    let installed = planner
        .execute_install_with(plan, &mut NoopPolicy, &mut NoFailureInjector)
        .unwrap();
    drop(planner);

    let reopened = Installer::open(&root.0).unwrap();
    let listing = reopened.inventory().unwrap();
    assert_eq!(listing.len(), 2);
    assert_eq!(listing.get(APP), Some(&installed));
    assert_eq!(listing.get(PEER), Some(&peer));
    assert_eq!(reopened.package_path(&installed).unwrap(), planned_path);
    assert_eq!(fs::read(planned_path.join(ENTRY)).unwrap(), b"2.0.0");
    let peer_entry = reopened.package_path(&peer).unwrap().join(ENTRY);
    assert_eq!(fs::read(peer_entry).unwrap(), b"3.0.0");
}

#[test]
fn peer_install_recovers_an_interrupted_first_install_before_committing() {
    const PEER: &str = "com.nagi.metadata-peer";
    let root = TestRoot::new();
    let planner = Installer::open(&root.0).unwrap();
    let plan = planner
        .plan_install(sdk_package_for(PEER, "1.0.0"))
        .unwrap();

    let writer = Installer::open(&root.0).unwrap();
    let interrupted = writer.plan_install(sdk_package("1.0.0")).unwrap();
    let promoted = writer.root().join(interrupted.active_destination());
    assert_eq!(
        writer
            .execute_install_with(
                interrupted,
                &mut NoopPolicy,
                &mut FailAt(FailurePoint::BeforeJournalCommit),
            )
            .unwrap_err()
            .kind(),
        ErrorKind::InjectedFailure,
    );
    assert_eq!(fs::read(promoted.join(ENTRY)).unwrap(), b"1.0.0");
    drop(writer);

    let peer = planner
        .execute_install_with(plan, &mut NoopPolicy, &mut NoFailureInjector)
        .unwrap();
    drop(planner);

    let reopened = Installer::open(&root.0).unwrap();
    let listing = reopened.inventory().unwrap();
    assert_eq!(listing.len(), 1);
    assert_eq!(listing.get(PEER), Some(&peer));
    assert!(listing.get(APP).is_none());
    assert!(!promoted.exists());
    let peer_entry = reopened.package_path(&peer).unwrap().join(ENTRY);
    assert_eq!(fs::read(peer_entry).unwrap(), b"1.0.0");
}

#[test]
fn retained_uninstall_rolls_back_an_interrupted_update_before_removing_the_base() {
    let root = TestRoot::new();
    let planner = Installer::open(&root.0).unwrap();
    let installed = planner.install(sdk_package("1.0.0")).unwrap();
    let original = planner.package_path(&installed).unwrap();
    let uninstall = planner.plan_uninstall(APP).unwrap();
    let note = planner.root().join("data").join(APP).join("note");
    fs::create_dir_all(note.parent().unwrap()).unwrap();

    let writer = Installer::open(&root.0).unwrap();
    let interrupted = writer.plan_install(sdk_package("2.0.0")).unwrap();
    let promoted = writer.root().join(interrupted.active_destination());
    assert_eq!(
        writer
            .execute_install_with(
                interrupted,
                &mut NoopPolicy,
                &mut FailAt(FailurePoint::AfterActiveSwitch),
            )
            .unwrap_err()
            .kind(),
        ErrorKind::InjectedFailure,
    );
    assert_eq!(fs::read(promoted.join(ENTRY)).unwrap(), b"2.0.0");
    fs::write(&note, b"user revision during the interrupted update").unwrap();
    drop(writer);

    let outcome = planner
        .execute_uninstall_with(uninstall, &mut NoopPolicy, &mut NoFailureInjector)
        .unwrap();
    assert_eq!(outcome.removed_version, installed.version);
    assert!(outcome.package_files_removed);
    drop(planner);

    let reopened = Installer::open(&root.0).unwrap();
    let listing = reopened.inventory().unwrap();
    assert!(listing.is_empty());
    assert_eq!(listing.pending_cleanup_app_ids().count(), 0);
    assert!(!original.exists());
    assert!(!promoted.exists());
    assert_eq!(
        fs::read(note).unwrap(),
        b"user revision during the interrupted update"
    );
}

#[cfg(unix)]
#[test]
fn uninstall_retries_parent_sync_when_removed_directory_is_already_absent() {
    use std::os::unix::fs::PermissionsExt;

    const PEER: &str = "com.nagi.metadata-peer";
    let root = TestRoot::new();
    let installer = Installer::open(&root.0).unwrap();
    let app = installer.install(sdk_package("1.0.0")).unwrap();
    let peer = installer.install(sdk_package_for(PEER, "1.0.0")).unwrap();
    let app_directory = installer.package_path(&app).unwrap();
    let note = root.0.join("data").join(APP).join("note");
    fs::create_dir_all(note.parent().unwrap()).unwrap();
    fs::write(&note, b"retained Data").unwrap();
    let packages = root.0.join("packages");
    let permissions = fs::metadata(&packages).unwrap().permissions();

    // Search and writes still allow the unlink. Opening the parent to sync
    // it requires read permission, which privileged test users can bypass.
    fs::set_permissions(&packages, fs::Permissions::from_mode(0o300)).unwrap();
    match fs::File::open(&packages) {
        Ok(_) => {
            fs::set_permissions(&packages, permissions).unwrap();
            return;
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {}
        Err(error) => {
            fs::set_permissions(&packages, permissions).unwrap();
            panic!("could not inspect the packages directory: {error}");
        }
    }
    let uninstall = installer.uninstall(APP);
    drop(installer);
    let pending = Installer::open(&root.0).and_then(|installer| installer.inventory());
    fs::set_permissions(&packages, permissions).unwrap();

    assert!(!uninstall.unwrap().package_files_removed);
    assert!(!app_directory.exists());
    let pending = pending.unwrap();
    assert!(pending.get(APP).is_none());
    assert_eq!(pending.get(PEER), Some(&peer));
    assert_eq!(pending.pending_cleanup_app_ids().collect::<Vec<_>>(), [APP]);

    let installer = Installer::open(&root.0).unwrap();
    let recovered = installer.inventory().unwrap();
    assert!(recovered.get(APP).is_none());
    assert_eq!(recovered.get(PEER), Some(&peer));
    assert_eq!(recovered.pending_cleanup_app_ids().count(), 0);
    assert_eq!(fs::read(note).unwrap(), b"retained Data");
}
