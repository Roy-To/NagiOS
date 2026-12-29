use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDirectory(PathBuf);

impl TempDirectory {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create temp directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn validates_hello_sample_from_another_working_directory() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/hello-nagi/manifest-v1.json");
    let output = Command::new(env!("CARGO_BIN_EXE_nagi-pkg"))
        .current_dir(std::env::temp_dir())
        .args(["manifest", "validate"])
        .arg(&fixture)
        .output()
        .expect("run manifest validation CLI");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8(output.stdout).expect("UTF-8 manifest validation report");
    assert!(report.starts_with("PASS nagi-pkg manifest validate: "));
    assert!(report.trim_end().ends_with(" sdk=1.0"));
}

#[cfg(unix)]
#[test]
fn manifest_validation_report_escapes_controls_in_the_input_path() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/hello-nagi/manifest-v1.json");
    let manifest = std::fs::read(&fixture).expect("read hello manifest");
    let directory = TempDirectory::new("nagi-pkg-manifest-cli-controls");
    let manifest_path = directory
        .path()
        .join("manifest\nPASS-\u{1b}[2J-\u{2028}.json");
    std::fs::write(&manifest_path, manifest).expect("write controls fixture");

    let (ok, stdout, stderr) = run_validate(&manifest_path);

    assert!(ok, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let line = stdout
        .strip_suffix('\n')
        .expect("validation report ends with one line break");
    assert!(!line.contains('\n'));
    assert!(!line.contains('\r'));
    assert!(!line
        .chars()
        .any(|character| character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')));
    assert!(line.contains("manifest\\nPASS-\\u{1b}[2J-\\u{2028}.json"));

    let directory_path = directory.path().to_owned();
    drop(directory);
    assert!(!directory_path.exists());
}

fn run_validate(manifest: &Path) -> (bool, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_nagi-pkg"))
        .current_dir(std::env::temp_dir())
        .args(["manifest", "validate"])
        .arg(manifest)
        .output()
        .expect("run manifest validation CLI");
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 validation report");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 validation stderr");
    (output.status.success(), stdout, stderr)
}

fn app_id_and_sdk(report: &str) -> (String, String) {
    let app_id = report
        .split("AppId=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_default()
        .to_owned();
    let sdk = report
        .split("sdk=")
        .nth(1)
        .unwrap_or_default()
        .trim()
        .to_owned();
    (app_id, sdk)
}

#[test]
fn localized_display_name_does_not_change_app_id() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/rust/fixtures/manifests/notes.json");
    let original = std::fs::read_to_string(&fixture).expect("read notes fixture");

    let renamed_en = original.replace(
        "\"en-US\": \"Notes Fixture\"",
        "\"en-US\": \"Notes Renamed EN\"",
    );
    let renamed_ja = original.replace("\"ja-JP\": \"メモ例\"", "\"ja-JP\": \"メモ改名\"");
    assert_ne!(renamed_en, original);
    assert_ne!(renamed_ja, original);
    assert!(renamed_en.contains("\"id\": \"com.nagi.sdk-fixture.notes\""));
    assert!(renamed_ja.contains("\"id\": \"com.nagi.sdk-fixture.notes\""));

    // Keep the scratch directory per-process so concurrent test runs cannot
    // collide on the same files, and remove it when the test ends.
    let dir = TempDirectory::new("nagi-pkg-manifest-cli-localized");
    let en_path = dir.path().join("notes-renamed-en.json");
    let ja_path = dir.path().join("notes-renamed-ja.json");
    std::fs::write(&en_path, renamed_en).expect("write en fixture");
    std::fs::write(&ja_path, renamed_ja).expect("write ja fixture");

    let (ok_base, out_base, err_base) = run_validate(&fixture);
    let (ok_en, out_en, err_en) = run_validate(&en_path);
    let (ok_ja, out_ja, err_ja) = run_validate(&ja_path);

    for (ok, stderr) in [(ok_base, err_base), (ok_en, err_en), (ok_ja, err_ja)] {
        assert!(ok);
        assert!(stderr.is_empty(), "{stderr}");
    }

    let (base_app, base_sdk) = app_id_and_sdk(&out_base);
    let (en_app, en_sdk) = app_id_and_sdk(&out_en);
    let (ja_app, ja_sdk) = app_id_and_sdk(&out_ja);

    assert!(!base_app.is_empty());
    assert_eq!(base_app, en_app);
    assert_eq!(base_app, ja_app);
    assert_eq!(base_sdk, en_sdk);
    assert_eq!(base_sdk, ja_sdk);
    assert_eq!(base_sdk, "1.0");
}

#[cfg(unix)]
#[test]
fn validate_accepts_non_utf8_filesystem_paths() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let root = TempDirectory::new("nagi-pkg-manifest-cli-os-path");
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/hello-nagi/manifest-v1.json");
    let manifest = root.path().join(OsStr::from_bytes(b"manifest-\xff.json"));
    let (ok, stdout, stderr) = match std::fs::copy(fixture, &manifest) {
        Ok(_) => run_validate(&manifest),
        // APFS can return EILSEQ for this path. The CLI should still report
        // the file error normally when given such an argument.
        Err(error) if cfg!(target_os = "macos") && error.raw_os_error() == Some(92) => {
            let (ok, stdout, stderr) = run_validate(&manifest);
            assert!(!ok);
            assert!(stdout.is_empty());
            assert!(stderr.contains("invalid manifest:"), "{stderr}");
            return;
        }
        Err(error) => panic!("create non-UTF-8 manifest path: {error}"),
    };
    assert!(ok, "{stderr}");
    assert!(stdout.starts_with("PASS nagi-pkg manifest validate: "));
    assert!(stderr.is_empty());
}
