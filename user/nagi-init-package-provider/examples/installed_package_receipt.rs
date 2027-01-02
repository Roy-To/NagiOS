//! Report local signed package evidence from an isolated Host store snapshot.

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod host {
    use nagi_init_package_provider::{
        linux_package_persistence::LinuxInstalledPackagePersistence,
        package_trust::{OwnedPackageInventorySnapshot, PackageServiceSessionOwner},
    };
    use nagi_package::{InstallPolicy, PackageService, PackageView, MAX_PACKAGE_BYTES, MAX_SLOTS};
    use sha2::{Digest, Sha256};
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::path::Path;

    pub struct Receipt {
        inventory: OwnedPackageInventorySnapshot,
        version: String,
        trusted_key_sha256: [u8; 32],
        /// A System package has no installed generation outside a boot.
        system_package: bool,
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
            if !self.system_package {
                writeln!(f, "generation={}", inventory.generation())?;
            }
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
        expected_count: Option<usize>,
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
        if let Some(expected_count) = expected_count {
            let lease = owner
                .lease_for_system_service_dispatch(&inventory)
                .map_err(|error| format!("open verified inventory: {error:?}"))?;
            let count = lease
                .inventory()
                .list_inventory(&mut [None; MAX_SLOTS])
                .map_err(|error| format!("read verified inventory: {error:?}"))?;
            if count != expected_count {
                return Err(
                    "installed inventory count differs from the requested package set".into(),
                );
            }
        }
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
            system_package: false,
        })
    }

    /// Verify one package file from a System image the way PID 1 admits it.
    fn report_system_package(
        package: &Path,
        trusted_public_key: &[u8; 32],
        expected_identifier: &str,
    ) -> Result<Receipt, String> {
        let mut bytes = Vec::new();
        File::open(package)
            .map_err(|error| format!("open System package: {error}"))?
            .take(MAX_PACKAGE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("read System package: {error}"))?;
        let admitted = bytes.clone();
        let (owner, _) = PackageServiceSessionOwner::from_system_packages(
            trusted_public_key,
            &PackageServiceSessionOwner::new(None, PackageService::new()),
            1,
            Box::new(move |_| Some(admitted.clone())),
        )
        .map_err(|error| format!("verify System package: {error:?}"))?;
        let inventory = owner
            .capture_for_system_service(&bytes, expected_identifier.as_bytes())
            .map_err(|error| format!("verify System package identity: {error:?}"))?;
        let manifest = PackageView::parse(&bytes)
            .map_err(|error| format!("parse verified package: {error:?}"))?
            .manifest();
        let version = std::str::from_utf8(manifest.version())
            .map_err(|error| format!("decode package version: {error}"))?
            .to_owned();
        Ok(Receipt {
            inventory,
            version,
            trusted_key_sha256: Sha256::digest(trusted_public_key).into(),
            system_package: true,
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

    fn receipt_from_arguments(arguments: &[std::ffi::OsString]) -> Result<Receipt, String> {
        if let [mode, package, key, identifier] = arguments {
            if mode == "--system-package" {
                let identifier = identifier
                    .to_str()
                    .ok_or("package identifier must be UTF-8")?;
                let key = File::open(key).map_err(|error| format!("open public key: {error}"))?;
                return report_system_package(
                    Path::new(package),
                    &read_public_key(key)?,
                    identifier,
                );
            }
        }
        let [store, owner, key, identifier, remainder @ ..] = arguments else {
            return Err("usage: installed_package_receipt <isolated-store> <owner-uid> <public-key-file> <app-id> [expected-count]".into());
        };
        let expected_count = match remainder {
            [] => None,
            [value] => Some(
                value
                    .to_str()
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|count| (1..=MAX_SLOTS).contains(count))
                    .ok_or("invalid expected package count")?,
            ),
            _ => return Err("expected at most one inventory count".into()),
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
        report(
            Path::new(store),
            owner_uid,
            &public_key,
            identifier,
            expected_count,
        )
    }

    fn write_receipt(
        arguments: &[std::ffi::OsString],
        mut output: impl Write,
    ) -> Result<(), String> {
        let receipt = receipt_from_arguments(arguments)?;
        write!(output, "{receipt}")
            .and_then(|()| output.flush())
            .map_err(|error| format!("write receipt: {error}"))
    }

    pub fn run() -> Result<(), String> {
        let arguments: Vec<_> = std::env::args_os().skip(1).collect();
        write_receipt(&arguments, io::stdout().lock())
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

        fn signed_fixture(key: &SigningKey, id: &str, version: &str, executable: &[u8]) -> Vec<u8> {
            let manifest = format!(
                "id={id}\nname=Receipt fixture\nversion={version}\nentry=fixture.elf\nsurfaces=compact\n"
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
        fn public_key_read_is_bounded_and_propagates_io_failure() {
            let mut remaining = [0x41; 64].as_slice();
            assert_eq!(
                read_public_key(&mut remaining).unwrap_err(),
                "public key file must contain exactly 32 bytes"
            );
            assert_eq!(remaining.len(), 31);

            struct FailedRead;
            impl Read for FailedRead {
                fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                    Err(io::Error::other("key fixture read failed"))
                }
            }
            let input = [0x41; 32].as_slice().chain(FailedRead);
            assert_eq!(
                read_public_key(input).unwrap_err(),
                "read public key: key fixture read failed"
            );
        }

        #[test]
        fn receipt_rejects_invalid_arguments_before_opening_the_store() {
            use std::ffi::OsString;
            use std::os::unix::ffi::OsStringExt;

            assert!(receipt_from_arguments(&[])
                .err()
                .unwrap()
                .starts_with("usage: installed_package_receipt"));
            let mut output = Vec::new();
            assert!(write_receipt(&[], &mut output)
                .unwrap_err()
                .starts_with("usage: installed_package_receipt"));
            assert!(output.is_empty());
            let mut arguments = [
                "unused store".into(),
                "invalid uid".into(),
                "unused public key".into(),
                "org.nagi.receipt-fixture".into(),
            ];
            assert_eq!(
                receipt_from_arguments(&arguments).err().as_deref(),
                Some("invalid owner uid")
            );
            arguments[1] = "1000".into();
            arguments[3] = OsString::from_vec(vec![0xff]);
            assert_eq!(
                receipt_from_arguments(&arguments).err().as_deref(),
                Some("package identifier must be UTF-8")
            );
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
        fn receipt_selects_the_requested_app_in_a_multi_package_snapshot() {
            let root = TestRoot::create(std::env::temp_dir().join(format!(
                "nagi-receipt-fixture-multiple-{}",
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
            let key = SigningKey::from_bytes(&[0x32; 32]);
            let public = key.verifying_key().to_bytes();
            let policy = InstallPolicy {
                developer_mode: false,
                require_signature: true,
            };
            let fixtures = [
                ("org.nagi.receipt-first", "1.0.0", &b"first bytes"[..], 1),
                (
                    "org.nagi.receipt-second",
                    "2.0.0",
                    &b"another executable"[..],
                    2,
                ),
            ];
            let mut owner = PackageServiceSessionOwner::new(Some(&public), PackageService::new());
            let packages = fixtures.map(|(id, version, payload, _)| {
                let package = signed_fixture(&key, id, version, payload);
                owner
                    .install_with_persistent_storage(
                        &package,
                        policy,
                        &mut storage(),
                        &mut storage(),
                    )
                    .unwrap();
                package
            });
            drop(owner);

            for ((id, version, payload, generation), package) in fixtures.into_iter().zip(&packages)
            {
                let result = report(&root.0, uid, &public, id, Some(fixtures.len())).unwrap();
                assert_eq!(
                    report(&root.0, uid, &public, id, Some(1)).err().as_deref(),
                    Some("installed inventory count differs from the requested package set")
                );
                assert_eq!(result.version, version);
                assert_eq!(result.inventory.manifest_id(), id.as_bytes());
                assert_eq!(result.inventory.generation(), generation);
                assert_eq!(
                    *result.inventory.signed_package_sha256(),
                    <[u8; 32]>::from(Sha256::digest(package))
                );
                assert_eq!(
                    *result.inventory.executable_sha256(),
                    <[u8; 32]>::from(Sha256::digest(payload))
                );
            }
            let first_id = fixtures[0].0;
            let other_blob = fs::read_dir(&root.0)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.extension().is_some_and(|ext| ext == "xapp")
                        && fs::read(path).unwrap() == packages[1]
                })
                .expect("other application's signed blob");
            let key_path = root.0.join("fixture-public-key");
            fs::write(&key_path, public).unwrap();
            let arguments = [
                root.0.as_os_str().to_owned(),
                uid.to_string().into(),
                key_path.as_os_str().to_owned(),
                first_id.into(),
            ];
            let mut expected = Vec::new();
            write_receipt(&arguments, &mut expected).unwrap();

            let outside_inventory = root.0.join("pending-other-blob");
            fs::rename(&other_blob, &outside_inventory).unwrap();
            let mut output = Vec::new();
            assert!(write_receipt(&arguments, &mut output)
                .unwrap_err()
                .starts_with("restore verified inventory:"));
            assert!(output.is_empty());
            fs::rename(outside_inventory, other_blob).unwrap();
            write_receipt(&arguments, &mut output).unwrap();
            assert_eq!(output, expected);
        }

        #[test]
        fn system_package_receipt_verifies_the_file_and_omits_a_generation() {
            let root =
                std::env::temp_dir().join(format!("nagi-system-receipt-{}", std::process::id()));
            let root = TestRoot::create(root).unwrap();
            let key = SigningKey::from_bytes(&[7; 32]);
            let id = "org.nagi.receipt-fixture";
            let package = signed_fixture(&key, id, "1.2.3", b"system fixture ELF");
            let (file, public) = (root.0.join("fixture.xapp"), root.0.join("public.raw"));
            fs::write(&file, &package).unwrap();
            fs::write(&public, key.verifying_key().to_bytes()).unwrap();
            let arguments = |id: &str| {
                [
                    "--system-package".into(),
                    file.clone().into_os_string(),
                    public.clone().into_os_string(),
                    id.into(),
                ]
            };
            let receipt = receipt_from_arguments(&arguments(id)).unwrap().to_string();
            assert!(receipt.contains(&format!("identifier={id:?}\nversion=\"1.2.3\"\n")));
            let digest: [u8; 32] = Sha256::digest(&package).into();
            assert!(receipt.contains(&format!("signed_package_sha256={}\n", hex(&digest))));
            assert!(!receipt.contains("generation="));

            assert!(receipt_from_arguments(&arguments("org.nagi.other")).is_err());
            fs::write(&public, [1; 32]).unwrap();
            assert!(receipt_from_arguments(&arguments(id)).is_err());
            fs::write(&public, key.verifying_key().to_bytes()).unwrap();
            fs::write(&file, &package[..package.len() - 1]).unwrap();
            assert!(receipt_from_arguments(&arguments(id)).is_err());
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
            let id = "org.nagi.receipt-fixture";
            let executable = b"second fixture executable";
            let old = signed_fixture(&key, id, "1.0.0", b"first fixture executable");
            let new = signed_fixture(&key, id, "2.0.0", executable);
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

            let archived = report(&archive, uid, &public, id, None).unwrap();
            assert_eq!(archived.inventory.generation(), 1);
            assert_eq!(archived.version, "1.0.0");
            assert_eq!(
                *archived.inventory.signed_package_sha256(),
                <[u8; 32]>::from(Sha256::digest(&old))
            );
            let archived_index = archive.join("package-digest-index.v1");
            let held_index = archive.join("index-not-yet-copied");
            fs::rename(&archived_index, &held_index).unwrap();
            assert!(report(&archive, uid, &public, id, None)
                .err()
                .unwrap()
                .starts_with("restore verified inventory:"));
            assert!(!archived_index.try_exists().unwrap());
            fs::rename(&held_index, &archived_index).unwrap();
            assert_eq!(
                report(&archive, uid, &public, id, None)
                    .unwrap()
                    .to_string(),
                archived.to_string()
            );

            let receipt = report(&root.0, uid, &public, id, None).unwrap();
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
            let public_key_path = root.0.join("fixture-public-key");
            let mut arguments = [
                root.0.as_os_str().to_owned(),
                uid.to_string().into(),
                public_key_path.as_os_str().to_owned(),
                id.into(),
            ];
            fs::write(&public_key_path, &public[..31]).unwrap();
            assert_eq!(
                receipt_from_arguments(&arguments).err().as_deref(),
                Some("public key file must contain exactly 32 bytes")
            );
            fs::write(&public_key_path, public).unwrap();
            let unexpected_uid = uid ^ 1;
            arguments[1] = unexpected_uid.to_string().into();
            assert_eq!(
                receipt_from_arguments(&arguments).err().as_deref(),
                Some("open package store: Unavailable")
            );
            arguments[1] = uid.to_string().into();
            assert_eq!(
                receipt_from_arguments(&arguments).unwrap().to_string(),
                expected
            );
            let other_key = SigningKey::from_bytes(&[0x2a; 32])
                .verifying_key()
                .to_bytes();
            fs::write(&public_key_path, other_key).unwrap();
            assert!(receipt_from_arguments(&arguments)
                .err()
                .unwrap()
                .starts_with("restore verified inventory:"));

            fs::write(&public_key_path, public).unwrap();
            arguments[3] = "org.nagi.missing-fixture".into();
            let mut stdout = Vec::new();
            assert!(write_receipt(&arguments, &mut stdout)
                .unwrap_err()
                .starts_with("read installed package:"));
            assert!(stdout.is_empty());
            arguments[3] = id.into();
            write_receipt(&arguments, &mut stdout).unwrap();
            assert_eq!(stdout, expected.as_bytes());

            struct FailingFlush;
            impl Write for FailingFlush {
                fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                    Ok(bytes.len())
                }

                fn flush(&mut self) -> io::Result<()> {
                    Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "closed receipt sink",
                    ))
                }
            }
            assert_eq!(
                write_receipt(&arguments, FailingFlush).unwrap_err(),
                "write receipt: closed receipt sink"
            );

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
            assert!(report(&archive, uid, &public, id, None)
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
                report(&archive, uid, &public, id, None)
                    .unwrap()
                    .to_string(),
                expected
            );
            fs::rename(&held_index, &archived_index).unwrap();
            assert_eq!(
                report(&archive, uid, &public, id, None)
                    .unwrap()
                    .to_string(),
                archived.to_string()
            );

            let held_blob = root.0.join("pending-copy");
            fs::rename(&current_blob, &held_blob).unwrap();
            assert!(report(&root.0, uid, &public, id, None).is_err());
            fs::rename(held_blob, current_blob).unwrap();
            assert_eq!(
                report(&root.0, uid, &public, id, None).unwrap().to_string(),
                expected
            );
        }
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
