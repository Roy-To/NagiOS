#![cfg(unix)]

use ed25519_dalek::{Signer, SigningKey};
use nagi_init_package_provider::{
    linux_package_persistence::LinuxInstalledPackagePersistence,
    package_trust::{
        InstallationState, InstalledPackageBlobStore, InstalledPackageDigestIndex,
        InstalledPackageDigestRecord, InstalledPackageInventory, InventoryReadError,
        OwnedPackageInventorySnapshot, PackageProviderError, PackageSecurityProvider,
        PackageServiceSessionOwner, PackageServiceSessionOwnerError, SystemPackageStore,
    },
};
use nagi_model::AppId;
use nagi_package::{
    build_xapp, InstallPolicy, InstalledPackage, PackageError, PackageManifest, PackageService,
    PackageView, MAX_PACKAGE_BYTES, MAX_SLOTS, SIGNATURE_BYTES,
};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

const TEST_ONLY_RFC8032_SEED: [u8; 32] = [
    0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c, 0xc4,
    0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae, 0x7f, 0x60,
];
const OTHER_TEST_ONLY_SEED: [u8; 32] = [0x42; 32];
const MANIFEST: &[u8] =
    b"id=org.nagi.fixture\nname=Fixture\nversion=1.0.0\nentry=fixture.elf\nsurfaces=compact\n";
const OTHER_MANIFEST: &[u8] =
    b"id=org.nagi.other\nname=Other\nversion=1.0.0\nentry=other.elf\nsurfaces=compact\n";

static NEXT_PACKAGE_STORE_PATH: AtomicUsize = AtomicUsize::new(0);

struct TestPackagePersistence {
    path: PathBuf,
    owner_uid: u32,
}

impl TestPackagePersistence {
    fn new() -> Self {
        let serial = NEXT_PACKAGE_STORE_PATH.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "nagi-package-provider-test-{}-{serial}",
            std::process::id()
        ));
        fs::create_dir(&path).expect("create isolated package store directory");
        let root = File::open(&path).expect("open isolated package store directory");
        let owner_uid = root
            .metadata()
            .expect("read isolated package store metadata")
            .uid();
        drop(root);
        Self { path, owner_uid }
    }

    fn open_adapter(&self) -> LinuxInstalledPackagePersistence {
        let root = File::open(&self.path).expect("reopen package store directory");
        LinuxInstalledPackagePersistence::from_trusted_directory(root, self.owner_uid)
            .expect("adopt reopened package store directory")
    }
}

fn durable_index_snapshot(
    persistence: &TestPackagePersistence,
    expected_count: usize,
) -> (Vec<u8>, [Option<InstalledPackageDigestRecord>; MAX_SLOTS]) {
    let index = persistence.open_adapter();
    let mut records = [None; MAX_SLOTS];
    index
        .read_snapshot(&mut records)
        .expect("read durable digest index through the production Linux adapter");
    assert_eq!(records.iter().flatten().count(), expected_count);
    let bytes = fs::read(persistence.path.join("package-digest-index.v1"))
        .expect("read exact durable digest-index bytes");
    (bytes, records)
}

fn assert_rejected_install_preserves_baseline(
    owner: &PackageServiceSessionOwner<'_>,
    persistence: &TestPackagePersistence,
    baseline_package: &[u8],
    baseline: OwnedPackageInventorySnapshot,
    before_index_bytes: &[u8],
    before_records: &[Option<InstalledPackageDigestRecord>; MAX_SLOTS],
) {
    assert!(!owner.is_quarantined());
    assert_eq!(
        owner.capture_for_system_service(baseline_package, b"org.nagi.fixture"),
        Ok(baseline)
    );
    assert!(owner.lease_for_system_service_dispatch(&baseline).is_ok());
    let (after_index_bytes, after_records) = durable_index_snapshot(persistence, 1);
    assert_eq!(after_index_bytes, before_index_bytes);
    assert_eq!(&after_records, before_records);
}

impl Drop for TestPackagePersistence {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn signed_package(manifest: &[u8], key: &SigningKey) -> Vec<u8> {
    signed_package_with_executable(manifest, b"fixture ELF bytes", key)
}

fn signed_package_with_executable(manifest: &[u8], executable: &[u8], key: &SigningKey) -> Vec<u8> {
    let mut bytes = vec![0; MAX_PACKAGE_BYTES];
    let placeholder = [0; SIGNATURE_BYTES];
    let length = build_xapp(
        manifest,
        executable,
        b"",
        b"",
        b"",
        &placeholder,
        &mut bytes,
    )
    .expect("build signed fixture package");
    let signature = key.sign(&bytes[..length - SIGNATURE_BYTES]);
    bytes[length - SIGNATURE_BYTES..length].copy_from_slice(&signature.to_bytes());
    bytes[..length].to_vec()
}

fn unsigned_package(manifest: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; MAX_PACKAGE_BYTES];
    let length = build_xapp(
        manifest,
        b"fixture ELF bytes",
        b"",
        b"",
        b"",
        b"",
        &mut bytes,
    )
    .expect("build unsigned fixture package");
    bytes[..length].to_vec()
}

fn raw_package(manifest: &[u8]) -> Vec<u8> {
    let executable = b"fixture ELF bytes";
    let mut bytes = vec![0; 24 + manifest.len() + executable.len()];
    bytes[..4].copy_from_slice(b"XAPP");
    bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
    bytes[8..10].copy_from_slice(&(manifest.len() as u16).to_le_bytes());
    bytes[10..14].copy_from_slice(&(executable.len() as u32).to_le_bytes());
    bytes[24..24 + manifest.len()].copy_from_slice(manifest);
    bytes[24 + manifest.len()..].copy_from_slice(executable);
    bytes
}

#[test]
fn oversized_xapp_is_rejected_before_package_signature_verification() {
    let trusted_key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED)
        .verifying_key()
        .to_bytes();
    let service = PackageService::new();
    let provider = PackageSecurityProvider::new(Some(&trusted_key), &service);
    let oversized = vec![0; MAX_PACKAGE_BYTES + 1];

    assert_eq!(
        provider.inspect(&oversized).map(|_| ()),
        Err(PackageProviderError::InvalidPackage(
            PackageError::Oversized
        ))
    );
    let mut inventory = [None; MAX_SLOTS];
    assert_eq!(service.list_inventory(&mut inventory), Ok(0));
}

#[test]
fn verifies_injected_fixture_key_and_reports_real_installed_or_missing_state() {
    // This deterministic key is test-only and deliberately differs from the
    // pinned Developer Preview vector. No product credential is present here.
    let test_key = SigningKey::from_bytes(&OTHER_TEST_ONLY_SEED);
    let package = signed_package(MANIFEST, &test_key);
    let mut service = PackageService::new();
    let parsed = PackageView::parse(&package).unwrap();
    assert_eq!(
        service.install(
            &parsed,
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
        ),
        Err(PackageError::InvalidSignature)
    );
    service
        .install_with_trusted_key(
            &parsed,
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
            &test_key.verifying_key().to_bytes(),
        )
        .unwrap();

    let key = test_key.verifying_key().to_bytes();
    let provider = PackageSecurityProvider::new(Some(&key), &service);
    let inspection = provider.inspect(&package).unwrap();
    assert_eq!(
        inspection.verified_package.manifest().id(),
        b"org.nagi.fixture"
    );
    assert_eq!(
        inspection.verified_package.view().executable(),
        b"fixture ELF bytes"
    );
    assert_eq!(
        inspection.installation,
        InstallationState::Installed { generation: 1 }
    );

    let empty_service = PackageService::new();
    let empty_provider = PackageSecurityProvider::new(Some(&key), &empty_service);
    assert_eq!(
        empty_provider.inspect(&package).unwrap().installation,
        InstallationState::NotInstalled
    );

    let mut listed = [service
        .info(AppId::from_identifier(b"org.nagi.fixture"))
        .unwrap(); MAX_SLOTS];
    assert_eq!(provider.list_installed(&mut listed).unwrap(), 1);
    assert_eq!(listed[0].manifest.id(), b"org.nagi.fixture");
}

