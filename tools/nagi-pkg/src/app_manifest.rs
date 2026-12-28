use std::fs::File;
use std::io::{Read, Take};
use std::path::Path;

use nagi_sdk::app_contract::{
    AppEntrypoint, AppIdentity, AppManifestContract, AppOrigin, AppStateVersion,
    BackgroundServiceDeclaration, CapabilityRequest, ContractVersion, DisplayName, EntrypointKind,
    IntentDeclaration, ManifestDiagnostic, ResourceReference, StateCompatibility,
    APP_MANIFEST_SCHEMA_VERSION,
};
use nagi_sdk::AppId;
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use std::fmt;

pub const MAX_APP_MANIFEST_BYTES: u64 = 1_048_576;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedManifest {
    pub app_id: AppId,
    pub identifier: String,
    pub version: String,
    pub origin: AppOrigin,
    pub publisher_id: Option<String>,
    pub sdk_contract_version: ContractVersion,
}

pub fn load_manifest(path: &Path) -> Result<ValidatedManifest, String> {
    with_manifest_contract(path, summarize_manifest)
}

pub(super) fn with_manifest_contract<T>(
    path: &Path,
    consume: impl FnOnce(&AppManifestContract<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let file = File::open(path).map_err(|error| format!("manifest cannot be opened: {error}"))?;
    let mut limited: Take<File> = file.take(MAX_APP_MANIFEST_BYTES + 1);
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|error| format!("manifest cannot be read: {error}"))?;
    if bytes.len() as u64 > MAX_APP_MANIFEST_BYTES {
        return Err(format!(
            "manifest exceeds the {MAX_APP_MANIFEST_BYTES} byte limit"
        ));
    }
    let UniqueJsonValue(document) = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "manifest is not valid JSON at line {}, column {}",
            error.line(),
            error.column()
        )
    })?;
    with_manifest_document(&document, consume)
}

struct UniqueJsonValue(Value);

impl<'de> Deserialize<'de> for UniqueJsonValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(UniqueJsonVisitor)
    }
}

struct UniqueJsonVisitor;

impl<'de> Visitor<'de> for UniqueJsonVisitor {
    type Value = UniqueJsonValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value without duplicate object member names")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(Value::Bool(value)))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(Value::Number(value.into())))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(Value::Number(value.into())))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        serde_json::Number::from_f64(value)
            .map(Value::Number)
            .map(UniqueJsonValue)
            .ok_or_else(|| de::Error::custom("JSON number is not finite"))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(Value::String(value.to_owned())))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(Value::String(value)))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(Value::Null))
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::new();
        while let Some(UniqueJsonValue(value)) = sequence.next_element()? {
            values.push(value);
        }
        Ok(UniqueJsonValue(Value::Array(values)))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut object = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if object.contains_key(&key) {
                return Err(de::Error::custom("duplicate JSON object member"));
            }
            let UniqueJsonValue(value) = map.next_value()?;
            object.insert(key, value);
        }
        Ok(UniqueJsonValue(Value::Object(object)))
    }
}

#[cfg(test)]
fn validate_manifest_document(document: &Value) -> Result<ValidatedManifest, String> {
    with_manifest_document(document, summarize_manifest)
}

