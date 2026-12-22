use std::fs::{self, File};
use std::io::Write;
use std::process::Command;

use serde_json::{json, Value};

fn validate_document(document: &Value, suffix: &str) -> std::process::Output {
    let path = std::env::temp_dir().join(format!("nagi-cli-{suffix}-{}.json", std::process::id()));
    let mut file = File::create_new(&path).unwrap();
    file.write_all(&serde_json::to_vec(document).unwrap())
        .unwrap();
    drop(file);
    let output = Command::new(env!("CARGO_BIN_EXE_nagi-pkg"))
        .args(["manifest", "validate"])
        .arg(&path)
        .output()
        .expect("run manifest validation CLI");
    fs::remove_file(path).unwrap();
    output
}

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

    for (index, (document, reason)) in [
        (missing_target, "manifest.entrypoint.target is required"),
        (
            typo,
            "manifest.requestedCapabilities[1].purposKey is not recognized",
        ),
        (
            incompatible,
            "manifest.sdkContractVersion must be compatible with host 1.0 (requested 2.0)",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let output = validate_document(&document, &format!("invalid-{index}"));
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

#[test]
fn manifest_validate_handles_resource_uri_names_and_line_endings() {
    let notes: Value = serde_json::from_str(include_str!(
        "../../../sdk/rust/fixtures/manifests/notes.json"
    ))
    .unwrap();

    for (index, uri) in [
        "appres://icon.svg",
        "appres://.icon.svg",
        "appres://icons/..draft.svg",
    ]
    .into_iter()
    .enumerate()
    {
        let mut icon = notes.clone();
        icon["icon"] = json!(uri);
        let output = validate_document(&icon, &format!("valid-icon-{index}"));
        assert!(
            output.status.success(),
            "icon {uri:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let mut resource = notes.clone();
        resource["resources"] = json!([{"id": "notes.icon", "uri": uri}]);
        let output = validate_document(&resource, &format!("valid-resource-{index}"));
        assert!(
            output.status.success(),
            "resources[0].uri {uri:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    for (index, line_ending) in ["\n", "\r", "\r\n", "\u{0085}", "\u{2028}", "\u{2029}"]
        .into_iter()
        .enumerate()
    {
        let mut icon = notes.clone();
        icon["icon"] = json!(format!("appres://icon.svg{line_ending}"));
        let output = validate_document(&icon, &format!("line-ending-icon-{index}"));
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(
            String::from_utf8(output.stderr).unwrap().lines().next(),
            Some("invalid manifest: manifest.icon must be an appres:// resource URI")
        );

        let mut resource = notes.clone();
        resource["resources"] = json!([{
            "id": "notes.icon",
            "uri": format!("appres://icons/notes.svg{line_ending}")
        }]);
        let output = validate_document(&resource, &format!("line-ending-resource-{index}"));
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(
            String::from_utf8(output.stderr).unwrap().lines().next(),
            Some("invalid manifest: manifest.resources[0].uri must be an appres:// resource URI")
        );
    }
}

#[test]
fn manifest_validate_points_duplicate_intent_ids_at_the_later_item() {
    let notes: Value = serde_json::from_str(include_str!(
        "../../../sdk/rust/fixtures/manifests/notes.json"
    ))
    .unwrap();

    let mut duplicate = notes.clone();
    let intents = duplicate["intents"].as_array_mut().unwrap();
    intents.push(intents[0].clone());
    let duplicate_index = intents.len() - 1;
    let output = validate_document(&duplicate, "duplicate-intent");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(output.stdout.is_empty(), "unexpected stdout: {stderr}");
    assert_eq!(
        stderr.lines().next().unwrap(),
        format!("invalid manifest: manifest.intents[{duplicate_index}].id must be unique")
    );

    let mut distinct = notes;
    let intents = distinct["intents"].as_array_mut().unwrap();
    let mut other = intents[0].clone();
    other["id"] = json!("notes.open-note-archive");
    intents.push(other);
    let output = validate_document(&distinct, "distinct-intent");
    assert!(
        output.status.success(),
        "distinct intent: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