#[test]
fn session_owner_adopts_before_first_install_and_fences_stale_or_foreign_snapshots() {
    let signing_key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted_key = signing_key.verifying_key().to_bytes();
    let initial = signed_package(MANIFEST, &signing_key);
    let replacement_manifest =
        b"id=org.nagi.fixture\nname=Fixture\nversion=2.0.0\nentry=fixture.elf\nsurfaces=compact\n";
    let replacement = signed_package(replacement_manifest, &signing_key);
    let mut owner = PackageServiceSessionOwner::new(Some(&trusted_key), PackageService::new());

    assert_eq!(
        owner.capture(&initial, b"org.nagi.fixture"),
        Err(PackageServiceSessionOwnerError::NotInstalled)
    );

    let first_install = owner
        .install(
            &initial,
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
        )
        .expect("first install goes through the preexisting session owner");
    assert_eq!(
        first_install.app_id,
        AppId::from_identifier(b"org.nagi.fixture")
    );
    let first_snapshot = owner
        .capture(&initial, b"org.nagi.fixture")
        .expect("capture the installed generation through the same owner");
    assert_eq!(first_snapshot.generation(), 1);
    {
        let lease = owner
            .lease_for_dispatch(&first_snapshot)
            .expect("lease the exact retained service generation");
        let inspection = PackageSecurityProvider::new(Some(&trusted_key), lease.inventory())
            .inspect(&initial)
            .expect("inspect against the leased inventory");
        assert_eq!(
            inspection.installation,
            InstallationState::Installed { generation: 1 }
        );
    }

    let foreign_owner = PackageServiceSessionOwner::new(Some(&trusted_key), PackageService::new());
    assert_eq!(
        foreign_owner.lease_for_dispatch(&first_snapshot).err(),
        Some(PackageServiceSessionOwnerError::OwnerMismatch)
    );

    let replacement_install = owner
        .install(
            &replacement,
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
        )
        .expect("reinstall through the same owner");
    assert!(replacement_install.replaced);
    assert_eq!(
        owner.lease_for_dispatch(&first_snapshot).err(),
        Some(PackageServiceSessionOwnerError::StaleGeneration {
            captured: 1,
            current: 2,
        })
    );
    let current_snapshot = owner
        .capture(&replacement, b"org.nagi.fixture")
        .expect("capture the replacement generation");
    assert_eq!(current_snapshot.generation(), 2);
    assert!(owner.lease_for_dispatch(&current_snapshot).is_ok());

    owner
        .remove(AppId::from_identifier(b"org.nagi.fixture"))
        .expect("remove through the same owner");
    assert_eq!(
        owner.lease_for_dispatch(&current_snapshot).err(),
        Some(PackageServiceSessionOwnerError::NotInstalled)
    );
}

#[test]
fn quarantined_generation_rejects_retry_and_all_package_mutations() {
    let signing_key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted_key = signing_key.verifying_key().to_bytes();
    let initial = signed_package(MANIFEST, &signing_key);
    let replacement = signed_package(
        b"id=org.nagi.fixture\nname=Fixture\nversion=2.0.0\nentry=fixture.elf\nsurfaces=compact\n",
        &signing_key,
    );
    let mut owner = PackageServiceSessionOwner::new(Some(&trusted_key), PackageService::new());
    owner
        .install(
            &initial,
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
        )
        .unwrap();
    let snapshot = owner.capture(&initial, b"org.nagi.fixture").unwrap();
    let lease = owner.lease_for_dispatch(&snapshot).unwrap();

    // Simulates the launch owner failing to prove exact process termination.
    // Quarantine is enforced by the real package session owner, not by a mock.
    lease.quarantine();

    assert_eq!(
        owner.capture(&initial, b"org.nagi.fixture"),
        Err(PackageServiceSessionOwnerError::Quarantined)
    );
    assert_eq!(
        owner.lease_for_dispatch(&snapshot).err(),
        Some(PackageServiceSessionOwnerError::Quarantined)
    );
    assert_eq!(
        owner.install(
            &replacement,
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
        ),
        Err(PackageServiceSessionOwnerError::Quarantined)
    );
    assert_eq!(
        owner.remove(AppId::from_identifier(b"org.nagi.fixture")),
        Err(PackageServiceSessionOwnerError::Quarantined)
    );

    assert!(owner.is_quarantined());
}

#[test]
fn generation_lease_binds_the_exact_signed_executable_bytes() {
    let signing_key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted_key = signing_key.verifying_key().to_bytes();
    let package_a = signed_package_with_executable(MANIFEST, b"executable A", &signing_key);
    let package_b = signed_package_with_executable(MANIFEST, b"executable B", &signing_key);
    let mut owner = PackageServiceSessionOwner::new(Some(&trusted_key), PackageService::new());
    owner
        .install(
            &package_a,
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
        )
        .unwrap();
    let snapshot_a = owner.capture(&package_a, b"org.nagi.fixture").unwrap();

    assert_eq!(
        owner.capture(&package_b, b"org.nagi.fixture"),
        Err(PackageServiceSessionOwnerError::InstalledPackageBytesMismatch)
    );
    assert_eq!(
        owner
            .capture(&package_a, b"org.nagi.fixture")
            .unwrap()
            .generation(),
        1
    );

    let replacement = owner
        .install(
            &package_b,
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
        )
        .unwrap();
    assert!(replacement.replaced);
    assert_eq!(
        owner.lease_for_dispatch(&snapshot_a).err(),
        Some(PackageServiceSessionOwnerError::StaleGeneration {
            captured: 1,
            current: 2,
        })
    );
    let snapshot_b = owner.capture(&package_b, b"org.nagi.fixture").unwrap();
    assert_eq!(snapshot_b.generation(), 2);
    assert_ne!(
        snapshot_a.signed_package_sha256(),
        snapshot_b.signed_package_sha256()
    );
}

#[test]
fn durable_digest_index_readback_binds_reconstructed_service_generation() {
    let signing_key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted_key = signing_key.verifying_key().to_bytes();
    let package = signed_package(MANIFEST, &signing_key);
    let persistence = TestPackagePersistence::new();
    let mut blob_store = persistence.open_adapter();
    let mut index = persistence.open_adapter();
    let mut first_owner =
        PackageServiceSessionOwner::new(Some(&trusted_key), PackageService::new());
    first_owner
        .install_with_persistent_storage(
            &package,
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
            &mut blob_store,
            &mut index,
        )
        .expect("package blob and digest index are durably written and read back");

    let empty_store = TestPackagePersistence::new();
    let empty_blobs = empty_store.open_adapter();
    let empty_index = empty_store.open_adapter();
    assert!(matches!(
        PackageServiceSessionOwner::restore_from_persistent_storage(
            Some(&trusted_key),
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
            &empty_blobs,
            &empty_index,
        ),
        Err(PackageServiceSessionOwnerError::DigestIndexUnavailable)
    ));

    let restored_owner = PackageServiceSessionOwner::restore_from_persistent_storage(
        Some(&trusted_key),
        InstallPolicy {
            developer_mode: false,
            require_signature: true,
        },
        &blob_store,
        &index,
    )
    .expect("service generation is reconstructed from durable blobs and index");
    let snapshot = restored_owner
        .capture_for_system_service(&package, b"org.nagi.fixture")
        .expect("signed bytes match the reconstructed generation");
    assert_eq!(snapshot.generation(), 1);
    assert_eq!(snapshot.signed_package_bytes_len(), package.len() as u32);
    assert!(restored_owner
        .lease_for_system_service_dispatch(&snapshot)
        .is_ok());
}