fn with_manifest_document<T>(
    document: &Value,
    consume: impl FnOnce(&AppManifestContract<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let root = object(document, "manifest")?;
    ensure_fields(
        root,
        "manifest",
        &[
            "schemaVersion",
            "sdkContractVersion",
            "id",
            "version",
            "origin",
            "publisherId",
            "displayName",
            "supportedLocales",
            "icon",
            "entrypoint",
            "resources",
            "intents",
            "requestedCapabilities",
            "backgroundServices",
            "stateCompatibility",
            "extensions",
        ],
        &[
            "schemaVersion",
            "sdkContractVersion",
            "id",
            "version",
            "origin",
            "displayName",
            "supportedLocales",
            "entrypoint",
            "resources",
            "intents",
            "requestedCapabilities",
            "stateCompatibility",
        ],
    )?;

    let schema_version = integer(root, "schemaVersion", "manifest")?;
    if schema_version != APP_MANIFEST_SCHEMA_VERSION as u64 {
        return Err(ManifestDiagnostic::UnsupportedSchema.to_string());
    }
    let version_path = "manifest.sdkContractVersion";
    let version_object = object(
        required(root, "sdkContractVersion", "manifest")?,
        version_path,
    )?;
    ensure_fields(
        version_object,
        version_path,
        &["major", "minor"],
        &["major", "minor"],
    )?;
    let sdk_contract_version = ContractVersion {
        major: bounded_u16(version_object, "major", version_path)?,
        minor: bounded_u16(version_object, "minor", version_path)?,
    };

    let identifier = string(root, "id", "manifest")?;
    let app_version = string(root, "version", "manifest")?;
    let origin = match string(root, "origin", "manifest")? {
        "first-party" => AppOrigin::FirstParty,
        "third-party" => AppOrigin::ThirdParty,
        _ => return Err("manifest.origin must be first-party or third-party".to_owned()),
    };
    let publisher_id = optional_string(root, "publisherId", "manifest")?;
    let identity = AppIdentity::new_detailed(identifier, app_version, origin, publisher_id)
        .map_err(|error| error.to_string())?;

    let display_path = "manifest.displayName";
    let display_object = object(required(root, "displayName", "manifest")?, display_path)?;
    ensure_fields(
        display_object,
        display_path,
        &["en-US", "ja-JP"],
        &["en-US"],
    )?;
    let display_name = DisplayName {
        en_us: string(display_object, "en-US", display_path)?,
        ja_jp: optional_string(display_object, "ja-JP", display_path)?,
    };

    let locales: Vec<&str> = array(root, "supportedLocales", "manifest")?
        .iter()
        .enumerate()
        .map(|(index, value)| {
            value
                .as_str()
                .ok_or_else(|| format!("manifest.supportedLocales[{index}] must be a string"))
        })
        .collect::<Result<_, _>>()?;
    let icon = optional_string(root, "icon", "manifest")?;

    let entrypoint_path = "manifest.entrypoint";
    let entrypoint_object = object(required(root, "entrypoint", "manifest")?, entrypoint_path)?;
    ensure_fields(
        entrypoint_object,
        entrypoint_path,
        &["kind", "target"],
        &["kind", "target"],
    )?;
    let entrypoint = AppEntrypoint {
        kind: match string(entrypoint_object, "kind", entrypoint_path)? {
            "native" => EntrypointKind::Native,
            "portable" => EntrypointKind::Portable,
            _ => return Err("manifest.entrypoint.kind must be native or portable".to_owned()),
        },
        target: string(entrypoint_object, "target", entrypoint_path)?,
    };

    let resources = array(root, "resources", "manifest")?
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let context = format!("manifest.resources[{index}]");
            let resource = object(item, &context)?;
            ensure_fields(
                resource,
                &context,
                &["id", "uri", "mediaType"],
                &["id", "uri"],
            )?;
            Ok(ResourceReference {
                id: string(resource, "id", &context)?,
                uri: string(resource, "uri", &context)?,
                media_type: optional_string(resource, "mediaType", &context)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    let intents = array(root, "intents", "manifest")?
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let context = format!("manifest.intents[{index}]");
            let intent = object(item, &context)?;
            ensure_fields(
                intent,
                &context,
                &["id", "version", "payloadType", "routeId"],
                &["id", "version", "payloadType"],
            )?;
            Ok(IntentDeclaration {
                id: string(intent, "id", &context)?,
                version: bounded_u16(intent, "version", &context)?,
                payload_type: string(intent, "payloadType", &context)?,
                route_id: optional_string(intent, "routeId", &context)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    let requested_capabilities = array(root, "requestedCapabilities", "manifest")?
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let context = format!("manifest.requestedCapabilities[{index}]");
            let request = object(item, &context)?;
            ensure_fields(request, &context, &["id", "purposeKey"], &["id"])?;
            Ok(CapabilityRequest {
                id: string(request, "id", &context)?,
                purpose_key: optional_string(request, "purposeKey", &context)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    let background_services = optional_array(root, "backgroundServices", "manifest")?
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let context = format!("manifest.backgroundServices[{index}]");
            let service = object(item, &context)?;
            ensure_fields(
                service,
                &context,
                &["id", "entrypoint", "activation"],
                &["id", "entrypoint", "activation"],
            )?;
            Ok(BackgroundServiceDeclaration {
                id: string(service, "id", &context)?,
                entrypoint: string(service, "entrypoint", &context)?,
                activation: string(service, "activation", &context)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    let state_path = "manifest.stateCompatibility";
    let state_object = object(
        required(root, "stateCompatibility", "manifest")?,
        state_path,
    )?;
    ensure_fields(
        state_object,
        state_path,
        &["currentVersion", "minimumReadableVersion"],
        &["currentVersion", "minimumReadableVersion"],
    )?;
    let state = StateCompatibility {
        current: AppStateVersion(bounded_u32(state_object, "currentVersion", state_path)?),
        minimum_readable: AppStateVersion(bounded_u32(
            state_object,
            "minimumReadableVersion",
            state_path,
        )?),
    };

    if let Some(extensions) = root.get("extensions") {
        let extensions = object(extensions, "manifest.extensions")?;
        for key in extensions.keys() {
            if !is_namespaced_extension(key) {
                return Err(format!(
                    "manifest.extensions.{} must be namespaced",
                    diagnostic_key(key)
                ));
            }
        }
    }

    let contract = AppManifestContract {
        schema_version: schema_version as u16,
        sdk_contract_version,
        identity,
        display_name,
        supported_locales: &locales,
        icon,
        entrypoint,
        resources: &resources,
        intents: &intents,
        requested_capabilities: &requested_capabilities,
        background_services: &background_services,
        state,
    };
    contract
        .validate_detailed()
        .map_err(|error| error.to_string())?;

    consume(&contract)
}

fn summarize_manifest(contract: &AppManifestContract<'_>) -> Result<ValidatedManifest, String> {
    let identity = contract.identity;
    Ok(ValidatedManifest {
        app_id: identity.app_id(),
        identifier: identity.identifier().to_owned(),
        version: identity.version().to_owned(),
        origin: identity.origin(),
        publisher_id: identity.publisher_id().map(str::to_owned),
        sdk_contract_version: contract.sdk_contract_version,
    })
}

fn object<'a>(value: &'a Value, context: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{context} must be an object"))
}

// Unknown keys come from the document. Only echo short, unambiguous path segments.
fn diagnostic_key(key: &str) -> &str {
    if !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        key
    } else {
        "<key>"
    }
}

fn ensure_fields(
    object: &Map<String, Value>,
    context: &str,
    allowed: &[&str],
    required_fields: &[&str],
) -> Result<(), String> {
    for key in required_fields {
        required(object, key, context)?;
    }
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!(
            "{context}.{} is not recognized",
            diagnostic_key(key)
        ));
    }
    Ok(())
}

fn required<'a>(
    object: &'a Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<&'a Value, String> {
    object
        .get(key)
        .ok_or_else(|| format!("{context}.{key} is required"))
}

fn string<'a>(object: &'a Map<String, Value>, key: &str, context: &str) -> Result<&'a str, String> {
    required(object, key, context)?
        .as_str()
        .ok_or_else(|| format!("{context}.{key} must be a string"))
}

fn optional_string<'a>(
    object: &'a Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Option<&'a str>, String> {
    if object.contains_key(key) {
        string(object, key, context).map(Some)
    } else {
        Ok(None)
    }
}

fn integer(object: &Map<String, Value>, key: &str, context: &str) -> Result<u64, String> {
    required(object, key, context)?
        .as_u64()
        .ok_or_else(|| format!("{context}.{key} must be a non-negative integer"))
}

fn bounded_u16(object: &Map<String, Value>, key: &str, context: &str) -> Result<u16, String> {
    u16::try_from(integer(object, key, context)?)
        .map_err(|_| format!("{context}.{key} must be at most {}", u16::MAX))
}

fn bounded_u32(object: &Map<String, Value>, key: &str, context: &str) -> Result<u32, String> {
    u32::try_from(integer(object, key, context)?)
        .map_err(|_| format!("{context}.{key} must be at most {}", u32::MAX))
}

fn array<'a>(
    object: &'a Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<&'a [Value], String> {
    required(object, key, context)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("{context}.{key} must be an array"))
}

fn optional_array<'a>(
    object: &'a Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<&'a [Value], String> {
    if object.contains_key(key) {
        array(object, key, context)
    } else {
        Ok(&[])
    }
}

fn is_namespaced_extension(value: &str) -> bool {
    let mut parts = value.split('.');
    parts.clone().count() >= 2
        && parts.all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::{load_manifest, validate_manifest_document, MAX_APP_MANIFEST_BYTES};
    use serde_json::{json, Value};
    use std::fs;
    use std::path::PathBuf;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn validated_sdk_json_reaches_the_signed_install_without_a_second_parser() {
        use super::with_manifest_contract;
        use ed25519_dalek::{Signer, SigningKey};
        use nagi_home_search::{
            actions::TypedAction,
            registry::{AppRegistry, PackageRegistryAdapter},
        };
        use nagi_init_package_provider::{
            linux_package_persistence::LinuxInstalledPackagePersistence,
            package_trust::{
                InstallationState, PackageSecurityProvider, PackageServiceSessionOwner,
                PackageServiceSessionOwnerError, SdkManifestInstallError,
            },
        };
        use nagi_package::{
            build_xapp, InstallPolicy, PackageError, PackageService, SIGNATURE_BYTES,
        };
        use std::os::unix::fs::MetadataExt;

        struct TestRoot(PathBuf);
        impl Drop for TestRoot {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let root = TestRoot(temporary_path("signed-sdk-install"));
        fs::create_dir(&root.0).unwrap();
        let store = root.0.join("store");
        fs::create_dir(&store).unwrap();
        let open_store = || {
            let file = fs::File::open(&store).unwrap();
            let uid = file.metadata().unwrap().uid();
            LinuxInstalledPackagePersistence::from_trusted_directory(file, uid).unwrap()
        };
        let mut blobs = open_store();
        let mut index = open_store();
        let key = SigningKey::from_bytes(&[9; 32]);
        let public = key.verifying_key().to_bytes();
        let legacy = b"id=com.nagi.sdk-fixture.notes\nname=Signed Notes\nversion=0.1.0\nentry=notes.napp\nsurfaces=compact\ngrant=storage.read\ngrant=storage.write\n";
        let signed_fixture = |manifest: &[u8], executable: &[u8]| {
            let mut bytes = vec![0; 4096];
            let length = build_xapp(
                manifest,
                executable,
                b"",
                b"",
                b"",
                &[0; SIGNATURE_BYTES],
                &mut bytes,
            )
            .unwrap();
            let signed_length = length - SIGNATURE_BYTES;
            let signature = key.sign(&bytes[..signed_length]).to_bytes();
            bytes[signed_length..length].copy_from_slice(&signature);
            bytes.truncate(length);
            bytes
        };
        let package_bytes = signed_fixture(legacy, b"synthetic Notes executable");
        let package = package_bytes.as_slice();
        let mut owner = PackageServiceSessionOwner::new(Some(&public), PackageService::new());
        let policy = InstallPolicy {
            developer_mode: false,
            require_signature: true,
        };
        let json_path = root.0.join("manifest.json");
        let nested_entry = fixture("notes.json");
        fs::write(&json_path, serde_json::to_vec(&nested_entry).unwrap()).unwrap();
        with_manifest_contract(&json_path, |sdk| {
            assert_eq!(
                owner
                    .install_with_sdk_manifest(package, sdk, policy, &mut blobs, &mut index)
                    .unwrap_err(),
                SdkManifestInstallError::EntrypointMismatch
            );
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read_dir(&store).unwrap().count(), 0);
        let mut valid = nested_entry;
        valid["entrypoint"]["target"] = json!("notes.napp");

        for (pointer, value, expected) in [
            (
                "/id",
                json!("invalid"),
                "id must be a reverse-domain identifier",
            ),
            (
                "/version",
                json!("1.0.0-01"),
                "version must be a semantic version",
            ),
            (
                "/entrypoint/target",
                json!("../notes.napp"),
                "entrypoint.target",
            ),
            (
                "/requestedCapabilities/0/id",
                json!("INVALID"),
                "requestedCapabilities[0].id",
            ),
        ] {
            let mut invalid = valid.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            fs::write(&json_path, serde_json::to_vec(&invalid).unwrap()).unwrap();
            let cli_error = load_manifest(&json_path).unwrap_err();
            assert!(cli_error.contains(expected), "{pointer}: {cli_error}");
            let install_error = with_manifest_contract(&json_path, |_| -> Result<(), String> {
                panic!("malformed SDK JSON reached the installer")
            })
            .unwrap_err();
            assert_eq!(install_error, cli_error, "{pointer}");
            assert_eq!(fs::read_dir(&store).unwrap().count(), 0);
        }

        for (pointer, value, expected) in [
            (
                "/id",
                json!("com.nagi.sdk-fixture.other"),
                SdkManifestInstallError::IdentifierMismatch,
            ),
            (
                "/version",
                json!("0.2.0"),
                SdkManifestInstallError::VersionMismatch,
            ),
            (
                "/requestedCapabilities/1/id",
                json!("files.search"),
                SdkManifestInstallError::CapabilitiesMismatch,
            ),
        ] {
            let mut mismatched = valid.clone();
            *mismatched.pointer_mut(pointer).unwrap() = value;
            fs::write(&json_path, serde_json::to_vec(&mismatched).unwrap()).unwrap();
            load_manifest(&json_path).unwrap();
            with_manifest_contract(&json_path, |sdk| {
                assert_eq!(
                    owner
                        .install_with_sdk_manifest(package, sdk, policy, &mut blobs, &mut index)
                        .unwrap_err(),
                    expected,
                    "{pointer}"
                );
                Ok(())
            })
            .unwrap();
            assert_eq!(fs::read_dir(&store).unwrap().count(), 0);
        }

        fs::write(&json_path, serde_json::to_vec(&valid).unwrap()).unwrap();
        let mut unsigned = [0; 4096];
        let unsigned_length = build_xapp(
            legacy,
            b"synthetic Notes executable",
            b"",
            b"",
            b"",
            &[],
            &mut unsigned,
        )
        .unwrap();
        with_manifest_contract(&json_path, |sdk| {
            assert_eq!(
                owner
                    .install_with_sdk_manifest(
                        &unsigned[..unsigned_length],
                        sdk,
                        InstallPolicy {
                            developer_mode: true,
                            require_signature: false
                        },
                        &mut blobs,
                        &mut index,
                    )
                    .unwrap_err(),
                SdkManifestInstallError::Package(PackageServiceSessionOwnerError::Package(
                    PackageError::SignatureRequired
                ))
            );
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read_dir(&store).unwrap().count(), 0);

        with_manifest_contract(&json_path, |sdk| {
            assert_eq!(sdk.display_name.ja_jp, Some("メモ例"));
            assert_eq!(sdk.intents[0].id, "notes.open-note");
            assert_eq!(sdk.background_services[0].id, "notes.indexer");
            assert_eq!(
                sdk.requested_capabilities[1].purpose_key,
                Some("notes.write_purpose")
            );
            owner
                .install_with_sdk_manifest(package, sdk, policy, &mut blobs, &mut index)
                .unwrap();
            Ok(())
        })
        .unwrap();
        drop(owner);
        drop(blobs);
        drop(index);

        let reopened_store = open_store();
        let mut reopened = PackageServiceSessionOwner::restore_from_persistent_storage(
            Some(&public),
            policy,
            &reopened_store,
            &reopened_store,
        )
        .unwrap();
        let id = b"com.nagi.sdk-fixture.notes";
        let installed_bytes = reopened
            .read_installed_system_service_package(id, &reopened_store)
            .unwrap();
        assert_eq!(installed_bytes, package);
        let installed = reopened
            .capture_for_system_service(&installed_bytes, id)
            .unwrap();
        assert_eq!(installed.manifest_id(), id);
        let lease = reopened
            .lease_for_system_service_dispatch(&installed)
            .unwrap();
        let home = PackageRegistryAdapter::new(lease.inventory());
        let apps = home.list().unwrap();
        let [app] = apps.as_slice() else {
            panic!("expected only the installed fixture in Home");
        };
        assert_eq!(app.app_id, installed.app_id());
        assert_eq!(app.manifest_name_fallback.as_deref(), Some("Signed Notes"));
        assert_eq!(
            app.launch_action,
            TypedAction::LaunchApp {
                app_id: installed.app_id(),
            }
        );
        assert!(!app.availability.is_launchable());
        let provider = PackageSecurityProvider::new(Some(&public), lease.inventory());
        let inspection = provider.inspect(&installed_bytes).unwrap();
        assert_eq!(
            inspection.installation,
            InstallationState::Installed {
                generation: installed.generation(),
            }
        );
        let other_package = signed_fixture(
            b"id=com.nagi.sdk-fixture.other\nname=Other Signed App\nversion=0.1.0\nentry=other.napp\nsurfaces=compact\n",
            b"synthetic uninstalled executable",
        );
        let other = provider.inspect(&other_package).unwrap();
        assert_eq!(other.installation, InstallationState::NotInstalled);
        assert_eq!(
            reopened
                .capture_for_system_service(&other_package, other.verified_package.manifest().id())
                .unwrap_err(),
            PackageServiceSessionOwnerError::NotInstalled
        );
        assert_eq!(home.list().unwrap(), apps);
        let manifest = inspection.verified_package.manifest();
        assert_eq!(manifest.name(), b"Signed Notes");
        assert_eq!(manifest.version(), b"0.1.0");
        assert_eq!(manifest.entry(), b"notes.napp");
        assert!(manifest
            .grants()
            .eq([&b"storage.read"[..], &b"storage.write"[..]]));

        let newer_bytes = signed_fixture(
            b"id=com.nagi.sdk-fixture.notes\nname=Updated Signed Notes\nversion=0.2.0\nentry=notes.napp\nsurfaces=compact\ngrant=storage.read\n",
            b"synthetic updated Notes executable",
        );
        let mut wrong_version = valid.clone();
        wrong_version["version"] = json!("0.3.0");
        let mut old_grants = valid.clone();
        old_grants["version"] = json!("0.2.0");
        for (invalid, failure) in [
            (wrong_version, SdkManifestInstallError::VersionMismatch),
            (old_grants, SdkManifestInstallError::CapabilitiesMismatch),
        ] {
            fs::write(&json_path, serde_json::to_vec(&invalid).unwrap()).unwrap();
            with_manifest_contract(&json_path, |sdk| {
                assert_eq!(
                    reopened
                        .install_with_sdk_manifest(
                            &newer_bytes,
                            sdk,
                            policy,
                            &mut open_store(),
                            &mut open_store(),
                        )
                        .unwrap_err(),
                    failure
                );
                Ok(())
            })
            .unwrap();
            assert_eq!(
                reopened
                    .read_installed_system_service_package(id, &reopened_store)
                    .unwrap(),
                installed_bytes
            );
            let unchanged_lease = reopened
                .lease_for_system_service_dispatch(&installed)
                .unwrap();
            assert_eq!(
                PackageRegistryAdapter::new(unchanged_lease.inventory())
                    .list()
                    .unwrap(),
                apps
            );
        }

        let mut invalid_contract = valid.clone();
        invalid_contract["version"] = json!("0.2.0");
        invalid_contract["stateCompatibility"] = json!({
            "currentVersion": 1,
            "minimumReadableVersion": 2,
        });
        fs::write(&json_path, serde_json::to_vec(&invalid_contract).unwrap()).unwrap();
        let cli_error = super::load_manifest(&json_path).unwrap_err();
        assert_eq!(
            cli_error,
            "manifest.stateCompatibility.minimumReadableVersion must not exceed currentVersion"
        );
        let consumer_error = with_manifest_contract::<()>(&json_path, |_| {
            panic!("a rejected SDK update reached the package installer")
        })
        .unwrap_err();
        assert_eq!(consumer_error, cli_error);
        let unchanged_lease = reopened
            .lease_for_system_service_dispatch(&installed)
            .unwrap();
        assert_eq!(
            PackageRegistryAdapter::new(unchanged_lease.inventory())
                .list()
                .unwrap(),
            apps
        );

        valid["version"] = json!("0.2.0");
        valid["requestedCapabilities"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        fs::write(&json_path, serde_json::to_vec(&valid).unwrap()).unwrap();
        with_manifest_contract(&json_path, |sdk| {
            reopened
                .install_with_sdk_manifest(
                    &newer_bytes,
                    sdk,
                    policy,
                    &mut open_store(),
                    &mut open_store(),
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
        let current_bytes = reopened
            .read_installed_system_service_package(id, &reopened_store)
            .unwrap();
        assert_eq!(current_bytes, newer_bytes);
        let current = reopened
            .capture_for_system_service(&current_bytes, id)
            .unwrap();
        assert_eq!(current.app_id(), installed.app_id());
        assert!(current.generation() > installed.generation());
        assert_eq!(
            reopened.lease_for_system_service_dispatch(&installed).err(),
            Some(PackageServiceSessionOwnerError::StaleGeneration {
                captured: installed.generation(),
                current: current.generation(),
            })
        );
        assert_eq!(
            reopened
                .capture_for_system_service(&installed_bytes, id)
                .unwrap_err(),
            PackageServiceSessionOwnerError::InstalledPackageBytesMismatch
        );
        drop(reopened);
        drop(reopened_store);

        let reopened_after_update = open_store();
        let owner_after_update = PackageServiceSessionOwner::restore_from_persistent_storage(
            Some(&public),
            policy,
            &reopened_after_update,
            &reopened_after_update,
        )
        .unwrap();
        let persisted = owner_after_update
            .read_installed_system_service_package(id, &reopened_after_update)
            .unwrap();
        assert_eq!(persisted, newer_bytes);
        assert_eq!(
            owner_after_update
                .lease_for_system_service_dispatch(&current)
                .err(),
            Some(PackageServiceSessionOwnerError::OwnerMismatch)
        );
        let restored = owner_after_update
            .capture_for_system_service(&persisted, id)
            .unwrap();
        assert_eq!(restored.generation(), current.generation());
        let lease = owner_after_update
            .lease_for_system_service_dispatch(&restored)
            .unwrap();
        let [updated_app] = PackageRegistryAdapter::new(lease.inventory())
            .list()
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(updated_app.app_id, current.app_id());
        assert_eq!(
            updated_app.manifest_name_fallback.as_deref(),
            Some("Updated Signed Notes")
        );
        let updated = PackageSecurityProvider::new(Some(&public), lease.inventory())
            .inspect(&persisted)
            .unwrap();
        assert_eq!(
            updated.installation,
            InstallationState::Installed {
                generation: current.generation(),
            }
        );
        let updated_manifest = updated.verified_package.manifest();
        assert_eq!(updated_manifest.version(), b"0.2.0");
        assert_eq!(updated_manifest.entry(), b"notes.napp");
        assert!(updated_manifest.grants().eq([&b"storage.read"[..]]));
    }

    fn fixture(name: &str) -> Value {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../sdk/rust/fixtures/manifests")
            .join(name);
        serde_json::from_slice(&fs::read(path).expect("manifest fixture"))
            .expect("valid fixture JSON")
    }

    #[test]
    fn first_party_manifest_fixtures_load_through_public_sdk_contract() {
        for name in ["files.json", "notes.json", "search.json", "activity.json"] {
            let manifest = validate_manifest_document(&fixture(name))
                .unwrap_or_else(|error| panic!("{name} should validate: {error}"));
            assert!(manifest.identifier.starts_with("com.nagi.sdk-fixture."));
            assert_eq!(manifest.version, "0.1.0");
            assert_eq!(manifest.sdk_contract_version.major, 1);
            assert_ne!(manifest.app_id.0, 0);
        }
    }

    #[test]
    fn hello_nagi_v1_matches_the_m16_package_and_requests_no_authority() {
        use nagi_package::PackageManifest;
        use nagi_sdk::app_contract::{AppOrigin, SDK_CONTRACT_VERSION};
        use nagi_sdk::{HELLO_APP_ID, HELLO_MANIFEST};

        let document: Value =
            serde_json::from_str(include_str!("../../../samples/hello-nagi/manifest.json"))
                .unwrap();
        let app = validate_manifest_document(&document).unwrap();
        let legacy = PackageManifest::parse(HELLO_MANIFEST).unwrap();
        assert_eq!(app.sdk_contract_version, SDK_CONTRACT_VERSION);
        assert_eq!(app.origin, AppOrigin::ThirdParty);
        assert_eq!(app.identifier.as_bytes(), legacy.id());
        assert_eq!(app.app_id, HELLO_APP_ID);
        assert_eq!(app.app_id, legacy.app_id());
        assert_eq!(app.version.as_bytes(), legacy.version());
        assert_eq!(
            document["displayName"]["en-US"]
                .as_str()
                .unwrap()
                .as_bytes(),
            legacy.name()
        );
        assert_eq!(document["supportedLocales"], json!(["en-US", "ja-JP"]));
        assert_eq!(document["entrypoint"]["kind"], "portable");
        assert_eq!(
            document["entrypoint"]["target"]
                .as_str()
                .unwrap()
                .as_bytes(),
            legacy.entry()
        );
        assert_eq!(document["requestedCapabilities"], json!([]));
        assert_eq!(legacy.grants().count(), 0);
    }

    fn assert_diagnostic(document: &Value, message: &str) {
        assert_eq!(
            validate_manifest_document(document).unwrap_err(),
            format!("manifest.{message}")
        );
    }

    fn complete_manifest() -> Value {
        let mut document = fixture("notes.json");
        document["resources"] = fixture("files.json")["resources"].take();
        document["icon"] = json!("appres://.icon.svg");
        document
    }

    #[test]
    fn sdk_manifest_consumer_receives_identity_display_and_state_fields() {
        use super::with_manifest_document;
        use nagi_sdk::app_contract::{
            AppEntrypoint, AppOrigin, AppStateVersion, DisplayName, EntrypointKind,
            StateCompatibility, APP_MANIFEST_SCHEMA_VERSION, SDK_CONTRACT_VERSION,
        };

        with_manifest_document(&complete_manifest(), |contract| {
            assert_eq!(contract.schema_version, APP_MANIFEST_SCHEMA_VERSION);
            assert_eq!(contract.sdk_contract_version, SDK_CONTRACT_VERSION);
            assert_eq!(contract.identity.identifier(), "com.nagi.sdk-fixture.notes");
            assert_eq!(contract.identity.version(), "0.1.0");
            assert_eq!(contract.identity.origin(), AppOrigin::FirstParty);
            assert_eq!(contract.identity.publisher_id(), Some("com.nagi"));
            assert_eq!(
                contract.display_name,
                DisplayName {
                    en_us: "Notes Fixture",
                    ja_jp: Some("メモ例"),
                }
            );
            assert_eq!(contract.supported_locales, ["en-US", "ja-JP"]);
            assert_eq!(contract.icon, Some("appres://.icon.svg"));
            assert_eq!(
                contract.entrypoint,
                AppEntrypoint {
                    kind: EntrypointKind::Native,
                    target: "bin/notes.napp",
                }
            );
            assert_eq!(
                contract.state,
                StateCompatibility {
                    current: AppStateVersion(2),
                    minimum_readable: AppStateVersion(1),
                }
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn sdk_manifest_consumer_receives_ordered_declarations_and_optional_fields() {
        use super::with_manifest_document;
        use nagi_sdk::app_contract::{
            BackgroundServiceDeclaration, CapabilityRequest, IntentDeclaration, ResourceReference,
        };

        with_manifest_document(&complete_manifest(), |contract| {
            assert_eq!(
                contract.resources,
                [ResourceReference {
                    id: "files.icon",
                    uri: "appres://icons/files.svg",
                    media_type: Some("image/svg+xml"),
                }]
            );
            assert_eq!(
                contract.intents,
                [IntentDeclaration {
                    id: "notes.open-note",
                    version: 1,
                    payload_type: "nagi.note-reference@1",
                    route_id: Some("open-note"),
                }]
            );
            assert_eq!(
                contract.requested_capabilities,
                [
                    CapabilityRequest {
                        id: "storage.read",
                        purpose_key: Some("notes.read_purpose"),
                    },
                    CapabilityRequest {
                        id: "storage.write",
                        purpose_key: Some("notes.write_purpose"),
                    },
                ]
            );
            assert_eq!(
                contract.background_services,
                [BackgroundServiceDeclaration {
                    id: "notes.indexer",
                    entrypoint: "bin/indexer.napp",
                    activation: "deferred",
                }]
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn sdk_manifest_consumer_is_not_called_when_the_cli_rejects_the_input() {
        use super::{summarize_manifest, with_manifest_contract};

        let path = temporary_path("consumer-diagnostics.json");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        for (pointer, value, diagnostic) in [
            (
                "/id",
                json!("invalid"),
                "manifest.id must be a reverse-domain identifier",
            ),
            (
                "/version",
                json!("1.0.0-01"),
                "manifest.version must be a semantic version",
            ),
            (
                "/requestedCapabilities/1/id",
                json!("files"),
                "manifest.requestedCapabilities[1].id must be a namespaced capability ID",
            ),
            (
                "/sdkContractVersion/minor",
                json!(1),
                "manifest.sdkContractVersion must be compatible with host 1.0 (requested 1.1)",
            ),
            (
                "/displayName/ja-JP",
                json!(42),
                "manifest.displayName.ja-JP must be a string",
            ),
            (
                "/backgroundServices/0/activation",
                json!("unspecified"),
                "manifest.backgroundServices[0].activation must be deferred, on-demand or system-event",
            ),
            (
                "/stateCompatibility/minimumReadableVersion",
                json!(3),
                "manifest.stateCompatibility.minimumReadableVersion must not exceed currentVersion",
            ),
        ] {
            let mut document = complete_manifest();
            *document.pointer_mut(pointer).unwrap() = value;
            fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
            let cli_error = load_manifest(&path).unwrap_err();
            let consumer_error = with_manifest_contract::<()>(&path, |_| {
                panic!("a rejected SDK manifest reached the consumer")
            })
            .unwrap_err();
            assert_eq!(cli_error, diagnostic);
            assert_eq!(consumer_error, cli_error);
        }
        fs::write(&path, serde_json::to_vec(&complete_manifest()).unwrap()).unwrap();
        let expected = load_manifest(&path).unwrap();
        let accepted = with_manifest_contract(&path, summarize_manifest).unwrap();
        assert_eq!(accepted, expected);
        fs::remove_file(path).unwrap();
    }

    fn check(pointer: &str, value: Value, message: &str) {
        let mut document = complete_manifest();
        *document.pointer_mut(pointer).unwrap() = value;
        assert_diagnostic(&document, message);
    }

    #[test]
    fn identity_and_contract_versions_report_the_failed_rule() {
        let mut document = complete_manifest();
        validate_manifest_document(&document).unwrap();
        document.as_object_mut().unwrap().remove("publisherId");
        assert_diagnostic(&document, "publisherId is required for first-party apps");
        check("/schemaVersion", json!(65537), "schemaVersion must be 1");
        check(
            "/sdkContractVersion/major",
            json!(2),
            "sdkContractVersion must be compatible with host 1.0 (requested 2.0)",
        );
        check(
            "/sdkContractVersion/minor",
            json!(1),
            "sdkContractVersion must be compatible with host 1.0 (requested 1.1)",
        );
        check(
            "/id",
            json!("invalid"),
            "id must be a reverse-domain identifier",
        );
        check(
            "/version",
            json!("1.0.0-01"),
            "version must be a semantic version",
        );
        check(
            "/origin",
            json!("unknown"),
            "origin must be first-party or third-party",
        );
        check(
            "/publisherId",
            json!("invalid"),
            "publisherId must be a reverse-domain identifier",
        );
    }

    #[test]
    fn app_version_core_uses_the_installer_range() {
        for (maximum, overflow) in [
            ("18446744073709551615.0.0", "18446744073709551616.0.0"),
            ("0.18446744073709551615.0", "0.18446744073709551616.0"),
            ("0.0.18446744073709551615", "0.0.18446744073709551616"),
        ] {
            let mut document = complete_manifest();
            document["version"] = json!(maximum);
            assert_eq!(
                validate_manifest_document(&document).unwrap().version,
                maximum
            );
            check(
                "/version",
                json!(overflow),
                "version must be a semantic version",
            );
        }
    }

    #[test]
    fn locale_errors_distinguish_blank_missing_and_duplicate_values() {
        check(
            "/displayName/en-US",
            json!(" "),
            "displayName.en-US must not be blank",
        );
        check(
            "/displayName/ja-JP",
            json!(""),
            "displayName.ja-JP must not be blank",
        );
        check(
            "/displayName",
            json!({"en-US": "Example"}),
            "displayName.ja-JP is required when supportedLocales includes ja-JP",
        );
        check(
            "/supportedLocales",
            json!([]),
            "supportedLocales must include en-US",
        );
        check(
            "/supportedLocales",
            json!(["en-US"]),
            "supportedLocales must include ja-JP when displayName.ja-JP is present",
        );
        check(
            "/supportedLocales",
            json!(["en-US", "JA-jp"]),
            "supportedLocales[1] must be a valid locale tag",
        );
        check(
            "/supportedLocales",
            json!(["EN-us", "ja-JP"]),
            "supportedLocales[0] must be a valid locale tag",
        );
        check(
            "/supportedLocales",
            json!(["en-US", "ja-JP", "EN-us"]),
            "supportedLocales[2] must be a valid locale tag",
        );
        check(
            "/supportedLocales",
            json!(["en-US", "ja-JP", "en-US"]),
            "supportedLocales[2] must be unique",
        );
    }

    #[test]
    fn package_paths_and_state_versions_report_the_failed_rule() {
        check(
            "/icon",
            json!("icons/example.svg"),
            "icon must be an appres:// resource URI",
        );
        check(
            "/entrypoint/kind",
            json!("other"),
            "entrypoint.kind must be native or portable",
        );
        for target in [
            "../outside.napp",
            "bin/a b.napp",
            "bin/日本語.napp",
            "bin//notes.napp",
        ] {
            check(
                "/entrypoint/target",
                json!(target),
                "entrypoint.target must be a package-relative path",
            );
        }
        check(
            "/stateCompatibility/currentVersion",
            json!(0),
            "stateCompatibility.currentVersion must be at least 1",
        );
        check(
            "/stateCompatibility/minimumReadableVersion",
            json!(0),
            "stateCompatibility.minimumReadableVersion must be at least 1",
        );
        check(
            "/stateCompatibility/minimumReadableVersion",
            json!(3),
            "stateCompatibility.minimumReadableVersion must not exceed currentVersion",
        );
        check(
            "/extensions",
            json!({"vendor": true}),
            "extensions.vendor must be namespaced",
        );
    }

    #[test]
    fn declaration_errors_identify_the_item_and_member() {
        check(
            "/intents/0/id",
            json!("Bad"),
            "intents[0].id must be a valid symbol",
        );
        check(
            "/intents/0/version",
            json!(0),
            "intents[0].version must be at least 1",
        );
        check(
            "/intents/0/payloadType",
            json!("note"),
            "intents[0].payloadType must have the form symbol@version",
        );
        check(
            "/intents/0/routeId",
            json!("../hidden"),
            "intents[0].routeId must be a valid symbol",
        );
        check(
            "/requestedCapabilities/1/id",
            json!("files"),
            "requestedCapabilities[1].id must be a namespaced capability ID",
        );
        check(
            "/requestedCapabilities/0/purposeKey",
            json!("?"),
            "requestedCapabilities[0].purposeKey must be a valid symbol",
        );
        check(
            "/resources/0/id",
            json!("Bad"),
            "resources[0].id must be a valid symbol",
        );
        for uri in [
            "appres://.",
            "appres://..",
            "appres://./icon.svg",
            "appres://../icon.svg",
            "appres://icons/../private.svg",
            "appres://icons/a b.svg",
            "appres://icons/a\u{0000}b.svg",
            "appres://icons/日本語.svg",
            "appres://icons//notes.svg",
        ] {
            check(
                "/resources/0/uri",
                json!(uri),
                "resources[0].uri must be an appres:// resource URI",
            );
        }
        check(
            "/resources/0/mediaType",
            json!("Image/PNG"),
            "resources[0].mediaType must be a canonical media type",
        );
        check(
            "/backgroundServices/0/id",
            json!("Bad"),
            "backgroundServices[0].id must be a valid symbol",
        );
        check(
            "/backgroundServices/0/entrypoint",
            json!("../index"),
            "backgroundServices[0].entrypoint must be a package-relative path",
        );
        check(
            "/backgroundServices/0/activation",
            json!("elevated"),
            "backgroundServices[0].activation must be deferred, on-demand or system-event",
        );
    }

    #[test]
    fn duplicate_declarations_point_to_the_later_item() {
        for field in [
            "intents",
            "requestedCapabilities",
            "resources",
            "backgroundServices",
        ] {
            let mut document = complete_manifest();
            let items = document[field].as_array_mut().unwrap();
            items.push(items[0].clone());
            let index = items.len() - 1;
            assert_diagnostic(&document, &format!("{field}[{index}].id must be unique"));
        }
    }

    #[test]
    fn structural_errors_report_the_full_path_and_numeric_limits() {
        for (pointer, value, message) in [
            (
                "/sdkContractVersion",
                json!({ "major": 1 }),
                "sdkContractVersion.minor is required",
            ),
            ("/entrypoint", json!([]), "entrypoint must be an object"),
            (
                "/backgroundServices",
                json!(null),
                "backgroundServices must be an array",
            ),
            (
                "/supportedLocales/1",
                json!(42),
                "supportedLocales[1] must be a string",
            ),
            (
                "/intents/0/routeId",
                json!(null),
                "intents[0].routeId must be a string",
            ),
            (
                "/intents/0/version",
                json!(-1),
                "intents[0].version must be a non-negative integer",
            ),
            (
                "/sdkContractVersion/minor",
                json!(65536),
                "sdkContractVersion.minor must be at most 65535",
            ),
            (
                "/stateCompatibility/currentVersion",
                json!(4294967296_u64),
                "stateCompatibility.currentVersion must be at most 4294967295",
            ),
        ] {
            check(pointer, value, message);
        }
    }

    #[test]
    fn unknown_keys_cannot_inject_paths_or_extra_diagnostic_lines() {
        let mut document = fixture("notes.json");
        document["unscopedVendorData"] = json!(true);
        assert_diagnostic(&document, "unscopedVendorData is not recognized");
        for key in ["field\nother", "a..b", "path/item", &"x".repeat(129)] {
            let mut document = fixture("notes.json");
            document["intents"][0][key] = json!(true);
            assert_diagnostic(&document, "intents[0].<key> is not recognized");
            let mut document = fixture("notes.json");
            document["extensions"][key] = json!(true);
            assert_diagnostic(&document, "extensions.<key> must be namespaced");
        }
    }

    #[test]
    fn future_background_services_are_optional_metadata() {
        let mut document = fixture("search.json");
        document
            .as_object_mut()
            .unwrap()
            .remove("backgroundServices");
        assert!(validate_manifest_document(&document).is_ok());
    }

    #[test]
    fn size_limit_is_a_bounded_manifest_contract() {
        assert_eq!(MAX_APP_MANIFEST_BYTES, 1_048_576);
        let path = temporary_path("exact.json");
        let mut bytes = serde_json::to_vec(&fixture("notes.json")).unwrap();
        bytes.resize(MAX_APP_MANIFEST_BYTES as usize, b' ');
        fs::write(&path, bytes).unwrap();
        let manifest = load_manifest(&path);
        fs::remove_file(path).unwrap();
        assert_eq!(manifest.unwrap().identifier, "com.nagi.sdk-fixture.notes");
    }

    #[test]
    fn loader_rejects_malformed_json_and_oversized_input() {
        let malformed_path = temporary_path("malformed.json");
        fs::write(&malformed_path, b"{").unwrap();
        assert_eq!(
            load_manifest(&malformed_path).unwrap_err(),
            "manifest is not valid JSON at line 1, column 1"
        );
        fs::remove_file(&malformed_path).unwrap();

        let oversized_path = temporary_path("oversized.json");
        fs::write(
            &oversized_path,
            vec![b' '; MAX_APP_MANIFEST_BYTES as usize + 1],
        )
        .unwrap();
        assert_eq!(
            load_manifest(&oversized_path).unwrap_err(),
            "manifest exceeds the 1048576 byte limit"
        );
        fs::remove_file(&oversized_path).unwrap();
    }

    fn temporary_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("nagi-app-sdk-{}-{name}", std::process::id()))
    }
}
