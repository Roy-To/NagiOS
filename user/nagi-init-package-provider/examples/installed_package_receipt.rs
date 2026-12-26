//! Report local signed package evidence from an isolated Host store snapshot.

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod host {
    use nagi_init_package_provider::{
        linux_package_persistence::LinuxInstalledPackagePersistence,
        package_trust::{OwnedPackageInventorySnapshot, PackageServiceSessionOwner},
    };
    use nagi_package::{InstallPolicy, PackageView};
    use sha2::{Digest, Sha256};
    use std::fs::File;
    use std::io::Read;
    use std::path::Path;

    pub struct Receipt {
        inventory: OwnedPackageInventorySnapshot,
        version: String,
        trusted_key_sha256: [u8; 32],
    }

    impl std::fmt::Display for Receipt {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let inventory = &self.inventory;
            let identifier = String::from_utf8_lossy(inventory.manifest_id());
            let package_digest = hex(inventory.signed_package_sha256());
            let executable_digest = hex(inventory.executable_sha256());
            let key_digest = hex(&self.trusted_key_sha256);
            writeln!(f, "identifier={identifier:?}")?;
            writeln!(f, "version={:?}", self.version)?;
            writeln!(f, "generation={}", inventory.generation())?;
            writeln!(
                f,
                "signed_package_bytes={}",
                inventory.signed_package_bytes_len()
            )?;
            writeln!(f, "signed_package_sha256={package_digest}")?;
            writeln!(f, "executable_bytes={}", inventory.executable_bytes_len())?;
            writeln!(f, "executable_sha256={executable_digest}")?;
            writeln!(f, "trusted_public_key_sha256={key_digest}")
        }
    }

    fn hex(digest: &[u8; 32]) -> String {
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    pub fn report(
        store_path: &Path,
        owner_uid: u32,
        trusted_public_key: &[u8; 32],
        expected_identifier: &str,
    ) -> Result<Receipt, String> {
        let directory = File::open(store_path).map_err(|error| format!("open store: {error}"))?;
        let storage =
            LinuxInstalledPackagePersistence::from_trusted_directory(directory, owner_uid)
                .map_err(|error| format!("open package store: {error:?}"))?;
        let policy = InstallPolicy {
            developer_mode: false,
            require_signature: true,
        };
        let owner = PackageServiceSessionOwner::restore_from_persistent_storage(
            Some(trusted_public_key),
            policy,
            &storage,
            &storage,
        )
        .map_err(|error| format!("restore verified inventory: {error:?}"))?;
        let package = owner
            .read_installed_system_service_package(expected_identifier.as_bytes(), &storage)
            .map_err(|error| format!("read installed package: {error:?}"))?;
        let inventory = owner
            .capture_for_system_service(&package, expected_identifier.as_bytes())
            .map_err(|error| format!("verify installed generation: {error:?}"))?;
        let manifest = PackageView::parse(&package)
            .map_err(|error| format!("parse verified package: {error:?}"))?
            .manifest();
        let version = std::str::from_utf8(manifest.version())
            .map_err(|error| format!("decode package version: {error}"))?
            .to_owned();
        Ok(Receipt {
            inventory,
            version,
            trusted_key_sha256: Sha256::digest(trusted_public_key).into(),
        })
    }

    fn read_public_key(input: impl Read) -> Result<[u8; 32], String> {
        let mut bytes = Vec::with_capacity(33);
        input
            .take(33)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("read public key: {error}"))?;
        bytes
            .try_into()
            .map_err(|_| "public key file must contain exactly 32 bytes".into())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use ed25519_dalek::{Signer, SigningKey};
        use nagi_package::{build_xapp, PackageService, SIGNATURE_BYTES};
        use std::fs;
        use std::os::unix::fs::MetadataExt;
        use std::path::PathBuf;

        struct TestRoot(PathBuf);

        impl TestRoot {
            fn create(path: PathBuf) -> std::io::Result<Self> {
                fs::create_dir(&path)?;
                Ok(Self(path))
            }
        }

        impl Drop for TestRoot {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        fn signed_fixture(key: &SigningKey, version: &str, executable: &[u8]) -> Vec<u8> {
            let manifest = format!(
                "id=org.nagi.receipt-fixture\nname=Receipt fixture\nversion={version}\nentry=fixture.elf\nsurfaces=compact\n"
            );
            let mut out = vec![0; 4096];
            let len = build_xapp(
                manifest.as_bytes(),
                executable,
                b"",
                b"",
                b"",
                &[0; SIGNATURE_BYTES],
                &mut out,
            )
            .unwrap();
            let signed_len = len - SIGNATURE_BYTES;
            let signature = key.sign(&out[..signed_len]).to_bytes();
            out[signed_len..len].copy_from_slice(&signature);
            out.truncate(len);
            out
        }

        #[test]
        fn public_key_file_requires_exactly_one_raw_key() {
            let key = [0x41; 32];
            assert_eq!(read_public_key(&key[..]).unwrap(), key);
            for invalid in [&key[..31], &[0x41; 33][..]] {
                assert_eq!(
                    read_public_key(invalid).unwrap_err(),
                    "public key file must contain exactly 32 bytes"
                );
            }
        }

        #[test]
        fn creating_a_fixture_preserves_an_existing_directory_and_its_contents() {
            let root = TestRoot::create(std::env::temp_dir().join(format!(
                "nagi-receipt-fixture-collision-{}",
                std::process::id()
            )))
            .unwrap();
            let existing = root.0.join("existing");
            fs::create_dir(&existing).unwrap();
            let retained = existing.join("data");
            fs::write(&retained, b"existing fixture data").unwrap();

            match TestRoot::create(existing) {
                Ok(_) => panic!("expected existing directory to block fixture creation"),
                Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists),
            }
            assert_eq!(fs::read(retained).unwrap(), b"existing fixture data");
        }

        #[test]
        fn receipt_reports_the_reopened_generation_and_rejects_missing_authority() {
            let root = TestRoot::create(std::env::temp_dir().join(format!(
                "nagi-signed-receipt-fixture-{}",
                std::process::id()
            )))
            .unwrap();
            let uid = fs::metadata(&root.0).unwrap().uid();
            let storage = || {
                LinuxInstalledPackagePersistence::from_trusted_directory(
                    File::open(&root.0).unwrap(),
                    uid,
                )
                .unwrap()
            };
            let key = SigningKey::from_bytes(&[0x29; 32]);
            let public = key.verifying_key().to_bytes();
            let policy = InstallPolicy {
                developer_mode: false,
                require_signature: true,
            };
            let executable = b"second fixture executable";
            let old = signed_fixture(&key, "1.0.0", b"first fixture executable");
            let new = signed_fixture(&key, "2.0.0", executable);
            let mut owner = PackageServiceSessionOwner::new(Some(&public), PackageService::new());
            owner
                .install_with_persistent_storage(&old, policy, &mut storage(), &mut storage())
                .unwrap();
            let archive = root.0.join("archived");
            fs::create_dir(&archive).unwrap();
            for entry in fs::read_dir(&root.0).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_file() {
                    fs::copy(entry.path(), archive.join(entry.file_name())).unwrap();
                }
            }
            owner
                .install_with_persistent_storage(&new, policy, &mut storage(), &mut storage())
                .unwrap();
            drop(owner);

            let id = "org.nagi.receipt-fixture";
            let archived = report(&archive, uid, &public, id).unwrap();
            assert_eq!(archived.inventory.generation(), 1);
            assert_eq!(archived.version, "1.0.0");
            assert_eq!(
                *archived.inventory.signed_package_sha256(),
                <[u8; 32]>::from(Sha256::digest(&old))
            );
            let archived_index = archive.join("package-digest-index.v1");
            let held_index = archive.join("index-not-yet-copied");
            fs::rename(&archived_index, &held_index).unwrap();
            assert!(report(&archive, uid, &public, id)
                .err()
                .unwrap()
                .starts_with("restore verified inventory:"));
            assert!(!archived_index.try_exists().unwrap());
            fs::rename(&held_index, &archived_index).unwrap();
            assert_eq!(
                report(&archive, uid, &public, id).unwrap().to_string(),
                archived.to_string()
            );

            let receipt = report(&root.0, uid, &public, id).unwrap();
            assert_eq!(receipt.inventory.generation(), 2);
            assert_eq!(receipt.version, "2.0.0");
            assert_eq!(
                *receipt.inventory.signed_package_sha256(),
                <[u8; 32]>::from(Sha256::digest(&new))
            );
            assert_eq!(
                *receipt.inventory.executable_sha256(),
                <[u8; 32]>::from(Sha256::digest(executable))
            );
            let expected = format!(
                concat!(
                    "identifier={:?}\n",
                    "version=\"2.0.0\"\n",
                    "generation=2\n",
                    "signed_package_bytes={}\n",
                    "signed_package_sha256={:x}\n",
                    "executable_bytes={}\n",
                    "executable_sha256={:x}\n",
                    "trusted_public_key_sha256={:x}\n",
                ),
                id,
                new.len(),
                Sha256::digest(&new),
                executable.len(),
                Sha256::digest(executable),
                Sha256::digest(public),
            );
            assert_eq!(receipt.to_string(), expected);
            let other_key = SigningKey::from_bytes(&[0x2a; 32])
                .verifying_key()
                .to_bytes();
            assert!(report(&root.0, uid, &other_key, id).is_err());
            assert!(report(&root.0, uid, &public, "org.nagi.missing-fixture").is_err());

            let current_blob = fs::read_dir(&root.0)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.extension()
                        .is_some_and(|extension| extension == "xapp")
                        && fs::read(path).unwrap() == new
                })
                .expect("find the current package in the isolated snapshot");
            fs::rename(&archived_index, &held_index).unwrap();
            let updated_index = root.0.join("package-digest-index.v1");
            fs::copy(&updated_index, &archived_index).unwrap();
            let copied_index = fs::read(&archived_index).unwrap();
            assert!(report(&archive, uid, &public, id)
                .err()
                .unwrap()
                .starts_with("restore verified inventory:"));
            assert_eq!(fs::read(&archived_index).unwrap(), copied_index);

            fs::copy(
                &current_blob,
                archive.join(current_blob.file_name().unwrap()),
            )
            .unwrap();
            assert_eq!(
                report(&archive, uid, &public, id).unwrap().to_string(),
                expected
            );
            fs::rename(&held_index, &archived_index).unwrap();
            assert_eq!(
                report(&archive, uid, &public, id).unwrap().to_string(),
                archived.to_string()
            );

            let held_blob = root.0.join("pending-copy");
            fs::rename(&current_blob, &held_blob).unwrap();
            assert!(report(&root.0, uid, &public, id).is_err());
            fs::rename(held_blob, current_blob).unwrap();
            assert_eq!(
                report(&root.0, uid, &public, id).unwrap().to_string(),
                expected
            );
        }
    }

    pub fn run() -> Result<(), String> {
        let arguments: Vec<_> = std::env::args_os().skip(1).collect();
        let [store, owner, key, identifier] = arguments.as_slice() else {
            return Err("usage: installed_package_receipt <isolated-store> <owner-uid> <public-key-file> <app-id>".into());
        };
        let owner_uid = owner
            .to_str()
            .and_then(|value| value.parse().ok())
            .ok_or("invalid owner uid")?;
        let identifier = identifier
            .to_str()
            .ok_or("package identifier must be UTF-8")?;
        let key_file = File::open(key).map_err(|error| format!("open public key: {error}"))?;
        let public_key = read_public_key(key_file)?;
        print!(
            "{}",
            report(Path::new(store), owner_uid, &public_key, identifier)?
        );
        Ok(())
    }
}

fn main() {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Err(error) = host::run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        eprintln!("installed_package_receipt requires Linux or macOS");
        std::process::exit(1);
    }
}
