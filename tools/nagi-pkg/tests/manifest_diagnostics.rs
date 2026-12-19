use std::fs::{self, File};
use std::io::Write;
use std::process::Command;

use serde_json::{json, Value};

#[test]
fn manifest_validate_identifies_the_invalid_field_on_stderr() {
    let notes: Value = serde_json::from_str(include_str!(
        "../../../sdk/rust/fixtures/manifests/notes.json"
    ))
    .unwrap();
    let mut missing_target = notes.clone();
    missing_target["entrypoint"]
        .as_object_mut()
        .unwrap()
        .remove("target");
    let mut typo = notes.clone();
    typo["requestedCapabilities"][1]["purposKey"] = json!("notes.write_purpose");
    let mut incompatible = notes;
    incompatible["sdkContractVersion"]["major"] = json!(2);

    for (document, reason) in [
        (missing_target, "entrypoint.target is required"),
        (typo, "requestedCapabilities[1].purposKey is not recognized"),
        (
            incompatible,
            "manifest requests incompatible SDK contract 2.0, host provides 1.0",
        ),
    ] {
        let path =
            std::env::temp_dir().join(format!("nagi-cli-invalid-{}.json", std::process::id()));
        let mut file = File::create_new(&path).unwrap();
        file.write_all(&serde_json::to_vec(&document).unwrap())
            .unwrap();
        drop(file);
        let output = Command::new(env!("CARGO_BIN_EXE_nagi-pkg"))
            .args(["manifest", "validate"])
            .arg(&path)
            .output();
        fs::remove_file(path).unwrap();
        let output = output.expect("run manifest validation CLI");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(2), "{reason}: {stderr}");
        assert!(output.stdout.is_empty(), "{reason}: unexpected stdout");
        assert_eq!(
            stderr.lines().next().unwrap(),
            format!("invalid manifest: {reason}")
        );
        assert!(stderr.contains("manifest validate <manifest.json>"));
    }
}
