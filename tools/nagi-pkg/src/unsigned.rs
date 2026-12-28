//! Host-only projection of a single third-party SDK payload to unsigned XAPP v1.
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

use nagi_package::{
    build_xapp, PackageView, MAX_ENTRY_BYTES, MAX_ID_BYTES, MAX_NAME_BYTES, MAX_PACKAGE_BYTES,
    MAX_VERSION_BYTES,
};
use nagi_sdk::app_contract::{AppManifestContract, AppOrigin};

use crate::{app_manifest::with_manifest_contract, read_bounded_file};

fn project(app: &AppManifestContract<'_>) -> Result<String, String> {
    if app.identity.origin() != AppOrigin::ThirdParty {
        return Err("expected a third-party manifest".into());
    }
    if !app.requested_capabilities.is_empty()
        || !app.resources.is_empty()
        || app.icon.is_some()
        || !app.intents.is_empty()
        || !app.background_services.is_empty()
    {
        return Err("only a single payload without grants, resources, icons, intents or services is supported".into());
    }
    // Level 0 uses bin/<name>. XAPP v1 stores a single flat executable.
    let target = app.entrypoint.target;
    let entry = target.strip_prefix("bin/").unwrap_or(target);
    if entry.contains(['/', '\\']) || entry.is_empty() {
        return Err("expected a flat entry or bin/<name>".into());
    }
    let name = app.display_name.en_us;
    if name.contains(['\r', '\n', '\0']) {
        return Err("display name cannot be encoded in XAPP v1".into());
    }
    // SDK validation accepts longer strings than XAPP v1. Check the exact
    // UTF-8 bytes we will encode, after dropping the optional bin/ prefix.
    for (field, value, limit) in [
        ("id", app.identity.identifier(), MAX_ID_BYTES),
        ("displayName.en-US", name, MAX_NAME_BYTES),
        ("version", app.identity.version(), MAX_VERSION_BYTES),
        ("entrypoint.target (flat entry)", entry, MAX_ENTRY_BYTES),
    ] {
        let actual = value.len();
        if actual > limit {
            return Err(format!(
                "XAPP v1 {field}: {actual} bytes, limit {limit}, excess {}",
                actual - limit
            ));
        }
    }
    Ok(format!(
        "id={}\nname={name}\nversion={}\nentry={entry}\n",
        app.identity.identifier(),
        app.identity.version()
    ))
}

pub(super) fn build(manifest: &Path, payload: &Path, output: &Path) -> Result<(), String> {
    let metadata = with_manifest_contract(manifest, project)?;
    let bytes =
        read_bounded_file(payload, MAX_PACKAGE_BYTES).map_err(|e| format!("read payload: {e}"))?;
    let mut buf = vec![0; MAX_PACKAGE_BYTES];
    let size = build_xapp(metadata.as_bytes(), &bytes, &[], &[], &[], &[], &mut buf)
        .map_err(|e| format!("encode XAPP: {e:?}"))?;
    let package = PackageView::parse(&buf[..size]).map_err(|e| format!("verify XAPP: {e:?}"))?;
    if !package.signature().is_empty() || package.manifest().grants().next().is_some() {
        return Err("unexpected signature or grant".into());
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .map_err(|e| format!("create output: {e}"))?;
    file.write_all(&buf[..size])
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("write failed; output may be incomplete: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::fs;

    fn sample() -> Value {
        serde_json::from_str(include_str!("../../../samples/hello-nagi/manifest.json")).unwrap()
    }

    #[test]
    fn projection_reports_xapp_byte_limits_without_echoing_values() {
        let root = std::env::temp_dir().join(format!("nagi-pkg-limits-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let manifest = root.join("manifest.json");
        for (pointer, field, exact) in [
            ("/id", "id", format!("org.{}", "a".repeat(60))),
            ("/displayName/en-US", "displayName.en-US", "é".repeat(32)),
            ("/version", "version", format!("1.0.0+{}", "x".repeat(26))),
            (
                "/entrypoint/target",
                "entrypoint.target (flat entry)",
                format!("bin/{}", "a".repeat(64)),
            ),
        ] {
            let mut app = sample();
            *app.pointer_mut(pointer).unwrap() = json!(exact);
            fs::write(&manifest, app.to_string()).unwrap();
            with_manifest_contract(&manifest, project).unwrap();
            *app.pointer_mut(pointer).unwrap() = json!(format!("{exact}x"));
            fs::write(&manifest, app.to_string()).unwrap();
            let error = with_manifest_contract(&manifest, project).unwrap_err();
            let limit = if pointer == "/version" { 32 } else { 64 };
            assert_eq!(
                error,
                format!(
                    "XAPP v1 {field}: {} bytes, limit {limit}, excess 1",
                    limit + 1
                )
            );
        }
        fs::remove_file(manifest).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn level_zero_round_trip_and_rejections() {
        let root = std::env::temp_dir().join(format!("nagi-pkg-build-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let manifest = root.join("manifest.json");
        let payload = root.join("app");
        let output = root.join("app.xapp");
        let mut app = sample();
        app["id"] = json!("org.example.demo");
        app["version"] = json!("2.3.4");
        app["entrypoint"] = json!({"kind":"native","target":"bin/demo"});
        app["displayName"]["en-US"] = json!("Demo");
        fs::write(&manifest, app.to_string()).unwrap();
        fs::write(&payload, b"opaque\0bytes").unwrap();
        let run = || build(&manifest, &payload, &output);
        run().unwrap();
        let bytes = fs::read(&output).unwrap();
        let view = PackageView::parse(&bytes).unwrap();
        assert_eq!(view.manifest().id(), b"org.example.demo");
        assert_eq!(view.manifest().version(), b"2.3.4");
        assert_eq!(view.manifest().name(), b"Demo");
        assert_eq!(view.manifest().entry(), b"demo");
        assert_eq!(view.executable(), b"opaque\0bytes");
        assert!(view.signature().is_empty());
        assert_eq!(view.manifest().grants().count(), 0);
        fs::write(&payload, b"changed").unwrap();
        assert!(run().is_err());
        assert_eq!(fs::read(&output).unwrap(), bytes);
        fs::remove_file(&output).unwrap();
        for (pointer, value) in [
            ("/entrypoint/target", json!("other/demo")),
            ("/entrypoint/target", json!("bin/sub/demo")),
            ("/displayName/en-US", json!("Demo\ngrant=storage.read")),
            (
                "/requestedCapabilities",
                json!([{"id":"storage.read","purposeKey":"demo.read"}]),
            ),
            ("/origin", json!("first-party")),
        ] {
            let mut invalid = app.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            fs::write(&manifest, invalid.to_string()).unwrap();
            assert!(run().is_err(), "{pointer}");
            assert!(!output.exists());
        }
        fs::write(&manifest, sample().to_string()).unwrap();
        for size in [0, MAX_PACKAGE_BYTES, MAX_PACKAGE_BYTES + 1] {
            fs::write(&payload, vec![0; size]).unwrap();
            assert!(run().is_err());
            assert!(!output.exists());
        }
        fs::write(&payload, b"portable").unwrap();
        run().unwrap();
        let bytes = fs::read(&output).unwrap();
        assert_eq!(
            PackageView::parse(&bytes).unwrap().manifest().entry(),
            b"hello.napp"
        );
        for path in [manifest, payload, output] {
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(root).unwrap();
    }
}
