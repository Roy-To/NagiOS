//! Read the release boot package store and catalog from the initramfs.
//! The development boot stage supplies them as inherited FDs 3 and 4.

#[cfg(all(linux_task24_owner_co_location, not(nagi_release_build)))]
use nagi_system_service_launch::VerifiedBootReadyPlan;
use nagi_system_service_launch::{
    ArtifactPreflight, ArtifactPreflightRequest, LaunchPortError, VerifiedBootCatalog,
    MAX_SIGNED_BOOT_CATALOG_BYTES,
};
use rustix::fs::{openat2, Mode, OFlags, ResolveFlags};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
#[cfg(not(nagi_release_build))]
use std::os::fd::{FromRawFd, RawFd};

const BOOT_CATALOG_PUBLIC_KEY: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/linux-boot-catalog-public-key"));
#[cfg(nagi_release_build)]
const PRODUCT_KEY: &[u8; 32] = include_bytes!("../../../release/linux-0.1/public/ed25519.raw");
#[cfg(any(nagi_release_build, test))]
const RELEASE_PACKAGE_STORE: &str = "package-store";
#[cfg(any(nagi_release_build, test))]
const RELEASE_CATALOG: &str = "catalog.bin";
#[cfg(not(nagi_release_build))]
const PACKAGE_STORE_FD: RawFd = 3;
#[cfg(not(nagi_release_build))]
const SIGNED_CATALOG_FD: RawFd = 4;
#[cfg(all(linux_task24_owner_co_location, not(nagi_release_build)))]
const SIGNED_READY_PLAN_FD: RawFd = 5;
#[cfg(not(nagi_release_build))]
const F_GETFD: i32 = 1;
#[cfg(not(nagi_release_build))]
const F_SETFD: i32 = 2;
#[cfg(not(nagi_release_build))]
const FD_CLOEXEC: i32 = 1;

#[cfg(not(nagi_release_build))]
unsafe extern "C" {
    fn fcntl(fd: RawFd, command: i32, ...) -> i32;
}

pub(super) struct BootPackageInputs {
    pub(super) directory: File,
    pub(super) catalogs: BootCatalogInputs,
}

pub(super) struct BootCatalogInputs {
    pub(super) catalog: VerifiedBootCatalog,
    #[cfg(all(linux_task24_owner_co_location, not(nagi_release_build)))]
    pub(super) ready_plan: Option<VerifiedBootReadyPlan>,
    #[cfg(target_arch = "x86_64")]
    pub(super) recovery_catalog: nagi_system_service_recovery_contract::VerifiedRecoveryBootCatalog,
}

pub(super) fn boot_catalog_public_key() -> Result<&'static [u8; 32], &'static str> {
    let key = <&[u8; 32]>::try_from(BOOT_CATALOG_PUBLIC_KEY)
        .map_err(|_| "boot_catalog_key_unconfigured")?;
    #[cfg(nagi_release_build)]
    if key != PRODUCT_KEY {
        return Err("boot_catalog_product_anchor_mismatch");
    }
    Ok(key)
}

impl BootPackageInputs {
    #[cfg(nagi_release_build)]
    pub(super) fn open_release() -> Result<Self, &'static str> {
        let key = boot_catalog_public_key()?;
        let root = File::open("/").map_err(|_| "boot_initramfs_root_unavailable")?;
        Self::open_release_at(&root, key)
    }

    #[cfg(any(nagi_release_build, test))]
    pub(super) fn open_release_at(root: &File, key: &[u8; 32]) -> Result<Self, &'static str> {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
        let directory = openat2(
            root,
            RELEASE_PACKAGE_STORE,
            flags | OFlags::DIRECTORY,
            Mode::empty(),
            resolve,
        )
        .map_err(|_| "boot_package_store_path_unavailable")?;
        let catalog = openat2(root, RELEASE_CATALOG, flags, Mode::empty(), resolve)
            .map_err(|_| "boot_catalog_path_unavailable")?;
        let catalogs = verify_catalog(File::from(catalog), key)?;
        if &catalogs.catalog.package_signing_public_key() != key {
            return Err("boot_package_product_anchor_mismatch");
        }
        Ok(Self {
            directory: File::from(directory),
            catalogs,
        })
    }

    #[cfg(not(nagi_release_build))]
    pub(super) fn take_inherited() -> Result<Self, &'static str> {
        let key = boot_catalog_public_key()?;
        let directory = take_boot_descriptor(PACKAGE_STORE_FD);
        let catalog = take_boot_descriptor(SIGNED_CATALOG_FD);
        #[cfg(all(linux_task24_owner_co_location, not(nagi_release_build)))]
        let ready_plan = take_boot_descriptor(SIGNED_READY_PLAN_FD).ok();
        let directory = directory?;
        let catalogs = verify_catalog(catalog?, key)?;
        #[cfg(linux_task24_owner_co_location)]
        let catalogs = BootCatalogInputs {
            ready_plan: ready_plan.and_then(|file| {
                match verify_ready_input(file, &catalogs.catalog) {
                    Ok(plan) => Some(plan),
                    Err(error) => {
                        super::log_pid1_stderr(format_args!(
                            "nagi-init: development READY plan unavailable ({error})"
                        ));
                        None
                    }
                }
            }),
            ..catalogs
        };
        Ok(Self {
            directory,
            catalogs,
        })
    }
}