#[cfg(target_os = "linux")]
#[test]
fn release_index_bootstrap_recovers_staging_without_resetting_used_store() {
    use std::os::unix::fs::PermissionsExt as _;

    let signing_key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let key = signing_key.verifying_key().to_bytes();
    let bytes = signed_package(MANIFEST, &signing_key);
    let policy = InstallPolicy {
        developer_mode: false,
        require_signature: true,
    };
    let persistence = TestPackagePersistence::new();
    let mut index = persistence.open_adapter();
    let mut blobs = persistence.open_adapter();
    let staging = persistence.path.join(".package-index-bootstrap.tmp");
    fs::write(&staging, b"interrupted").unwrap();
    fs::set_permissions(&staging, fs::Permissions::from_mode(0o600)).unwrap();
    index.initialize_empty_index().unwrap();
    assert!(!staging.exists());

    let mut owner = PackageServiceSessionOwner::restore_from_persistent_storage(
        Some(&key),
        policy,
        &blobs,
        &index,
    )
    .unwrap();
    owner
        .install_with_persistent_storage(&bytes, policy, &mut blobs, &mut index)
        .unwrap();
    let (expected_bytes, _) = durable_index_snapshot(&persistence, 1);
    drop((owner, blobs, index));

    let reopened = persistence.open_adapter();
    reopened.initialize_empty_index().unwrap();
    let restored = PackageServiceSessionOwner::restore_from_persistent_storage(
        Some(&key),
        policy,
        &reopened,
        &reopened,
    )
    .unwrap();
    assert_eq!(
        restored
            .read_installed_system_service_package(b"org.nagi.fixture", &reopened)
            .unwrap(),
        bytes
    );
    let index_path = persistence.path.join("package-digest-index.v1");
    assert_eq!(fs::read(&index_path).unwrap(), expected_bytes);
    fs::remove_file(&index_path).unwrap();
    assert!(reopened.initialize_empty_index().is_err());
    assert!(!index_path.exists());

    // An interrupted first-install staging file must not make a used store
    // look fresh when its committed index is missing.
    fs::write(&staging, b"interrupted").unwrap();
    fs::set_permissions(&staging, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(reopened.initialize_empty_index().is_err());
    assert!(!index_path.exists());
    assert_eq!(fs::read(&staging).unwrap(), b"interrupted");

    fs::write(&index_path, &expected_bytes).unwrap();
    fs::set_permissions(&index_path, fs::Permissions::from_mode(0o600)).unwrap();
    reopened.initialize_empty_index().unwrap();
    let restored = PackageServiceSessionOwner::restore_from_persistent_storage(
        Some(&key),
        policy,
        &reopened,
        &reopened,
    )
    .unwrap();
    assert_eq!(
        restored
            .read_installed_system_service_package(b"org.nagi.fixture", &reopened)
            .unwrap(),
        bytes
    );
    assert_eq!(fs::read(&index_path).unwrap(), expected_bytes);
}

#[cfg(all(target_os = "linux", feature = "dev-bootstrap-interruption"))]
#[test]
fn development_bootstrap_pause_observes_unpublished_index_and_skips_recovery() {
    use std::os::unix::fs::PermissionsExt as _;

    let fresh = TestPackagePersistence::new();
    let staging_name = ".package-index-bootstrap.tmp";
    let index_name = "package-digest-index.v1";
    let mut observations = 0;
    let mut staged = Vec::new();
    fresh
        .open_adapter()
        .initialize_empty_index_with_development_pause(&mut || {
            assert!(!fresh.path.join(index_name).exists());
            staged = fs::read(fresh.path.join(staging_name)).unwrap();
            observations += 1;
        })
        .unwrap();
    assert_eq!(observations, 1);
    assert!(!fresh.path.join(staging_name).exists());
    assert_eq!(fs::read(fresh.path.join(index_name)).unwrap(), staged);

    let interrupted = TestPackagePersistence::new();
    let resumed_stage = interrupted.path.join(staging_name);
    fs::write(&resumed_stage, &staged).unwrap();
    fs::set_permissions(&resumed_stage, fs::Permissions::from_mode(0o600)).unwrap();
    interrupted
        .open_adapter()
        .initialize_empty_index_with_development_pause(&mut || {
            panic!("resume must not pause a second time");
        })
        .unwrap();
    assert!(!resumed_stage.exists());
    assert_eq!(fs::read(interrupted.path.join(index_name)).unwrap(), staged);
}

#[test]
fn durable_digest_index_rejects_old_generation() {
    let signing_key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted_key = signing_key.verifying_key().to_bytes();
    let first = signed_package_with_executable(MANIFEST, b"executable A", &signing_key);
    let replacement = signed_package_with_executable(MANIFEST, b"executable B", &signing_key);
    let persistence = TestPackagePersistence::new();
    let mut blob_store = persistence.open_adapter();
    let mut old_index = persistence.open_adapter();
    let mut first_owner =
        PackageServiceSessionOwner::new(Some(&trusted_key), PackageService::new());
    first_owner
        .install_with_persistent_storage(
            &first,
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
            &mut blob_store,
            &mut old_index,
        )
        .unwrap();

    let mut restored_service = PackageService::new();
    for bytes in [&first, &replacement] {
        let parsed = PackageView::parse(bytes).unwrap();
        restored_service
            .install_with_trusted_key(
                &parsed,
                InstallPolicy {
                    developer_mode: false,
                    require_signature: true,
                },
                &trusted_key,
            )
            .unwrap();
    }
    let mut restored_owner = PackageServiceSessionOwner::new(Some(&trusted_key), restored_service);
    assert_eq!(
        restored_owner.restore_digest_index(&old_index),
        Err(PackageServiceSessionOwnerError::StaleGeneration {
            captured: 1,
            current: 2,
        })
    );
}

#[test]
fn persistent_restore_preserves_generations_and_advances_next_install() {
    let signing_key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted_key = signing_key.verifying_key().to_bytes();
    let first = signed_package_with_executable(MANIFEST, b"executable A", &signing_key);
    let replacement_manifest =
        b"id=org.nagi.fixture\nname=Fixture\nversion=2.0.0\nentry=fixture.elf\nsurfaces=compact\n";
    let replacement =
        signed_package_with_executable(replacement_manifest, b"executable B", &signing_key);
    let other = signed_package_with_executable(OTHER_MANIFEST, b"other executable", &signing_key);
    let persistence = TestPackagePersistence::new();

    let visible_inventory = |owner: &PackageServiceSessionOwner<'_>, package: &[u8]| {
        let manifest = PackageView::parse(package).unwrap().manifest();
        let generation = owner
            .capture_for_system_service(package, manifest.id())
            .unwrap();
        let lease = owner
            .lease_for_system_service_dispatch(&generation)
            .expect("read the live package inventory");
        let placeholder = InstalledPackage {
            manifest,
            generation: 0,
        };
        let provider = PackageSecurityProvider::new(Some(&trusted_key), lease.inventory());
        let mut installed = [placeholder; MAX_SLOTS];
        let count = provider.list_installed(&mut installed).unwrap();
        assert!(installed[count..].iter().all(|entry| *entry == placeholder));
        if count > 1 {
            let mut short = [placeholder];
            assert_eq!(
                provider.list_installed(&mut short),
                Err(PackageProviderError::InventoryOutputTooSmall)
            );
            assert_eq!(short, [placeholder]);
            assert_eq!(provider.list_installed(&mut installed), Ok(count));
        }
        let mut items = installed[..count]
            .iter()
            .map(|item| {
                (
                    item.manifest.id().to_owned(),
                    item.manifest.version().to_owned(),
                    item.generation,
                )
            })
            .collect::<Vec<_>>();
        items.sort_unstable();
        items
    };

    {
        let mut blobs = persistence.open_adapter();
        let mut index = persistence.open_adapter();
        let mut owner = PackageServiceSessionOwner::new(Some(&trusted_key), PackageService::new());
        let policy = InstallPolicy {
            developer_mode: false,
            require_signature: true,
        };
        owner
            .install_with_persistent_storage(&first, policy, &mut blobs, &mut index)
            .expect("persist first generation");
        assert_eq!(
            visible_inventory(&owner, &first),
            [(b"org.nagi.fixture".to_vec(), b"1.0.0".to_vec(), 1)]
        );
        owner
            .install_with_persistent_storage(&replacement, policy, &mut blobs, &mut index)
            .expect("persist replacement generation");
        assert_eq!(
            visible_inventory(&owner, &replacement),
            [(b"org.nagi.fixture".to_vec(), b"2.0.0".to_vec(), 2)]
        );
    }

    let mut blobs = persistence.open_adapter();
    let mut index = persistence.open_adapter();
    let policy = InstallPolicy {
        developer_mode: false,
        require_signature: true,
    };
    let mut restored = PackageServiceSessionOwner::restore_from_persistent_storage(
        Some(&trusted_key),
        policy,
        &blobs,
        &index,
    )
    .expect("restore current inventory from durable storage");
    let restored_package = restored
        .read_installed_system_service_package(b"org.nagi.fixture", &blobs)
        .expect("read the installed generation without an external package copy");
    assert_eq!(restored_package, replacement);
    let current = restored
        .capture_for_system_service(&restored_package, b"org.nagi.fixture")
        .expect("capture restored replacement");
    assert_eq!(current.generation(), 2);
    assert_eq!(
        restored.capture(&first, b"org.nagi.fixture"),
        Err(PackageServiceSessionOwnerError::InstalledPackageBytesMismatch)
    );
    restored
        .install_with_persistent_storage(&other, policy, &mut blobs, &mut index)
        .expect("new install follows the highest restored generation");
    let other_generation = restored
        .capture_for_system_service(&other, b"org.nagi.other")
        .unwrap();
    assert_eq!(other_generation.generation(), 3);

    let peer = (b"org.nagi.other".to_vec(), b"1.0.0".to_vec(), 3);
    assert_eq!(
        visible_inventory(&restored, &other),
        [
            (b"org.nagi.fixture".to_vec(), b"2.0.0".to_vec(), 2),
            peer.clone()
        ]
    );

    restored
        .remove_with_digest_index(AppId::from_identifier(b"org.nagi.fixture"), &mut index)
        .expect("remove the active fixture from the persistent index");
    assert_eq!(
        visible_inventory(&restored, &other).as_slice(),
        std::slice::from_ref(&peer)
    );
    drop(restored);
    drop(index);
    drop(blobs);
    let blobs = persistence.open_adapter();
    let index = persistence.open_adapter();
    let reopened = PackageServiceSessionOwner::restore_from_persistent_storage(
        Some(&trusted_key),
        policy,
        &blobs,
        &index,
    )
    .expect("reopen the remaining installed package from disk");
    assert_eq!(visible_inventory(&reopened, &other), [peer]);
    assert_eq!(
        reopened.read_installed_system_service_package(b"org.nagi.fixture", &blobs),
        Err(PackageServiceSessionOwnerError::NotInstalled)
    );
    assert_eq!(
        reopened.read_installed_system_service_package(b"org.nagi.other", &blobs),
        Ok(other)
    );
}

