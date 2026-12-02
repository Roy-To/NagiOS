use nagi_package::{build_xapp, PackageManifest, PackageView, MAX_PACKAGE_BYTES, SIGNATURE_BYTES};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const PRODUCT_SETTINGS_ID: &[u8] = b"org.nagi.settings";
const PRODUCT_SETTINGS_NAME: &[u8] = b"Nagi Settings";
const PRODUCT_SETTINGS_VERSION: &[u8] = b"0.1.0";
const PRODUCT_SETTINGS_ENTRY: &[u8] = b"nagi-settings.elf";
const SIGNING_PLACEHOLDER_LICENSE: &[u8] = b"Nagi OS first-party component\n";

fn usage() -> ! {
    eprintln!(
        "usage: nagi-settings-package-preparer <manifest> <settings-elf> <signing-preimage-output>"
    );
    std::process::exit(2)
}

fn main() {
    let mut args = env::args_os().skip(1);
    let manifest_path = args.next().map(PathBuf::from).unwrap_or_else(|| usage());
    let executable_path = args.next().map(PathBuf::from).unwrap_or_else(|| usage());
    let output_path = args.next().map(PathBuf::from).unwrap_or_else(|| usage());
    if args.next().is_some() {
        usage();
    }

    let manifest = fs::read(&manifest_path).expect("read product Settings manifest");
    let executable = fs::read(&executable_path).expect("read product Settings ELF");
    let preimage = build_settings_signing_preimage(&manifest, &executable)
        .unwrap_or_else(|error| panic!("product Settings package rejected: {error}"));

    let output = Path::new(&output_path);
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent).expect("create signing-preimage directory");
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .expect("create signing preimage without replacing an existing file");
    file.write_all(&preimage).expect("write signing preimage");
    file.sync_all().expect("sync signing preimage");

    println!(
        "PASS unsigned Settings signing preimage: AppId=org.nagi.settings entry=nagi-settings.elf bytes={}",
        preimage.len()
    );
}

fn build_settings_signing_preimage(manifest: &[u8], executable: &[u8]) -> Result<Vec<u8>, String> {
    let parsed_manifest = PackageManifest::parse(manifest)
        .map_err(|error| format!("invalid package manifest: {error:?}"))?;
    if parsed_manifest.id() != PRODUCT_SETTINGS_ID {
        return Err("manifest ID is not the selected product Settings AppId".into());
    }
    if parsed_manifest.name() != PRODUCT_SETTINGS_NAME {
        return Err("manifest name does not match the canonical product Settings name".into());
    }
    if parsed_manifest.version() != PRODUCT_SETTINGS_VERSION {
        return Err(
            "manifest version does not match the canonical product Settings version".into(),
        );
    }
    if parsed_manifest.entry() != PRODUCT_SETTINGS_ENTRY {
        return Err("manifest entry is not the canonical product Settings entry".into());
    }
    if parsed_manifest.grants().next().is_some() || parsed_manifest.supports_surfaces() != 0 {
        return Err("product Settings manifest must request no grants or surfaces".into());
    }
    if executable.len() < 4 || &executable[..4] != b"\x7fELF" {
        return Err("product Settings executable is not an ELF image".into());
    }
    if executable.len() > MAX_PACKAGE_BYTES {
        return Err(format!(
            "Settings ELF is {} bytes; the complete XAPP package limit is {} bytes, before manifest/header/signature overhead",
            executable.len(),
            MAX_PACKAGE_BYTES
        ));
    }

    // Match nagi-pkg's package layout without selecting a signing key.
    let signature_placeholder = [0; SIGNATURE_BYTES];
    let mut package = vec![0; MAX_PACKAGE_BYTES];
    let length = build_xapp(
        manifest,
        executable,
        b"",
        b"",
        SIGNING_PLACEHOLDER_LICENSE,
        &signature_placeholder,
        &mut package,
    )
    .map_err(|error| format!("cannot build XAPP signing layout: {error:?}"))?;
    let parsed_package = PackageView::parse(&package[..length])
        .map_err(|error| format!("invalid XAPP: {error:?}"))?;
    if parsed_package.manifest().id() != PRODUCT_SETTINGS_ID
        || parsed_package.manifest().name() != PRODUCT_SETTINGS_NAME
        || parsed_package.manifest().version() != PRODUCT_SETTINGS_VERSION
        || parsed_package.manifest().entry() != PRODUCT_SETTINGS_ENTRY
        || parsed_package.manifest().grants().next().is_some()
        || parsed_package.manifest().supports_surfaces() != 0
        || parsed_package.executable() != executable
        || parsed_package.signature() != signature_placeholder
        || parsed_package.is_signed()
    {
        return Err("generated XAPP does not match the unsigned Settings signing contract".into());
    }
    let signed_region_length = length
        .checked_sub(SIGNATURE_BYTES)
        .ok_or_else(|| "generated XAPP is shorter than its signature field".to_owned())?;
    Ok(package[..signed_region_length].to_vec())
}

