use std::fs::{self, File};
use std::io::Write;
use std::process::Command;

use serde_json::{json, Value};

fn validate_document(document: &Value, suffix: &str) -> std::process::Output {
    validate_json(&serde_json::to_vec(document).unwrap(), suffix)
}

fn validate_json(document: &[u8], suffix: &str) -> std::process::Output {
    let path = std::env::temp_dir().join(format!("nagi-cli-{suffix}-{}.json", std::process::id()));
    let mut file = File::create_new(&path).unwrap();
    file.write_all(document).unwrap();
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

fn canonical_notes_json() -> String {
    let notes: Value = serde_json::from_str(include_str!(
        "../../../sdk/rust/fixtures/manifests/notes.json"
    ))
    .unwrap();
    serde_json::to_string(&notes).unwrap()
}

fn assert_duplicate_json_rejected(canonical: &str, duplicate: String, suffix: &str) {
    assert_ne!(duplicate, canonical, "{suffix}: mutation was not applied");
    let output = validate_json(duplicate.as_bytes(), suffix);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(2), "{suffix}: {stderr}");
    assert!(output.stdout.is_empty(), "{suffix}: unexpected stdout");
    let first = stderr.lines().next().unwrap();
    assert!(
        first.starts_with("invalid manifest: manifest is not valid JSON at line 1, column "),
        "{suffix}: {first}"
    );
    assert!(
        stderr.contains("manifest validate <manifest.json>"),
        "{suffix}: {stderr}"
    );
}

#[test]
fn manifest_validate_rejects_duplicate_root_members_before_last_value_wins() {
    let canonical = canonical_notes_json();
    let duplicate = canonical.replacen('{', "{\"schemaVersion\":99,", 1);
    assert_duplicate_json_rejected(&canonical, duplicate, "duplicate-root");
}

#[test]
fn manifest_validate_rejects_duplicate_nested_object_and_array_members() {
    let canonical = canonical_notes_json();
    let nested = canonical.replacen(
        r#""sdkContractVersion":{"major":1"#,
        r#""sdkContractVersion":{"major":99,"major":1"#,
        1,
    );
    assert_duplicate_json_rejected(&canonical, nested, "duplicate-nested");

    let array_member = canonical.replacen(
        r#""intents":[{"id":"notes.open-note""#,
        r#""intents":[{"id":false,"id":"notes.open-note""#,
        1,
    );
    assert_duplicate_json_rejected(&canonical, array_member, "duplicate-array-member");
}

#[test]
fn manifest_validate_rejects_escaped_keys_equivalent_to_existing_members() {
    let canonical = canonical_notes_json();
    let duplicate = canonical.replacen('{', r#"{"schema\u0056ersion":99,"#, 1);
    assert_duplicate_json_rejected(&canonical, duplicate, "duplicate-escaped-key");
}

#[test]
fn one_public_manifest_entry_rejects_invalid_id_version_and_capability() {
    let baseline: Value = serde_json::from_str(include_str!(
        "../../../sdk/rust/fixtures/manifests/notes.json"
    ))
    .unwrap();
    let accepted = validate_document(&baseline, "public-manifest-positive");
    assert!(accepted.status.success());

    for (index, (pointer, value)) in [
        ("/id", json!("Notes")),
        ("/version", json!("01.0.0")),
        ("/requestedCapabilities/0/id", json!("storage/read")),
    ]
    .into_iter()
    .enumerate()
    {
        let mut candidate = baseline.clone();
        *candidate.pointer_mut(pointer).unwrap() = value;
        let rejected = validate_document(&candidate, &format!("public-manifest-negative-{index}"));
        assert_eq!(rejected.status.code(), Some(2), "{pointer}");
        assert!(rejected.stdout.is_empty(), "{pointer}");
        let stderr = String::from_utf8(rejected.stderr).unwrap();
        assert!(
            stderr.starts_with("invalid manifest: "),
            "{pointer}: {stderr}"
        );
    }
}