#[test]
fn persistent_update_retry_keeps_the_old_generation_until_the_index_commits() {
    assert_persistent_update_retry(|_, _, _| {});
}

#[cfg(target_os = "linux")]
#[test]
fn boot_reclaims_interrupted_update_before_the_same_signed_update_retries() {
    assert_persistent_update_retry(|blobs, digest, mut staged| {
        blobs.reclaim_unreferenced_at_boot().unwrap();
        assert!(matches!(
            blobs.read_immutable(digest, &mut staged),
            Err(nagi_init_package_provider::package_trust::InstalledPackageBlobError::Unavailable)
        ));
    });
}

fn assert_persistent_update_retry(
    before_restore: impl FnOnce(&LinuxInstalledPackagePersistence, &[u8; 32], Vec<u8>),
) {
    let key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted_key = key.verifying_key().to_bytes();
    let previous = signed_package(MANIFEST, &key);
    let peer = signed_package(OTHER_MANIFEST, &key);
    let peer_id = PackageView::parse(&peer).unwrap().manifest().app_id();
    let peer_digest: [u8; 32] = Sha256::digest(&peer).into();
    let update_manifest =
        b"id=org.nagi.fixture\nname=Fixture\nversion=2.0.0\nentry=fixture.elf\nsurfaces=compact\n";
    let update = signed_package_with_executable(update_manifest, b"updated fixture ELF", &key);
    let update_digest = Sha256::digest(&update).into();
    let policy = InstallPolicy {
        developer_mode: false,
        require_signature: true,
    };
    let persistence = TestPackagePersistence::new();
    let before;
    let expected_peer;
    {
        let mut blobs = persistence.open_adapter();
        let mut index = persistence.open_adapter();
        let mut owner = PackageServiceSessionOwner::new(Some(&trusted_key), PackageService::new());
        owner
            .install_with_persistent_storage(&previous, policy, &mut blobs, &mut index)
            .unwrap();
        owner
            .install_with_persistent_storage(&peer, policy, &mut blobs, &mut index)
            .unwrap();
        before = durable_index_snapshot(&persistence, 2);
        expected_peer = before
            .1
            .iter()
            .flatten()
            .find(|record| record.app_id() == peer_id)
            .copied()
            .unwrap();
        assert_eq!(expected_peer.generation(), 2);
        assert_eq!(expected_peer.signed_package_sha256(), &peer_digest);

        // The real installer publishes the immutable blob before replacing
        // the installed-generation index. Stop at that durable boundary.
        blobs.insert_immutable(&update_digest, &update).unwrap();
        let mut staged = vec![0; update.len()];
        blobs.read_immutable(&update_digest, &mut staged).unwrap();
        assert_eq!(staged, update);
        assert_eq!(durable_index_snapshot(&persistence, 2), before);
    }

    let mut blobs = persistence.open_adapter();
    let mut index = persistence.open_adapter();
    before_restore(&blobs, &update_digest, vec![0; update.len()]);
    let mut owner = PackageServiceSessionOwner::restore_from_persistent_storage(
        Some(&trusted_key),
        policy,
        &blobs,
        &index,
    )
    .unwrap();
    assert_eq!(
        owner.read_installed_system_service_package(b"org.nagi.fixture", &blobs),
        Ok(previous.clone())
    );
    assert_eq!(durable_index_snapshot(&persistence, 2), before);

    owner
        .install_with_persistent_storage(&update, policy, &mut blobs, &mut index)
        .expect("retry the same signed update");
    let (_, records) = durable_index_snapshot(&persistence, 2);
    let committed = records
        .into_iter()
        .flatten()
        .find(|record| record.app_id() != peer_id)
        .unwrap();
    assert_eq!(committed.generation(), 3);
    assert!(records.contains(&Some(expected_peer)));
    assert_eq!(committed.signed_package_sha256(), &update_digest);
    drop((owner, blobs, index));

    let blobs = persistence.open_adapter();
    let index = persistence.open_adapter();
    let reopened = PackageServiceSessionOwner::restore_from_persistent_storage(
        Some(&trusted_key),
        policy,
        &blobs,
        &index,
    )
    .expect("restore the committed update after another reopen");
    let installed = reopened
        .read_installed_system_service_package(b"org.nagi.fixture", &blobs)
        .unwrap();
    assert_eq!(installed, update);
    let captured = reopened
        .capture_for_system_service(&installed, b"org.nagi.fixture")
        .unwrap();
    assert_eq!(captured.generation(), 3);
    assert_eq!(
        reopened.read_installed_system_service_package(b"org.nagi.other", &blobs),
        Ok(peer)
    );
    assert!(durable_index_snapshot(&persistence, 2)
        .1
        .contains(&Some(expected_peer)));
    assert_eq!(captured.signed_package_sha256(), &update_digest);
    assert!(reopened
        .lease_for_system_service_dispatch(&captured)
        .is_ok());
    assert_eq!(
        reopened.capture(&previous, b"org.nagi.fixture"),
        Err(PackageServiceSessionOwnerError::InstalledPackageBytesMismatch)
    );
}

/// Names in the store other than its lock and index.
fn stored_body_names(persistence: &TestPackagePersistence) -> Vec<String> {
    let mut names = fs::read_dir(&persistence.path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name != ".package-store.lock" && name != "package-digest-index.v1")
        .collect::<Vec<_>>();
    names.sort();
    names
}

/// Run the store half of a release boot, then require the list shown to
/// consumers, the durable index, and the files on disk to agree exactly.
#[cfg(target_os = "linux")]
fn boot_and_check_inventory<'key>(
    persistence: &TestPackagePersistence,
    trusted_key: &'key [u8; 32],
    expected: &[&[u8]],
) -> PackageServiceSessionOwner<'key> {
    let store = persistence.open_adapter();
    store.initialize_empty_index().unwrap();
    store
        .reclaim_unreferenced_at_boot()
        .expect("an interrupted package operation must not stop the next boot");
    let owner = PackageServiceSessionOwner::restore_from_persistent_storage(
        Some(trusted_key),
        InstallPolicy {
            developer_mode: false,
            require_signature: true,
        },
        &store,
        &store,
    )
    .unwrap();

    let (_, records) = durable_index_snapshot(persistence, expected.len());
    let mut expected_bodies = Vec::new();
    for bytes in expected {
        let manifest = PackageView::parse(bytes).unwrap().manifest();
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        let record = records
            .iter()
            .flatten()
            .find(|record| record.app_id() == manifest.app_id())
            .expect("the durable index lists the package");
        assert_eq!(record.signed_package_sha256(), &digest);
        assert_eq!(
            owner.read_installed_system_service_package(manifest.id(), &store),
            Ok(bytes.to_vec())
        );
        let snapshot = owner
            .capture_for_system_service(bytes, manifest.id())
            .unwrap();
        let lease = owner.lease_for_system_service_dispatch(&snapshot).unwrap();
        let provider = PackageSecurityProvider::new(Some(trusted_key), lease.inventory());
        let mut listed = [InstalledPackage {
            manifest,
            generation: 0,
        }; MAX_SLOTS];
        let count = provider.list_installed(&mut listed).unwrap();
        assert_eq!(count, expected.len());
        assert!(listed[..count]
            .iter()
            .any(|row| { row.manifest == manifest && row.generation == record.generation() }));
        let hex = digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        expected_bodies.push(format!("package-{hex}.xapp"));
    }
    expected_bodies.sort();
    assert_eq!(stored_body_names(persistence), expected_bodies);
    owner
}

