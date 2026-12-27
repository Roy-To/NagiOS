use nagi_package::{
    build_xapp, PackageManifest, PackageView, MAX_MANIFEST_BYTES, MAX_PACKAGE_BYTES,
    SIGNATURE_BYTES,
};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const PRODUCT_LOGIN_ID: &[u8] = b"org.nagi.login";
const PRODUCT_LOGIN_NAME: &[u8] = b"Nagi Login";
const PRODUCT_LOGIN_VERSION: &[u8] = b"0.1.0";
const PRODUCT_LOGIN_ENTRY: &[u8] = b"login.elf";
const SIGNING_PLACEHOLDER_LICENSE: &[u8] = b"Nagi OS first-party component\n";

fn usage() -> ! {
    eprintln!(
        "usage: nagi-login-package-preparer <manifest> <login-elf> <signing-preimage-output>"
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

    let manifest = read_bounded_file(&manifest_path, MAX_MANIFEST_BYTES)
        .expect("read bounded product Login manifest");
    let executable = read_bounded_file(&executable_path, MAX_PACKAGE_BYTES)
        .expect("read bounded product Login ELF");
    let preimage = build_login_signing_preimage(&manifest, &executable)
        .unwrap_or_else(|error| panic!("product Login package rejected: {error}"));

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
        "PASS unsigned Login signing preimage: AppId=org.nagi.login entry=login.elf bytes={}",
        preimage.len()
    );
}

fn build_login_signing_preimage(manifest: &[u8], executable: &[u8]) -> Result<Vec<u8>, String> {
    let parsed_manifest = PackageManifest::parse(manifest)
        .map_err(|error| format!("invalid package manifest: {error:?}"))?;
    if parsed_manifest.id() != PRODUCT_LOGIN_ID {
        return Err("manifest ID is not the selected product Login AppId".into());
    }
    if parsed_manifest.name() != PRODUCT_LOGIN_NAME {
        return Err("manifest name does not match the canonical product Login name".into());
    }
    if parsed_manifest.version() != PRODUCT_LOGIN_VERSION {
        return Err("manifest version does not match the canonical product Login version".into());
    }
    if parsed_manifest.entry() != PRODUCT_LOGIN_ENTRY {
        return Err("manifest entry is not the canonical product Login entry".into());
    }
    if parsed_manifest.grants().next().is_some() || parsed_manifest.supports_surfaces() != 0 {
        return Err("product Login manifest must request no grants or surfaces".into());
    }
    if executable.len() < 4 || &executable[..4] != b"\x7fELF" {
        return Err("product Login executable is not an ELF image".into());
    }

    // Match the canonical nagi-pkg signing layout: its signature length is
    // reserved in the header, but no signing key is present in this tool.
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
    if parsed_package.manifest().id() != PRODUCT_LOGIN_ID
        || parsed_package.manifest().name() != PRODUCT_LOGIN_NAME
        || parsed_package.manifest().version() != PRODUCT_LOGIN_VERSION
        || parsed_package.manifest().entry() != PRODUCT_LOGIN_ENTRY
        || parsed_package.executable() != executable
        || parsed_package.signature() != signature_placeholder
        || parsed_package.is_signed()
    {
        return Err("generated XAPP does not match the unsigned Login signing contract".into());
    }
    let signed_region_length = length
        .checked_sub(SIGNATURE_BYTES)
        .ok_or_else(|| "generated XAPP is shorter than its signature field".to_owned())?;
    Ok(package[..signed_region_length].to_vec())
}

fn read_bounded_file(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    read_bounded(&mut file, limit)
}

fn read_bounded(reader: &mut impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; limit];
    let mut length = 0;
    while length < limit {
        let count = reader.read(&mut bytes[length..])?;
        if count == 0 {
            break;
        }
        length += count;
    }
    if length == limit {
        let mut extra = [0; 1];
        if reader.read(&mut extra)? != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "input exceeds its byte limit",
            ));
        }
    }
    bytes.truncate(length);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{build_login_signing_preimage, read_bounded};
    use nagi_package::{PackageView, SIGNATURE_BYTES};
    use std::io::{Cursor, ErrorKind};

    const PRODUCT_MANIFEST: &[u8] =
        include_bytes!("../../../../../user/nagi-init/manifests/org.nagi.login.manifest");
    const ELF: &[u8] = b"\x7fELFsynthetic login bytes";

    #[test]
    fn bounded_file_reader_accepts_limit_and_rejects_one_extra_byte() {
        let mut exact = Cursor::new(b"abcd");
        assert_eq!(read_bounded(&mut exact, 4).unwrap(), b"abcd");
        let mut oversized = Cursor::new(b"abcde");
        assert_eq!(
            read_bounded(&mut oversized, 4).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }

    #[test]
    fn builds_only_the_canonical_unsigned_product_login_signing_region() {
        let preimage = build_login_signing_preimage(PRODUCT_MANIFEST, ELF).unwrap();
        let mut placeholder_package = preimage.clone();
        placeholder_package.extend_from_slice(&[0; SIGNATURE_BYTES]);
        let package = PackageView::parse(&placeholder_package).unwrap();
        assert_eq!(package.manifest().id(), b"org.nagi.login");
        assert_eq!(package.manifest().entry(), b"login.elf");
        assert_eq!(package.manifest().grants().count(), 0);
        assert_eq!(package.manifest().supports_surfaces(), 0);
        assert_eq!(package.executable(), ELF);
        assert_eq!(package.signature(), &[0; SIGNATURE_BYTES]);
        assert!(!package.is_signed());
    }

    #[test]
    fn rejects_wrong_product_identity_name_version_entry_grants_surfaces_and_non_elf() {
        for (manifest, executable) in [
            (
                b"id=org.nagi.dev.task24-login\nname=Nagi Login\nversion=0.1.0\nentry=login.elf\n".as_slice(),
                ELF,
            ),
            (
                b"id=org.nagi.login\nname=Nagi Login\nversion=0.1.0\nentry=task24-login.elf\n"
                    .as_slice(),
                ELF,
            ),
            (
                b"id=org.nagi.login\nname=Alternate Login\nversion=0.1.0\nentry=login.elf\n"
                    .as_slice(),
                ELF,
            ),
            (
                b"id=org.nagi.login\nname=Nagi Login\nversion=0.2.0\nentry=login.elf\n"
                    .as_slice(),
                ELF,
            ),
            (
                b"id=org.nagi.login\nname=Nagi Login\nversion=0.1.0\nentry=login.elf\ngrant=files.read\n"
                    .as_slice(),
                ELF,
            ),
            (
                b"id=org.nagi.login\nname=Nagi Login\nversion=0.1.0\nentry=login.elf\nsurfaces=compact\n"
                    .as_slice(),
                ELF,
            ),
            (PRODUCT_MANIFEST, b"not an ELF".as_slice()),
        ] {
            assert!(build_login_signing_preimage(manifest, executable).is_err());
        }
    }
}
