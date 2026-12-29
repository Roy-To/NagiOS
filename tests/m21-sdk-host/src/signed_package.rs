use ed25519_dalek::{Signer, SigningKey};
use libnagi::launch::AppManifest;
use nagi_init_package_provider::{
    linux_package_persistence::LinuxInstalledPackagePersistence,
    package_trust::{
        InstalledPackageDigestIndex, PackageServiceSessionOwner, PackageServiceSessionOwnerError,
        SdkManifestInstallError,
    },
};
use nagi_installer::{AppSdkManifestAdapter, InstallerError, ManifestAdapter};
use nagi_package::{
    build_xapp, InstallPolicy, PackageError, PackageView, MAX_PACKAGE_BYTES, SIGNATURE_BYTES,
};
use nagi_sdk::app_contract::{
    AppManifestContract, AppStateVersion, ManifestDiagnostic, StateCompatibility,
};
use std::error::Error;
use std::fs::{DirBuilder, File};
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;

pub(crate) struct VerifiedSample {
    pub executable: Vec<u8>,
    pub declaration: AppManifest,
}

pub(crate) fn install_and_reopen(
    executable: &[u8],
    sdk: &AppManifestContract<'_>,
    store: &Path,
) -> Result<VerifiedSample, Box<dyn Error>> {
    let mut randomness = [0_u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut randomness)?;
    let signer = SigningKey::from_bytes(&randomness);
    let authority = signer.verifying_key().to_bytes();
    let [capability] = sdk.requested_capabilities else {
        return Err("expected one capability in the signed Host sample".into());
    };
    let manifest = format!(
        "id={}\nname={}\nversion={}\nentry={}\nsurfaces=compact\ngrant={}\n",
        sdk.identity.identifier(),
        sdk.display_name.en_us,
        sdk.identity.version(),
        sdk.entrypoint.target,
        capability.id,
    );
    let mut signed = vec![0; MAX_PACKAGE_BYTES];
    let len = build_xapp(
        manifest.as_bytes(),
        executable,
        &[],
        &[],
        &[],
        &[0; SIGNATURE_BYTES],
        &mut signed,
    )
    .map_err(|error| format!("build fixture package: {error:?}"))?;
    signed.truncate(len);
    let body_len = len - SIGNATURE_BYTES;
    let signature = signer.sign(&signed[..body_len]);
    signed[body_len..].copy_from_slice(&signature.to_bytes());

    DirBuilder::new().mode(0o700).create(store)?;
    let open = || -> Result<LinuxInstalledPackagePersistence, Box<dyn Error>> {
        let directory = File::open(store)?;
        let owner = directory.metadata()?.uid();
        LinuxInstalledPackagePersistence::from_trusted_directory(directory, owner)
            .map_err(|error| format!("open fixture package store: {error:?}").into())
    };
    let policy = InstallPolicy {
        developer_mode: false,
        require_signature: true,
    };
    let mut persistence = open()?;
    persistence
        .replace_snapshot(&[])
        .map_err(|error| format!("initialize fixture index: {error:?}"))?;
    let reopen = || {
        PackageServiceSessionOwner::restore_from_persistent_storage(
            Some(&authority),
            policy,
            &persistence,
            &persistence,
        )
        .map_err(|error| format!("restore signed fixture: {error:?}"))
    };
    let identifier = sdk.identity.identifier().as_bytes();
    let mut owner = reopen()?;
    assert_eq!(
        owner.read_installed_system_service_package(identifier, &persistence),
        Err(PackageServiceSessionOwnerError::NotInstalled)
    );

    let mut invalid_manifest = *sdk;
    invalid_manifest.state = StateCompatibility {
        current: AppStateVersion(1),
        minimum_readable: AppStateVersion(2),
    };
    let diagnostic = ManifestDiagnostic::UnreadableCurrentVersion;
    assert_eq!(invalid_manifest.validate_detailed(), Err(diagnostic));
    assert!(matches!(
        AppSdkManifestAdapter.adapt(&invalid_manifest),
        Err(InstallerError::InvalidMetadata(message)) if message == format!("SDK manifest: {diagnostic}")
    ));
    assert!(matches!(
        owner.install_with_sdk_manifest(&signed, &invalid_manifest, policy, &mut open()?, &mut open()?),
        Err(SdkManifestInstallError::InvalidManifest(actual)) if actual == diagnostic
    ));
    assert_eq!(
        reopen()?.read_installed_system_service_package(identifier, &persistence),
        Err(PackageServiceSessionOwnerError::NotInstalled)
    );

    let mut invalid = signed.clone();
    invalid[body_len] ^= 1;
    assert!(matches!(
        owner.install_with_sdk_manifest(&invalid, sdk, policy, &mut open()?, &mut open()?),
        Err(SdkManifestInstallError::Package(
            PackageServiceSessionOwnerError::Package(PackageError::InvalidSignature)
        ))
    ));
    assert!(!owner.is_quarantined());
    assert_eq!(
        reopen()?.read_installed_system_service_package(identifier, &persistence),
        Err(PackageServiceSessionOwnerError::NotInstalled)
    );

    owner
        .install_with_sdk_manifest(&signed, sdk, policy, &mut open()?, &mut open()?)
        .map_err(|error| format!("install signed fixture: {error:?}"))?;
    drop(owner);
    let reopened = reopen()?;
    let bytes = reopened
        .read_installed_system_service_package(identifier, &persistence)
        .map_err(|error| format!("read restored fixture: {error:?}"))?;
    assert_eq!(bytes, signed);
    let snapshot = reopened
        .capture_for_system_service(&bytes, identifier)
        .map_err(|error| format!("capture fixture generation: {error:?}"))?;
    let lease = reopened
        .lease_for_system_service_dispatch(&snapshot)
        .map_err(|error| format!("verify fixture generation: {error:?}"))?;
    assert_eq!(lease.snapshot().app_id(), sdk.identity.app_id());
    let package =
        PackageView::parse(&bytes).map_err(|error| format!("read fixture XAPP: {error:?}"))?;
    assert_eq!(package.executable(), executable);
    let manifest = package.manifest();
    assert_eq!(manifest.id(), identifier);
    assert_eq!(manifest.name(), sdk.display_name.en_us.as_bytes());
    assert_eq!(manifest.version(), sdk.identity.version().as_bytes());
    assert_eq!(manifest.entry(), sdk.entrypoint.target.as_bytes());
    assert!(manifest.grants().eq([capability.id.as_bytes()]));
    let declaration = AppManifest::from_declaration(manifest.id(), manifest.grants())
        .expect("verified installed launch declaration");
    Ok(VerifiedSample {
        executable: package.executable().to_vec(),
        declaration,
    })
}