/// Leave the files that an installer stopped while publishing `bytes` leaves:
/// either part of the staging file, or the finished file under both names.
#[cfg(target_os = "linux")]
fn interrupt_body_publication(
    persistence: &TestPackagePersistence,
    bytes: &[u8],
    after_link: bool,
) {
    use std::os::unix::fs::PermissionsExt as _;

    // Only the form of the name matters here. Reuse of the same name by a later
    // boot is covered next to the writer, which can be given a fixed name.
    let staging = persistence
        .path
        .join(format!(".package-blob-{}-1.tmp", std::process::id()));
    if after_link {
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        persistence
            .open_adapter()
            .insert_immutable(&digest, bytes)
            .unwrap();
        let hex = digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        fs::hard_link(
            persistence.path.join(format!("package-{hex}.xapp")),
            &staging,
        )
        .unwrap();
    } else {
        fs::write(&staging, &bytes[..bytes.len() / 2]).unwrap();
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn inventory_matches_storage_after_each_interrupted_install_update_and_removal() {
    let key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted_key = key.verifying_key().to_bytes();
    let first = signed_package(MANIFEST, &key);
    let peer = signed_package(OTHER_MANIFEST, &key);
    let update = signed_package_with_executable(
        b"id=org.nagi.fixture\nname=Fixture\nversion=2.0.0\nentry=fixture.elf\nsurfaces=compact\n",
        b"updated fixture ELF",
        &key,
    );
    let app_id = PackageView::parse(&first).unwrap().manifest().app_id();
    let policy = InstallPolicy {
        developer_mode: false,
        require_signature: true,
    };

    for after_link in [false, true] {
        let persistence = TestPackagePersistence::new();
        let boot =
            |expected: &[&[u8]]| boot_and_check_inventory(&persistence, &trusted_key, expected);
        let install = |mut owner: PackageServiceSessionOwner<'_>, bytes: &[u8]| {
            owner
                .install_with_persistent_storage(
                    bytes,
                    policy,
                    &mut persistence.open_adapter(),
                    &mut persistence.open_adapter(),
                )
                .unwrap();
        };

        // First install, including the release boot that fills an empty store.
        drop(boot(&[]));
        interrupt_body_publication(&persistence, &first, after_link);
        install(boot(&[]), &first);
        install(boot(&[&first]), &peer);

        // Update. The old version stays selected until the retry commits.
        drop(boot(&[&first, &peer]));
        interrupt_body_publication(&persistence, &update, after_link);
        install(boot(&[&first, &peer]), &update);

        // Removal, then an interrupted reinstall of the removed version.
        boot(&[&update, &peer])
            .remove_with_digest_index(app_id, &mut persistence.open_adapter())
            .unwrap();
        drop(boot(&[&peer]));
        interrupt_body_publication(&persistence, &update, after_link);
        install(boot(&[&peer]), &update);
        drop(boot(&[&update, &peer]));
    }
}

/// Admit one boot's built-in packages from a System directory.
fn boot_system<'key>(
    key: &'key [u8; 32],
    data: &PackageServiceSessionOwner<'_>,
    system: &std::path::Path,
    names: &'static [&'static str],
) -> Result<(PackageServiceSessionOwner<'key>, SystemPackageStore), PackageServiceSessionOwnerError>
{
    let system = system.to_path_buf();
    PackageServiceSessionOwner::from_system_packages(
        key,
        data,
        names.len(),
        Box::new(move |index| fs::read(system.join(names.get(index)?)).ok()),
    )
}

#[test]
fn each_system_runs_its_own_built_in_packages_across_update_and_rollback() {
    const NAMES: &[&str] = &["fixture.xapp", "other.xapp"];
    const ID: &[u8] = b"org.nagi.fixture";
    let key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted = key.verifying_key().to_bytes();
    let policy = InstallPolicy {
        developer_mode: false,
        require_signature: true,
    };
    let old = signed_package(MANIFEST, &key);
    let new = signed_package_with_executable(MANIFEST, b"changed fixture ELF", &key);
    let other = signed_package(OTHER_MANIFEST, &key);
    let systems = [TestPackagePersistence::new(), TestPackagePersistence::new()];
    for (system, fixture) in systems.iter().zip([&old, &new]) {
        fs::write(system.path.join(NAMES[0]), fixture).unwrap();
        fs::write(system.path.join(NAMES[1]), &other).unwrap();
    }

    // `legacy` is Data on which an earlier System installed its own built-ins.
    for legacy in [false, true] {
        let data = TestPackagePersistence::new();
        data.open_adapter().replace_snapshot(&[]).unwrap();
        let restore = || {
            PackageServiceSessionOwner::restore_from_persistent_storage(
                Some(&trusted),
                policy,
                &data.open_adapter(),
                &data.open_adapter(),
            )
            .unwrap()
        };
        if legacy {
            for package in [&old, &other] {
                restore()
                    .install_with_persistent_storage(
                        package,
                        policy,
                        &mut data.open_adapter(),
                        &mut data.open_adapter(),
                    )
                    .unwrap();
            }
        }
        let count = if legacy { 2 } else { 0 };
        let (before, records) = durable_index_snapshot(&data, count);

        // A, the updated B, back to A, and B again, all on the same Data.
        for (system, expected) in [(0, &old), (1, &new), (0, &old), (1, &new)] {
            let installed = restore();
            let (mut owner, store) =
                boot_system(&trusted, &installed, &systems[system].path, NAMES).unwrap();
            let bytes = owner
                .read_installed_system_service_package(ID, &store)
                .unwrap();
            assert_eq!(&bytes, expected);
            let snapshot = owner.capture_for_system_service(&bytes, ID).unwrap();
            assert!(owner.lease_for_system_service_dispatch(&snapshot).is_ok());
            assert!(records
                .iter()
                .flatten()
                .all(|record| record.generation() < snapshot.generation()));

            // The other version is signed too, but this System did not ship it.
            let foreign = if expected == &old { &new } else { &old };
            assert_eq!(
                owner.capture_for_system_service(foreign, ID),
                Err(PackageServiceSessionOwnerError::InstalledPackageBytesMismatch)
            );

            // Nothing may change the built-in set or copy it to Data.
            let unavailable = Err(PackageServiceSessionOwnerError::Unavailable);
            assert_eq!(
                owner
                    .install_with_persistent_storage(
                        foreign,
                        policy,
                        &mut data.open_adapter(),
                        &mut data.open_adapter(),
                    )
                    .map(|_| ()),
                unavailable
            );
            assert_eq!(
                owner.remove_with_digest_index(snapshot.app_id(), &mut data.open_adapter()),
                unavailable
            );
            assert_eq!(
                owner.restore_digest_index(&data.open_adapter()),
                unavailable
            );
            assert_eq!(
                owner.read_installed_system_service_package(ID, &store),
                Ok(bytes)
            );
            assert_eq!(durable_index_snapshot(&data, count).0, before);
        }

        // The System that wrote the old records still finds its own packages.
        if legacy {
            let owner = restore();
            assert_eq!(
                owner.read_installed_system_service_package(ID, &data.open_adapter()),
                Ok(old.clone())
            );
        }
    }
}

#[test]
fn a_refused_system_leaves_data_as_it_was_and_an_accepted_one_keeps_sets_apart() {
    const NAMES: &[&str] = &["fixture.xapp", "other.xapp"];
    const SAMPLE: &[u8] =
        b"id=org.nagi.sample\nname=Sample\nversion=1.0.0\nentry=sample.elf\nsurfaces=compact\n";
    let key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted = key.verifying_key().to_bytes();
    let policy = InstallPolicy {
        developer_mode: false,
        require_signature: true,
    };
    let old = signed_package(MANIFEST, &key);
    let sample = signed_package(SAMPLE, &key);
    let whole = TestPackagePersistence::new();
    fs::write(whole.path.join(NAMES[0]), &old).unwrap();
    fs::write(
        whole.path.join(NAMES[1]),
        signed_package(OTHER_MANIFEST, &key),
    )
    .unwrap();
    let incomplete = TestPackagePersistence::new();
    fs::write(incomplete.path.join(NAMES[0]), &old).unwrap();

    // The two built-in packages and the sample need three more generations,
    // and u64::MAX is never one of them.
    for (highest, system, refused) in [
        (0, &whole, None),
        (
            0,
            &incomplete,
            Some(PackageServiceSessionOwnerError::PackageBlobUnavailable),
        ),
        (u64::MAX - 4, &whole, None),
        (
            u64::MAX - 3,
            &whole,
            Some(PackageServiceSessionOwnerError::Package(
                PackageError::InvalidGeneration,
            )),
        ),
    ] {
        let data = TestPackagePersistence::new();
        let kept = usize::from(highest > 0);
        if highest > 0 {
            // A copy that an earlier System installed.
            let digest: [u8; 32] = Sha256::digest(&old).into();
            data.open_adapter().insert_immutable(&digest, &old).unwrap();
            let view = PackageView::parse(&old).unwrap();
            let record = InstalledPackageDigestRecord::from_parts(
                view.manifest().app_id(),
                highest,
                digest,
                Sha256::digest(view.executable()).into(),
                old.len() as u32,
                view.executable().len() as u32,
            )
            .unwrap();
            data.open_adapter().replace_snapshot(&[record]).unwrap();
        } else {
            data.open_adapter().replace_snapshot(&[]).unwrap();
        }
        let (index, _) = durable_index_snapshot(&data, kept);
        let bodies = stored_body_names(&data);

        // The order of a boot that installs the development sample.
        let mut installed = PackageServiceSessionOwner::restore_from_persistent_storage(
            Some(&trusted),
            policy,
            &data.open_adapter(),
            &data.open_adapter(),
        )
        .unwrap();
        let admitted = boot_system(&trusted, &installed, &system.path, NAMES);
        if let Some(refused) = refused {
            assert_eq!(admitted.err(), Some(refused), "{highest}");
            assert_eq!(durable_index_snapshot(&data, kept).0, index);
            assert_eq!(stored_body_names(&data), bodies);
            continue;
        }
        let (owner, store) = admitted.unwrap();
        installed
            .install_with_persistent_storage(
                &sample,
                policy,
                &mut data.open_adapter(),
                &mut data.open_adapter(),
            )
            .unwrap();
        let (_, records) = durable_index_snapshot(&data, kept + 1);
        for id in [&b"org.nagi.fixture"[..], b"org.nagi.other"] {
            let bytes = owner
                .read_installed_system_service_package(id, &store)
                .unwrap();
            let snapshot = owner.capture_for_system_service(&bytes, id).unwrap();
            assert!(owner.lease_for_system_service_dispatch(&snapshot).is_ok());
            assert!(records
                .iter()
                .flatten()
                .all(|record| record.generation() < snapshot.generation()));
        }
    }
}

#[test]
fn system_packages_reject_wrong_signatures_duplicates_and_later_changes() {
    const NAMES: &[&str] = &["fixture.xapp", "other.xapp"];
    const ID: &[u8] = b"org.nagi.fixture";
    let key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted = key.verifying_key().to_bytes();
    let empty = PackageServiceSessionOwner::new(None, PackageService::new());
    let good = signed_package(MANIFEST, &key);
    let other = signed_package(OTHER_MANIFEST, &key);
    let system = TestPackagePersistence::new();
    fs::write(system.path.join(NAMES[0]), &good).unwrap();

    // A missing package stops the whole set.
    assert_eq!(
        boot_system(&trusted, &empty, &system.path, NAMES).err(),
        Some(PackageServiceSessionOwnerError::PackageBlobUnavailable)
    );
    let mut altered = other.clone();
    *altered.last_mut().unwrap() ^= 1;
    for (bytes, expected) in [
        (
            signed_package(
                OTHER_MANIFEST,
                &SigningKey::from_bytes(&OTHER_TEST_ONLY_SEED),
            ),
            PackageError::InvalidSignature,
        ),
        (altered, PackageError::InvalidSignature),
        (
            unsigned_package(OTHER_MANIFEST),
            PackageError::SignatureRequired,
        ),
        (good.clone(), PackageError::AlreadyInstalled),
    ] {
        fs::write(system.path.join(NAMES[1]), bytes).unwrap();
        assert_eq!(
            boot_system(&trusted, &empty, &system.path, NAMES).err(),
            Some(PackageServiceSessionOwnerError::Package(expected))
        );
    }

    // Bytes that change after admission are not returned, even when signed.
    fs::write(system.path.join(NAMES[1]), &other).unwrap();
    let (owner, mut store) = boot_system(&trusted, &empty, &system.path, NAMES).unwrap();
    let replacement = signed_package_with_executable(MANIFEST, b"later fixture ELF", &key);
    fs::write(system.path.join(NAMES[0]), &replacement).unwrap();
    assert_eq!(
        owner.read_installed_system_service_package(ID, &store),
        Err(PackageServiceSessionOwnerError::PackageBlobFailed)
    );
    let digest: [u8; 32] = Sha256::digest(&replacement).into();
    assert!(store.insert_immutable(&digest, &replacement).is_err());
    assert_eq!(
        owner.read_installed_system_service_package(b"org.nagi.absent", &store),
        Err(PackageServiceSessionOwnerError::NotInstalled)
    );
}

#[test]
fn persistent_restore_rejects_tampered_blob_and_digest_index() {
    let signing_key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted_key = signing_key.verifying_key().to_bytes();
    let package = signed_package(MANIFEST, &signing_key);
    let policy = InstallPolicy {
        developer_mode: false,
        require_signature: true,
    };

    let blob_store = TestPackagePersistence::new();
    let mut blobs = blob_store.open_adapter();
    let mut index = blob_store.open_adapter();
    let mut owner = PackageServiceSessionOwner::new(Some(&trusted_key), PackageService::new());
    owner
        .install_with_persistent_storage(&package, policy, &mut blobs, &mut index)
        .unwrap();
    let digest = Sha256::digest(&package);
    let blob_name = format!(
        "package-{}.xapp",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    fs::write(blob_store.path.join(blob_name), vec![0; package.len()])
        .expect("tamper content-addressed package blob");
    assert_eq!(
        PackageServiceSessionOwner::restore_from_persistent_storage(
            Some(&trusted_key),
            policy,
            &blobs,
            &index,
        )
        .err(),
        Some(PackageServiceSessionOwnerError::PackageBlobFailed)
    );

    let index_store = TestPackagePersistence::new();
    let mut blobs = index_store.open_adapter();
    let mut index = index_store.open_adapter();
    let mut owner = PackageServiceSessionOwner::new(Some(&trusted_key), PackageService::new());
    owner
        .install_with_persistent_storage(&package, policy, &mut blobs, &mut index)
        .unwrap();
    let index_path = index_store.path.join("package-digest-index.v1");
    let mut index_bytes = fs::read(&index_path).expect("read persisted digest index");
    index_bytes[12] ^= 1;
    fs::write(index_path, index_bytes).expect("tamper digest index");
    assert_eq!(
        PackageServiceSessionOwner::restore_from_persistent_storage(
            Some(&trusted_key),
            policy,
            &blobs,
            &index,
        )
        .err(),
        Some(PackageServiceSessionOwnerError::DigestIndexFailed)
    );
}

#[test]
fn rejected_package_trust_cases_preserve_durable_baseline_and_dispatch() {
    let signing_key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let other_key = SigningKey::from_bytes(&OTHER_TEST_ONLY_SEED);
    let trusted_key = signing_key.verifying_key().to_bytes();
    let policy = InstallPolicy {
        developer_mode: false,
        require_signature: true,
    };
    let baseline_package = signed_package(MANIFEST, &signing_key);
    let persistence = TestPackagePersistence::new();
    let mut blobs = persistence.open_adapter();
    let mut index = persistence.open_adapter();
    let mut owner = PackageServiceSessionOwner::new(Some(&trusted_key), PackageService::new());
    owner
        .install_with_persistent_storage(&baseline_package, policy, &mut blobs, &mut index)
        .expect("install signed baseline through the Linux persistence adapter");
    let baseline = owner
        .capture_for_system_service(&baseline_package, b"org.nagi.fixture")
        .expect("capture durable baseline for system-service dispatch");
    let (baseline_index_bytes, baseline_records) = durable_index_snapshot(&persistence, 1);

    let mut tampered_executable = baseline_package.clone();
    let manifest_length =
        u16::from_le_bytes([tampered_executable[8], tampered_executable[9]]) as usize;
    tampered_executable[24 + manifest_length] ^= 1;
    assert_eq!(
        owner
            .install_with_persistent_storage(&tampered_executable, policy, &mut blobs, &mut index,),
        Err(PackageServiceSessionOwnerError::Package(
            PackageError::InvalidSignature
        ))
    );
    assert_rejected_install_preserves_baseline(
        &owner,
        &persistence,
        &baseline_package,
        baseline,
        &baseline_index_bytes,
        &baseline_records,
    );

    let other_signer_package = signed_package(MANIFEST, &other_key);
    assert_eq!(
        owner.install_with_persistent_storage(
            &other_signer_package,
            policy,
            &mut blobs,
            &mut index,
        ),
        Err(PackageServiceSessionOwnerError::Package(
            PackageError::InvalidSignature
        ))
    );
    assert_rejected_install_preserves_baseline(
        &owner,
        &persistence,
        &baseline_package,
        baseline,
        &baseline_index_bytes,
        &baseline_records,
    );

    let unsigned = unsigned_package(MANIFEST);
    assert_eq!(
        owner.install_with_persistent_storage(&unsigned, policy, &mut blobs, &mut index),
        Err(PackageServiceSessionOwnerError::Package(
            PackageError::SignatureRequired
        ))
    );
    assert_rejected_install_preserves_baseline(
        &owner,
        &persistence,
        &baseline_package,
        baseline,
        &baseline_index_bytes,
        &baseline_records,
    );

    assert_eq!(
        owner.capture_for_system_service(&baseline_package, b"org.nagi.other"),
        Err(PackageServiceSessionOwnerError::IdentityMismatch {
            actual: AppId::from_identifier(b"org.nagi.fixture"),
            expected: AppId::from_identifier(b"org.nagi.other"),
        })
    );
    assert_rejected_install_preserves_baseline(
        &owner,
        &persistence,
        &baseline_package,
        baseline,
        &baseline_index_bytes,
        &baseline_records,
    );
}

#[test]
fn session_owner_strict_install_rejects_unsigned_input_without_inventory_mutation() {
    let signing_key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trusted_key = signing_key.verifying_key().to_bytes();
    let signed = signed_package(MANIFEST, &signing_key);
    let unsigned = unsigned_package(MANIFEST);
    let mut owner = PackageServiceSessionOwner::new(Some(&trusted_key), PackageService::new());

    assert_eq!(
        owner.install(
            &unsigned,
            InstallPolicy {
                developer_mode: true,
                require_signature: true,
            },
        ),
        Err(PackageServiceSessionOwnerError::Package(
            PackageError::SignatureRequired
        ))
    );
    assert_eq!(
        owner.capture(&signed, b"org.nagi.fixture"),
        Err(PackageServiceSessionOwnerError::NotInstalled)
    );
    owner
        .install(
            &signed,
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
        )
        .expect("signed package remains installable after unsigned rejection");
    assert_eq!(
        owner
            .capture(&signed, b"org.nagi.fixture")
            .expect("capture signed install")
            .generation(),
        1
    );
}

#[test]
fn rejects_missing_key_unsigned_unknown_signer_and_tampering() {
    let test_key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let other_key = SigningKey::from_bytes(&OTHER_TEST_ONLY_SEED);
    let valid = signed_package(MANIFEST, &test_key);
    let empty_inventory = PackageService::new();

    assert!(matches!(
        PackageSecurityProvider::new(None, &empty_inventory).inspect(&valid),
        Err(PackageProviderError::TrustUnavailable)
    ));
    assert!(matches!(
        PackageSecurityProvider::new(Some(&test_key.verifying_key().to_bytes()), &empty_inventory)
            .inspect(&unsigned_package(MANIFEST)),
        Err(PackageProviderError::UnsignedPackage)
    ));
    assert!(matches!(
        PackageSecurityProvider::new(
            Some(&other_key.verifying_key().to_bytes()),
            &empty_inventory
        )
        .inspect(&valid),
        Err(PackageProviderError::UntrustedSigner)
    ));

    let mut tampered = valid.clone();
    let manifest_length = u16::from_le_bytes([tampered[8], tampered[9]]) as usize;
    tampered[24 + manifest_length] ^= 1;
    assert!(matches!(
        PackageSecurityProvider::new(Some(&test_key.verifying_key().to_bytes()), &empty_inventory)
            .inspect(&tampered),
        Err(PackageProviderError::UntrustedSigner)
    ));
}

#[test]
fn parses_real_package_bytes_and_rejects_duplicate_or_missing_manifest_fields() {
    let duplicate =
        raw_package(b"id=org.nagi.fixture\nid=second\nname=Fixture\nversion=1\nentry=fixture\n");
    let missing = raw_package(b"id=org.nagi.fixture\nname=Fixture\nentry=fixture\n");
    let service = PackageService::new();
    let key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED)
        .verifying_key()
        .to_bytes();
    let provider = PackageSecurityProvider::new(Some(&key), &service);
    assert!(matches!(
        provider.inspect(&duplicate),
        Err(PackageProviderError::InvalidPackage(
            PackageError::InvalidManifest
        ))
    ));
    assert!(matches!(
        provider.inspect(&missing),
        Err(PackageProviderError::InvalidPackage(
            PackageError::MissingManifestField
        ))
    ));
}

struct CorruptInventory([InstalledPackage; 2]);

impl InstalledPackageInventory for CorruptInventory {
    fn list_inventory(
        &self,
        output: &mut [Option<InstalledPackage>],
    ) -> Result<usize, InventoryReadError> {
        output[0] = Some(self.0[0]);
        output[1] = Some(self.0[1]);
        Ok(2)
    }
}

#[test]
fn refuses_duplicate_inventory_identity() {
    let manifest = PackageManifest::parse(MANIFEST).unwrap();
    let duplicate = InstalledPackage {
        manifest,
        generation: 9,
    };
    let inventory = CorruptInventory([duplicate; 2]);
    let provider = PackageSecurityProvider::new(None, &inventory);
    assert_eq!(
        provider.list_installed(&mut []).unwrap_err(),
        PackageProviderError::InventoryCorrupt
    );
}

#[test]
fn sdk_manifest_must_match_signed_install_fields_before_the_store_changes() {
    use nagi_init_package_provider::package_trust::SdkManifestInstallError as Error;
    use nagi_sdk::app_contract::{
        AppEntrypoint, AppIdentity, AppManifestContract, AppOrigin, AppStateVersion,
        BackgroundServiceDeclaration, CapabilityRequest, DisplayName, EntrypointKind,
        IntentDeclaration, ManifestDiagnostic, ResourceReference, StateCompatibility,
        APP_MANIFEST_SCHEMA_VERSION, EN_US, SDK_CONTRACT_VERSION,
    };

    let key = SigningKey::from_bytes(&TEST_ONLY_RFC8032_SEED);
    let trust = key.verifying_key().to_bytes();
    let package = signed_package(
        b"id=org.nagi.fixture\nname=Fixture\nversion=1.0.0\nentry=fixture.elf\nsurfaces=compact\ngrant=files.search\ngrant=storage.read\n",
        &key,
    );
    let persistence = TestPackagePersistence::new();
    let mut blobs = persistence.open_adapter();
    let mut index = persistence.open_adapter();
    let mut owner = PackageServiceSessionOwner::new(Some(&trust), PackageService::new());
    let policy = InstallPolicy {
        developer_mode: false,
        require_signature: true,
    };
    let sdk = AppManifestContract {
        schema_version: APP_MANIFEST_SCHEMA_VERSION,
        sdk_contract_version: SDK_CONTRACT_VERSION,
        identity: AppIdentity::new("org.nagi.fixture", "1.0.0", AppOrigin::ThirdParty, None)
            .unwrap(),
        display_name: DisplayName {
            en_us: "Unsigned display metadata",
            ja_jp: None,
        },
        supported_locales: &[EN_US],
        icon: None,
        entrypoint: AppEntrypoint {
            kind: EntrypointKind::Native,
            target: "fixture.elf",
        },
        resources: &[],
        intents: &[],
        requested_capabilities: &[
            CapabilityRequest {
                id: "storage.read",
                purpose_key: None,
            },
            CapabilityRequest {
                id: "files.search",
                purpose_key: None,
            },
        ],
        background_services: &[],
        state: StateCompatibility {
            current: AppStateVersion(1),
            minimum_readable: AppStateVersion(1),
        },
    };

    let invalid_services = [BackgroundServiceDeclaration {
        id: "fixture.worker",
        entrypoint: "worker.elf",
        activation: "unspecified",
    }];
    for (candidate, diagnostic) in [
        (
            AppManifestContract {
                entrypoint: AppEntrypoint {
                    target: "../fixture.elf",
                    ..sdk.entrypoint
                },
                ..sdk
            },
            ManifestDiagnostic::InvalidTarget,
        ),
        (
            AppManifestContract {
                state: StateCompatibility {
                    minimum_readable: AppStateVersion(2),
                    ..sdk.state
                },
                ..sdk
            },
            ManifestDiagnostic::UnreadableCurrentVersion,
        ),
        (
            AppManifestContract {
                background_services: &invalid_services,
                ..sdk
            },
            ManifestDiagnostic::InvalidActivation(0),
        ),
    ] {
        assert_eq!(candidate.validate_detailed(), Err(diagnostic));
        assert_eq!(
            owner
                .install_with_sdk_manifest(&package, &candidate, policy, &mut blobs, &mut index)
                .unwrap_err(),
            Error::InvalidManifest(diagnostic)
        );
        assert_eq!(fs::read_dir(&persistence.path).unwrap().count(), 0);
    }

    let different_grants = [
        CapabilityRequest {
            id: "storage.read",
            purpose_key: None,
        },
        CapabilityRequest {
            id: "files.move",
            purpose_key: None,
        },
    ];
    for (candidate, expected) in [
        (
            AppManifestContract {
                identity: AppIdentity::new("org.nagi.other", "1.0.0", AppOrigin::ThirdParty, None)
                    .unwrap(),
                ..sdk
            },
            Error::IdentifierMismatch,
        ),
        (
            AppManifestContract {
                identity: AppIdentity::new(
                    "org.nagi.fixture",
                    "2.0.0",
                    AppOrigin::ThirdParty,
                    None,
                )
                .unwrap(),
                ..sdk
            },
            Error::VersionMismatch,
        ),
        (
            AppManifestContract {
                entrypoint: AppEntrypoint {
                    target: "other.elf",
                    ..sdk.entrypoint
                },
                ..sdk
            },
            Error::EntrypointMismatch,
        ),
        (
            AppManifestContract {
                requested_capabilities: &sdk.requested_capabilities[..1],
                ..sdk
            },
            Error::CapabilitiesMismatch,
        ),
        (
            AppManifestContract {
                requested_capabilities: &different_grants,
                ..sdk
            },
            Error::CapabilitiesMismatch,
        ),
    ] {
        assert_eq!(
            owner
                .install_with_sdk_manifest(&package, &candidate, policy, &mut blobs, &mut index)
                .unwrap_err(),
            expected
        );
        assert_eq!(fs::read_dir(&persistence.path).unwrap().count(), 0);
    }

    owner
        .install_with_sdk_manifest(&package, &sdk, policy, &mut blobs, &mut index)
        .unwrap();
    let installed = owner
        .capture_for_system_service(&package, b"org.nagi.fixture")
        .unwrap();
    assert_eq!(
        installed.manifest_id(),
        sdk.identity.identifier().as_bytes()
    );
    assert_eq!(installed.app_id(), sdk.identity.app_id());
    assert_eq!(
        *installed.signed_package_sha256(),
        <[u8; 32]>::from(Sha256::digest(&package))
    );
    let baseline_files = fs::read_dir(&persistence.path).unwrap().count();
    let (baseline_index, baseline_records) = durable_index_snapshot(&persistence, 1);
    let upgrade = signed_package(
        b"id=org.nagi.fixture\nname=Updated Fixture\nversion=2.0.0\nentry=fixture.elf\nsurfaces=compact\ngrant=files.search\ngrant=storage.read\n",
        &key,
    );
    let upgrade_sdk = AppManifestContract {
        identity: AppIdentity::new("org.nagi.fixture", "2.0.0", AppOrigin::ThirdParty, None)
            .unwrap(),
        state: StateCompatibility {
            current: AppStateVersion(7),
            minimum_readable: AppStateVersion(7),
        },
        ..sdk
    };
    let duplicate_resources = [
        ResourceReference {
            id: "fixture.help",
            uri: "appres://help/index.html",
            media_type: Some("text/html"),
        },
        ResourceReference {
            id: "fixture.help",
            uri: "appres://help/other.html",
            media_type: Some("text/html"),
        },
    ];
    let shown_intent = IntentDeclaration {
        id: "fixture.show-help",
        version: 1,
        payload_type: "fixture.help-reference@1",
        route_id: Some("help"),
    };
    let duplicate_intents = [
        shown_intent,
        IntentDeclaration {
            route_id: Some("other-help"),
            ..shown_intent
        },
    ];
    let duplicate_grants = [sdk.requested_capabilities[0]; 2];
    let missing_service_entrypoint = [BackgroundServiceDeclaration {
        id: "fixture.worker",
        entrypoint: "",
        activation: "on-demand",
    }];
    for (invalid_upgrade, diagnostic) in [
        (
            AppManifestContract {
                intents: &duplicate_intents,
                ..upgrade_sdk
            },
            ManifestDiagnostic::DuplicateIntent(1),
        ),
        (
            AppManifestContract {
                resources: &duplicate_resources,
                ..upgrade_sdk
            },
            ManifestDiagnostic::DuplicateResource(1),
        ),
        (
            AppManifestContract {
                background_services: &missing_service_entrypoint,
                ..upgrade_sdk
            },
            ManifestDiagnostic::InvalidServiceEntrypoint(0),
        ),
        (
            AppManifestContract {
                requested_capabilities: &duplicate_grants,
                ..upgrade_sdk
            },
            ManifestDiagnostic::DuplicateCapability(1),
        ),
        (
            AppManifestContract {
                background_services: &invalid_services,
                ..upgrade_sdk
            },
            ManifestDiagnostic::InvalidActivation(0),
        ),
        (
            AppManifestContract {
                state: StateCompatibility {
                    minimum_readable: AppStateVersion(8),
                    ..upgrade_sdk.state
                },
                ..upgrade_sdk
            },
            ManifestDiagnostic::UnreadableCurrentVersion,
        ),
    ] {
        assert_eq!(invalid_upgrade.validate_detailed(), Err(diagnostic));
        assert_eq!(
            owner
                .install_with_sdk_manifest(
                    &upgrade,
                    &invalid_upgrade,
                    policy,
                    &mut blobs,
                    &mut index
                )
                .unwrap_err(),
            Error::InvalidManifest(diagnostic)
        );
        assert_eq!(
            fs::read_dir(&persistence.path).unwrap().count(),
            baseline_files
        );
        assert_eq!(
            owner
                .read_installed_system_service_package(b"org.nagi.fixture", &blobs)
                .unwrap(),
            package
        );
        assert_rejected_install_preserves_baseline(
            &owner,
            &persistence,
            &package,
            installed,
            &baseline_index,
            &baseline_records,
        );
    }

    let distinct_resources = [
        duplicate_resources[0],
        ResourceReference {
            id: "fixture.other-help",
            ..duplicate_resources[1]
        },
    ];
    let distinct_intents = [
        duplicate_intents[0],
        IntentDeclaration {
            id: "fixture.show-other-help",
            ..duplicate_intents[1]
        },
    ];
    let display_metadata = AppManifestContract {
        resources: &distinct_resources,
        intents: &distinct_intents,
        ..upgrade_sdk
    };
    assert_eq!(display_metadata.validate_detailed(), Ok(()));
    owner
        .install_with_sdk_manifest(&upgrade, &display_metadata, policy, &mut blobs, &mut index)
        .unwrap();
    assert_eq!(display_metadata.resources, &distinct_resources);
    assert_eq!(display_metadata.intents, &distinct_intents);
    drop((owner, blobs, index));

    let store = persistence.open_adapter();
    let reopened = PackageServiceSessionOwner::restore_from_persistent_storage(
        Some(&trust),
        policy,
        &store,
        &store,
    )
    .unwrap();
    let current_bytes = reopened
        .read_installed_system_service_package(b"org.nagi.fixture", &store)
        .unwrap();
    assert_eq!(current_bytes, upgrade);
    let current = reopened
        .capture_for_system_service(&current_bytes, b"org.nagi.fixture")
        .unwrap();
    assert_eq!(current.generation(), installed.generation() + 1);
    reopened
        .lease_for_system_service_dispatch(&current)
        .unwrap();
    let manifest = PackageView::parse(&current_bytes).unwrap().manifest();
    assert_eq!(manifest.name(), b"Updated Fixture");
    assert_eq!(
        manifest.version(),
        upgrade_sdk.identity.version().as_bytes()
    );
    assert_eq!(manifest.entry(), upgrade_sdk.entrypoint.target.as_bytes());
    assert!(manifest
        .grants()
        .eq([&b"files.search"[..], &b"storage.read"[..]]));
}