#[cfg(test)]
mod tests {
    use super::build_settings_signing_preimage;
    use nagi_package::{PackageView, SIGNATURE_BYTES};

    const PRODUCT_MANIFEST: &[u8] = include_bytes!("../../manifests/org.nagi.settings.manifest");
    const ELF: &[u8] = b"\x7fELFsynthetic Settings bytes";

    #[test]
    fn builds_only_the_canonical_unsigned_product_settings_signing_region() {
        let preimage = build_settings_signing_preimage(PRODUCT_MANIFEST, ELF).unwrap();
        let mut placeholder_package = preimage.clone();
        placeholder_package.extend_from_slice(&[0; SIGNATURE_BYTES]);
        let package = PackageView::parse(&placeholder_package).unwrap();
        assert_eq!(package.manifest().id(), b"org.nagi.settings");
        assert_eq!(package.manifest().entry(), b"nagi-settings.elf");
        assert_eq!(package.manifest().grants().count(), 0);
        assert_eq!(package.manifest().supports_surfaces(), 0);
        assert_eq!(package.executable(), ELF);
        assert_eq!(package.signature(), &[0; SIGNATURE_BYTES]);
        assert!(!package.is_signed());
    }

    #[test]
    fn rejects_wrong_identity_name_version_entry_grants_surfaces_and_non_elf() {
        for (manifest, executable) in [
            (
                b"id=org.nagi.files\nname=Nagi Settings\nversion=0.1.0\nentry=nagi-settings.elf\n".as_slice(),
                ELF,
            ),
            (
                b"id=org.nagi.settings\nname=Alternate\nversion=0.1.0\nentry=nagi-settings.elf\n".as_slice(),
                ELF,
            ),
            (
                b"id=org.nagi.settings\nname=Nagi Settings\nversion=0.2.0\nentry=nagi-settings.elf\n".as_slice(),
                ELF,
            ),
            (
                b"id=org.nagi.settings\nname=Nagi Settings\nversion=0.1.0\nentry=settings.elf\n".as_slice(),
                ELF,
            ),
            (
                b"id=org.nagi.settings\nname=Nagi Settings\nversion=0.1.0\nentry=nagi-settings.elf\ngrant=files.read\n".as_slice(),
                ELF,
            ),
            (
                b"id=org.nagi.settings\nname=Nagi Settings\nversion=0.1.0\nentry=nagi-settings.elf\nsurfaces=compact\n".as_slice(),
                ELF,
            ),
            (PRODUCT_MANIFEST, b"not an ELF".as_slice()),
        ] {
            assert!(build_settings_signing_preimage(manifest, executable).is_err());
        }
    }

    #[test]
    fn rejects_an_elf_larger_than_the_xapp_package_limit_before_signing() {
        let mut oversized_elf = vec![0; nagi_package::MAX_PACKAGE_BYTES + 1];
        oversized_elf[..4].copy_from_slice(b"\x7fELF");
        let error = build_settings_signing_preimage(PRODUCT_MANIFEST, &oversized_elf)
            .expect_err("oversized ELF cannot produce signing bytes");
        assert!(error.contains(&format!(
            "complete XAPP package limit is {} bytes",
            nagi_package::MAX_PACKAGE_BYTES
        )));
    }
}
