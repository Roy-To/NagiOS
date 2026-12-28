//! Host-only projection of a single third-party SDK payload to unsigned XAPP v1.
//!
//! Before creating a new output file, decode the buffer and compare the projected
//! manifest and original payload. No additional sections or grants are allowed.
//! This checks serialization only. Payload semantics and runtime compatibility
//! require separate validation.
use std::fs::{self, DirBuilder, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use nagi_package::{
    build_xapp, PackageManifest, PackageView, MAX_ENTRY_BYTES, MAX_ID_BYTES, MAX_NAME_BYTES,
    MAX_PACKAGE_BYTES, MAX_VERSION_BYTES,
};
use nagi_sdk::app_contract::{AppManifestContract, AppOrigin};

use crate::{
    app_manifest::with_manifest_contract,
    info::{parse_package, read_package},
    read_host_input, XAPP_V1_HEADER_BYTES,
};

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

// Compare the decoded container against the original projection and input,
// before creating any output. This is not a trust or launch check.
fn verify(
    package: PackageView<'_>,
    expected: PackageManifest,
    payload: &[u8],
) -> Result<(), String> {
    let actual = package.manifest();
    for (field, matches) in [
        ("id", actual.id() == expected.id()),
        ("name", actual.name() == expected.name()),
        ("version", actual.version() == expected.version()),
        ("entry", actual.entry() == expected.entry()),
        (
            "surfaces",
            actual.supports_surfaces() == expected.supports_surfaces(),
        ),
        ("payload", package.executable() == payload),
        ("resources", package.resources().is_empty()),
        ("schemas", package.schemas().is_empty()),
        ("license", package.license().is_empty()),
        ("signature", package.signature().is_empty()),
        ("grants", actual.grants().next().is_none()),
    ] {
        if !matches {
            return Err(format!("verify XAPP: {field} mismatch"));
        }
    }
    Ok(())
}

// All three operations use the same validated serialization. No output file
// is opened here, and the manifest and payload are each read just once.
fn encode(manifest: &Path, payload: &Path) -> Result<(Vec<u8>, usize), String> {
    let metadata = with_manifest_contract(manifest, project)?;
    let expected =
        PackageManifest::parse(metadata.as_bytes()).map_err(|e| format!("project XAPP: {e:?}"))?;
    let overhead = XAPP_V1_HEADER_BYTES + metadata.len();
    let bytes = read_host_input(payload, MAX_PACKAGE_BYTES - overhead)
        .map_err(|e| format!("read payload: {e}"))?;
    let mut buf = vec![0; overhead + bytes.len()];
    let size = build_xapp(metadata.as_bytes(), &bytes, &[], &[], &[], &[], &mut buf)
        .map_err(|e| format!("encode XAPP: {e:?}"))?;
    let package = PackageView::parse(&buf[..size]).map_err(|e| format!("verify XAPP: {e:?}"))?;
    verify(package, expected, &bytes)?;
    buf.truncate(size);
    Ok((buf, bytes.len()))
}

pub(super) fn plan(manifest: &Path, payload: &Path) -> Result<(), String> {
    let (bytes, payload_bytes) = encode(manifest, payload)?;
    let size = bytes.len();
    let summary = serde_json::json!({
        "schema_version": 1,
        "package_bytes": size,
        "payload_bytes": payload_bytes,
        "overhead_bytes": size - payload_bytes,
        "remaining_bytes": MAX_PACKAGE_BYTES - size,
    });
    writeln!(std::io::stdout().lock(), "{summary}").map_err(|e| format!("write output: {e}"))
}

pub(super) fn compare(manifest: &Path, payload: &Path, saved: &Path) -> Result<(), String> {
    let (expected, _) = encode(manifest, payload)?;
    let actual = read_package(saved)?;
    parse_package(&actual)?;
    if actual != expected {
        return Err("package differs from the unsigned build".into());
    }
    writeln!(std::io::stdout().lock(), "unsigned XAPP bytes match")
        .map_err(|e| format!("write output: {e}"))
}

pub(super) fn build(manifest: &Path, payload: &Path, output: &Path) -> Result<(), String> {
    let (buf, _) = encode(manifest, payload)?;
    publish(output, &buf, File::write_all, File::sync_all)
}

fn publish(
    output: &Path,
    bytes: &[u8],
    write: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
    sync: impl FnOnce(&File) -> io::Result<()>,
) -> Result<(), String> {
    let parent = output.parent().ok_or("output must name a file")?;
    let stage =
        StagingDir::create(parent, output.file_name()).map_err(|e| format!("stage output: {e}"))?;
    let path = stage.0.join("package");
    let mut file = File::create_new(&path).map_err(|e| format!("stage output: {e}"))?;
    write(&mut file, bytes).map_err(|e| format!("write output: {e}"))?;
    sync(&file).map_err(|e| format!("sync output: {e}"))?;
    drop(file);

    // Both paths are on the destination filesystem. A hard link publishes
    // the complete file atomically and fails if any destination entry exists.
    fs::hard_link(path, output).map_err(|e| format!("publish output: {e}"))
}

struct StagingDir(PathBuf);

impl StagingDir {
    fn create(parent: &Path, output_name: Option<&std::ffi::OsStr>) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        loop {
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(".nagi-pkg-{}-{sequence}", std::process::id()));
            if path.file_name() == output_name {
                continue;
            }
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("package"));
        let _ = fs::remove_dir(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn sample() -> Value {
        serde_json::from_str(include_str!("../../../samples/hello-nagi/manifest.json")).unwrap()
    }

    #[test]
    fn failed_write_or_sync_does_not_publish_and_cleans_staging() {
        let root = StagingDir::create(&std::env::temp_dir(), None).unwrap();
        let output = root.0.join("output");
        let input = root.0.join("input");
        fs::write(&input, b"original input").unwrap();
        let bytes = fs::read(&input).unwrap();
        let injected = || io::Error::other("injected I/O failure");

        let error = publish(
            &output,
            &bytes,
            |file, data| {
                file.write_all(&data[..2])?;
                assert!(!output.exists());
                Err(injected())
            },
            |_| panic!("must not sync after a failed write"),
        )
        .unwrap_err();
        assert!(error.starts_with("write output:"));
        assert!(!output.exists());
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);

        let error = publish(&output, &bytes, File::write_all, |file| {
            assert_eq!(file.metadata()?.len(), bytes.len() as u64);
            assert!(!output.exists());
            Err(injected())
        })
        .unwrap_err();
        assert!(error.starts_with("sync output:"));
        assert!(!output.exists());
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
        assert_eq!(fs::read(&input).unwrap(), bytes);
        fs::remove_file(input).unwrap();
    }

    #[test]
    fn simultaneous_publish_only_links_one_complete_file() {
        let root = StagingDir::create(&std::env::temp_dir(), None).unwrap();
        let output = root.0.join("output");
        let barrier = std::sync::Barrier::new(2);
        let publish_candidate = |bytes: &[u8]| {
            publish(&output, bytes, File::write_all, |file| {
                let result = file.sync_all();
                barrier.wait();
                result
            })
        };
        let results = std::thread::scope(|scope| {
            let first = scope.spawn(|| publish_candidate(b"first candidate"));
            let second = scope.spawn(|| publish_candidate(b"second candidate"));
            [first.join().unwrap(), second.join().unwrap()]
        });
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        let winner: &[u8] = if results[0].is_ok() {
            b"first candidate"
        } else {
            b"second candidate"
        };
        assert_eq!(fs::read(&output).unwrap(), winner);
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
        fs::remove_file(output).unwrap();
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
    fn verify_rejects_well_formed_substitutions_before_writing() {
        let metadata = "id=app\nname=Demo\nversion=1\nentry=demo\n";
        let expected = PackageManifest::parse(metadata.as_bytes()).unwrap();
        let mut output = vec![0; MAX_PACKAGE_BYTES];
        for (field, from, to) in [
            ("id", "id=app", "id=bad"),
            ("entry", "entry=demo", "entry=other"),
            ("name", "Demo", "Other"),
            ("version", "version=1", "version=2"),
            ("surfaces", "", "surfaces=compact\n"),
            ("payload", "", ""),
            ("grants", "", "grant=storage.read\n"),
            ("resources", "", ""),
            ("schemas", "", ""),
            ("license", "", ""),
            ("signature", "", ""),
        ] {
            let changed = if from.is_empty() {
                format!("{metadata}{to}")
            } else {
                metadata.replace(from, to)
            };
            let section = |name| if field == name { &b"x"[..] } else { &[] };
            let size = build_xapp(
                changed.as_bytes(),
                if field == "payload" { b"bad" } else { b"abc" },
                section("resources"),
                section("schemas"),
                section("license"),
                if field == "signature" { &[0; 64] } else { &[] },
                &mut output,
            )
            .unwrap();
            let view = PackageView::parse(&output[..size]).unwrap();
            assert_eq!(
                verify(view, expected, b"abc").unwrap_err(),
                format!("verify XAPP: {field} mismatch")
            );
        }
    }

    #[test]
    fn exact_total_limit_and_input_preservation() {
        let root = std::env::temp_dir().join(format!("nagi-size-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let manifest = root.join("manifest.json");
        let payload = root.join("payload");
        let output = root.join("output");
        let copy = root.join("copy");
        let original = sample().to_string();
        fs::write(&manifest, &original).unwrap();
        fs::write(&payload, [255]).unwrap();
        assert!(build(&manifest, &payload, &manifest).is_err());
        assert!(build(&manifest, &payload, &payload).is_err());
        assert_eq!(fs::read_to_string(&manifest).unwrap(), original);
        assert_eq!(fs::read(&payload).unwrap(), [255]);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&payload, &output).unwrap();
            assert!(build(&manifest, &payload, &output).is_err());
            assert_eq!(fs::read(&payload).unwrap(), [255]);
            fs::remove_file(&output).unwrap();
        }
        build(&manifest, &payload, &output).unwrap();
        let overhead = fs::read(&output).unwrap().len() - 1;
        fs::remove_file(&output).unwrap();
        let limit = MAX_PACKAGE_BYTES - overhead;
        fs::write(&payload, vec![255; limit + 1]).unwrap();
        assert!(build(&manifest, &payload, &output).is_err());
        assert!(!output.exists());
        fs::write(&payload, vec![255; limit]).unwrap();
        build(&manifest, &payload, &output).unwrap();
        build(&manifest, &payload, &copy).unwrap();
        let bytes = fs::read(&output).unwrap();
        assert_eq!(bytes.len(), MAX_PACKAGE_BYTES);
        assert_eq!(fs::read(&copy).unwrap(), bytes);
        for path in [output, copy, payload, manifest] {
            fs::remove_file(path).unwrap();
        }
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
        let mut resources = sample();
        resources["resources"] = json!([
            {"id":"icons.first", "uri":"appres://icons/first.svg"},
            {"id":"icons.second", "uri":"appres://icons/second.svg"}
        ]);
        fs::write(&manifest, resources.to_string()).unwrap();
        assert!(run().unwrap_err().contains("only a single payload"));
        assert!(!output.exists());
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
