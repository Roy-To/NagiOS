//! Host helper for the scheduled main-branch QEMU boot check.
//!
//! It writes XAPP and boot catalog signing preimages, then checks the signed
//! results with the same verifiers the release PID 1 uses. It never reads a
//! private key; `build_main_image.py` signs with a throwaway key.

use nagi_init_package_provider::{
    linux_package_persistence::LinuxInstalledPackagePersistence,
    package_trust::PackageServiceSessionOwner,
};
use nagi_package::{build_xapp, InstallPolicy, PackageService, PackageView, SIGNATURE_BYTES};
use nagi_system_service_launch::{
    bind_installed_service_package, VerifiedBootCatalog, SYSTEM_SERVICE_TARGET,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::error::Error;
use std::fs::{self, File};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;

/// The release Identity manifest is not tracked in the repository. These are
/// the bytes of the `org.nagi.identity` package published in v0.1.1.
const IDENTITY_MANIFEST: &[u8] =
    b"id=org.nagi.identity\nname=Nagi Identity\nversion=0.1.0\nentry=task24-identity-ready.elf\n";
const FIRST_PARTY_LICENSE: &[u8] = b"Nagi OS first-party component\n";
const IDENTITY_FILE: &str = "task24-identity-ready.elf";
const DEFAULT_IDENTITY_GENERATION: u64 = 2;
const POLICY: InstallPolicy = InstallPolicy {
    developer_mode: false,
    require_signature: true,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn key(path: &str) -> Result<[u8; 32]> {
    let bytes = fs::read(path)?;
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| "public key must be 32 raw bytes".into())
}

/// Write the XAPP bytes that precede the 64-byte signature field.
fn region(manifest: &[u8], elf: &[u8], license: &[u8], output: &str) -> Result<()> {
    if !elf.starts_with(b"\x7fELF") {
        return Err("executable is not an ELF image".into());
    }
    let mut package = vec![0; nagi_package::MAX_PACKAGE_BYTES];
    let length = build_xapp(
        manifest,
        elf,
        &[],
        &[],
        license,
        &[0; SIGNATURE_BYTES],
        &mut package,
    )
    .map_err(|error| format!("cannot build XAPP ({error:?})"))?;
    fs::write(output, &package[..length - SIGNATURE_BYTES])?;
    Ok(())
}

/// Append a detached signature and require the product verifier to accept it.
fn attach(region: &str, signature: &str, public: &str, output: &str) -> Result<()> {
    let mut package = fs::read(region)?;
    let signature = fs::read(signature)?;
    if signature.len() != SIGNATURE_BYTES {
        return Err("signature must be 64 bytes".into());
    }
    package.extend_from_slice(&signature);
    let view = PackageView::parse(&package).map_err(|error| format!("parse ({error:?})"))?;
    if !view.is_signed_by(&key(public)?) {
        return Err("signed XAPP does not verify".into());
    }
    fs::write(output, &package)?;
    Ok(())
}

/// Write the Identity catalog preimage in the shape the release PID 1 accepts.
fn catalog_preimage(identity_elf: &str, public: &str, output: &str, generation: u64) -> Result<()> {
    let identity = fs::read(identity_elf)?;
    let descriptor = json!({
        "schema_version": 1,
        "service_id": "nagi.identity",
        "role": "system_service",
        "package": {"id": "org.nagi.identity", "canonical_entry": IDENTITY_FILE},
        "executable": {
            "artifact_path": format!("/system/{IDENTITY_FILE}"),
            "expected_sha256": format!("{:x}", Sha256::digest(&identity)),
            "target": SYSTEM_SERVICE_TARGET,
        },
        "credentials": {"uid": 1001, "gid": 1002},
        "generation": generation,
        "lifecycle": {"mode": "initial"},
        "endpoint": {
            "transport": "unix_stream",
            "owner": "c3_pidfd_supervisor_generation",
            "handoff": "connected_owned_fd",
            "generation_policy": "unique_per_connection",
            "expected_peer_uid": 1001,
            "expected_peer_gid": 1002,
        }
    });
    let catalog = serde_json::to_vec(&json!({
        "schema_version": 1,
        "package_signing_public_key": key(public)?,
        "descriptor_json": serde_json::to_string_pretty(&descriptor)? + "\n",
        "principal_id": "service:nagi.identity",
        "caller_context_id": "caller_task24_identity",
        "mapping_generation": 1,
    }))?;
    fs::write(output, catalog)?;
    Ok(())
}

/// Verify the signed catalog and install the Identity package it names.
fn store(catalog: &str, identity_xapp: &str, public: &str, output: &str) -> Result<()> {
    let public = key(public)?;
    let catalog = VerifiedBootCatalog::verify(&fs::read(catalog)?, &public)
        .map_err(|error| format!("catalog verification failed ({error:?})"))?;
    let identity = fs::read(identity_xapp)?;
    let output = Path::new(output);
    fs::DirBuilder::new().mode(0o700).create(output)?;
    let owner = File::open(output)?.metadata()?.uid();
    let open = || -> Result<LinuxInstalledPackagePersistence> {
        LinuxInstalledPackagePersistence::from_trusted_directory(File::open(output)?, owner)
            .map_err(|error| format!("package store unavailable ({error:?})").into())
    };
    let (mut blobs, mut index) = (open()?, open()?);
    PackageServiceSessionOwner::new(Some(&public), PackageService::new())
        .install_with_persistent_storage(&identity, POLICY, &mut blobs, &mut index)
        .map_err(|error| format!("Identity install failed ({error:?})"))?;
    let restored = PackageServiceSessionOwner::restore_from_persistent_storage(
        Some(&public),
        POLICY,
        &blobs,
        &index,
    )
    .map_err(|error| format!("package store readback failed ({error:?})"))?;
    bind_installed_service_package(catalog.descriptor(), &identity, &restored)
        .map_err(|error| format!("installed Identity differs from the catalog ({error:?})"))?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["app-region", manifest, elf, out] => region(&fs::read(manifest)?, &fs::read(elf)?, FIRST_PARTY_LICENSE, out),
        ["identity-region", elf, out] => region(IDENTITY_MANIFEST, &fs::read(elf)?, &[], out),
        ["attach", region, signature, public, out] => attach(region, signature, public, out),
        ["catalog-preimage", elf, public, out] => {
            catalog_preimage(elf, public, out, DEFAULT_IDENTITY_GENERATION)
        }
        ["trial-catalog-preimage", elf, public, generation, out] => {
            let generation: u64 = generation.parse()?;
            if generation <= DEFAULT_IDENTITY_GENERATION {
                return Err("trial Identity catalog must be newer than the development baseline".into());
            }
            catalog_preimage(elf, public, out, generation)
        }
        ["store", catalog, xapp, public, out] => store(catalog, xapp, public, out),
        _ => Err("usage: app-region MANIFEST ELF OUT | identity-region ELF OUT | attach REGION SIG PUBLIC OUT | catalog-preimage ELF PUBLIC OUT | trial-catalog-preimage ELF PUBLIC GENERATION OUT | store CATALOG XAPP PUBLIC OUTDIR".into()),
    }
}