fn verify_catalog(file: File, key: &[u8; 32]) -> Result<BootCatalogInputs, &'static str> {
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err("boot_catalog_file_unavailable");
    }
    let mut bytes = Vec::new();
    file.take((MAX_SIGNED_BOOT_CATALOG_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "boot_catalog_read_failed")?;
    let catalog =
        VerifiedBootCatalog::verify(&bytes, key).map_err(|_| "boot_catalog_verification_failed")?;
    #[cfg(target_arch = "x86_64")]
    let recovery_catalog =
        nagi_system_service_recovery_contract::VerifiedRecoveryBootCatalog::verify(&bytes)
            .map_err(|_| "boot_recovery_catalog_verification_failed")?;
    Ok(BootCatalogInputs {
        catalog,
        #[cfg(all(linux_task24_owner_co_location, not(nagi_release_build)))]
        ready_plan: None,
        #[cfg(target_arch = "x86_64")]
        recovery_catalog,
    })
}

#[cfg(all(linux_task24_owner_co_location, not(nagi_release_build)))]
fn verify_ready_input(
    plan: File,
    catalog: &VerifiedBootCatalog,
) -> Result<VerifiedBootReadyPlan, &'static str> {
    if !plan.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err("ready_plan_file_unavailable");
    }
    let mut bytes = Vec::new();
    plan.take((MAX_SIGNED_BOOT_CATALOG_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "ready_plan_read_failed")?;
    catalog
        .verify_ready_plan(&bytes)
        .map_err(|_| "ready_plan_verification_failed")
}

/// Inspect the catalog-selected artifact in PID 1 using the same ELF parser
/// used by the package execution path. The returned report is bound to the
/// installed executable by the launcher. C3 executes the installed bytes.
pub(super) struct LinuxBootArtifactPreflight {
    root: File,
}

impl LinuxBootArtifactPreflight {
    pub(super) fn new() -> Result<Self, LaunchPortError> {
        let root = File::open("/").map_err(|_| LaunchPortError::Unavailable)?;
        Ok(Self { root })
    }
}

impl ArtifactPreflight for LinuxBootArtifactPreflight {
    fn inspect(&mut self, request: &ArtifactPreflightRequest) -> Result<String, LaunchPortError> {
        let path = request.artifact_path().trim_start_matches('/');
        let descriptor = openat2(
            &self.root,
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
        )
        .map_err(|_| LaunchPortError::Unavailable)?;
        let mut file = File::from(descriptor);
        if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
            return Err(LaunchPortError::Rejected);
        }
        let mut artifact = vec![0; nagi_package::MAX_PACKAGE_BYTES];
        let mut length = 0;
        while length < artifact.len() {
            let count = file
                .read(&mut artifact[length..])
                .map_err(|_| LaunchPortError::Failed)?;
            if count == 0 {
                break;
            }
            length += count;
        }
        if length == artifact.len() {
            let mut extra = [0; 1];
            if file.read(&mut extra).map_err(|_| LaunchPortError::Failed)? != 0 {
                return Err(LaunchPortError::Rejected);
            }
        }
        artifact.truncate(length);
        super::validate_static_x86_64_elf(&artifact).map_err(|_| LaunchPortError::Rejected)?;
        let artifact_digest = format!("{:x}", Sha256::digest(&artifact));
        if artifact_digest != request.expected_sha256() {
            return Err(LaunchPortError::Rejected);
        }
        let program_header_count =
            super::elf_u16(&artifact, 56).map_err(|_| LaunchPortError::Rejected)?;
        Ok(serde_json::json!({
            "status": "artifact_preflight_passed",
            "schema_version": 1,
            "target": request.target(),
            "artifact_sha256": artifact_digest,
            "elf_type": "ET_EXEC",
            "program_header_count": program_header_count,
            "checks": {
                "regular_file": true,
                "no_symlink_path_components": true,
                "sha256_matches_expected": true,
                "elf64_little_endian": true,
                "x86_64": true,
                "executable_elf": true,
                "no_pt_interp": true,
            },
            "claim_scope": "artifact_preflight_only",
            "not_proven": [
                "signature", "canonical_package_identity", "service_role",
                "user_authentication", "policy_authorization", "installation",
                "runtime_ready"
            ]
        })
        .to_string())
    }
}

#[cfg(not(nagi_release_build))]
fn take_boot_descriptor(fd: RawFd) -> Result<File, &'static str> {
    // Called once at the configured PID 1 entry, before spawning threads or
    // opening other files. The boot exec contract reserves both descriptors.
    let flags = unsafe { fcntl(fd, F_GETFD) };
    if flags < 0 || unsafe { fcntl(fd, F_SETFD, flags | FD_CLOEXEC) } < 0 {
        return Err(if fd == PACKAGE_STORE_FD {
            "package_store_descriptor_unavailable"
        } else {
            "boot_catalog_descriptor_unavailable"
        });
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}
