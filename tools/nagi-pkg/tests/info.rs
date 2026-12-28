use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use nagi_package::{build_xapp, MAX_PACKAGE_BYTES};
use serde_json::json;

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nagi info {label} {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_nagi-pkg"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }

    fn rejects(&self, args: &[&str], code: i32) -> String {
        let out = self.run(args);
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        assert!(out.stdout.is_empty());
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(!err.is_empty() && !err.contains("panicked") && !err.contains("PRIVATE"));
        err
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn legacy_and_json_round_trip() {
    let dir = Scratch::new("roundtrip");
    fs::write(
        dir.0.join("app.json"),
        include_bytes!("../../../samples/hello-nagi/manifest.json"),
    )
    .unwrap();
    fs::write(dir.0.join("input"), [255, 0, 1]).unwrap();
    assert!(dir
        .run(&["build", "app.json", "input", "demo app.xapp"])
        .status
        .success());
    let text = dir.run(&["info", "demo app.xapp"]);
    assert!(text.status.success() && text.stderr.is_empty());
    assert_eq!(text.stdout, b"com.example.hello-nagi 0.1.0 3\n");
    let out = dir.run(&["info", "--json", "demo app.xapp"]);
    assert!(out.status.success() && out.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap(),
        json!({"schema_version":1, "id":"com.example.hello-nagi", "version":"0.1.0",
            "entry":"hello.napp","payload_bytes":3,"resources_bytes":0,"schemas_bytes":0,
            "license_bytes":0,"signature_bytes":0,"grant_count":0})
    );
    fs::rename(dir.0.join("demo app.xapp"), dir.0.join("--json")).unwrap();
    assert_eq!(dir.run(&["info", "--", "--json"]).stdout, text.stdout);
}

#[test]
fn diagnostics_do_not_leak_input_or_partial_json() {
    let dir = Scratch::new("invalid");
    for args in [
        &["info"][..],
        &["info", "--json"],
        &["info", "--jsno", "PRIVATE"],
        &["info", "--jsno"],
        &["info", "PRIVATE", "extra"],
    ] {
        dir.rejects(args, 2);
    }
    dir.rejects(&["info", "PRIVATE"], 1);
    let mut buf = vec![0; MAX_PACKAGE_BYTES];
    let n = build_xapp(
        b"id=demo\nname=test\nversion=1\nentry=\xff\n",
        b"x",
        &[],
        &[],
        &[],
        &[],
        &mut buf,
    )
    .unwrap();
    for data in [
        &[][..],
        b"XAPP",
        &[42; 24],
        &buf[..n],
        &vec![0; MAX_PACKAGE_BYTES + 1],
    ] {
        fs::write(dir.0.join("PRIVATE"), data).unwrap();
        dir.rejects(&["info", "--json", "PRIVATE"], 1);
    }
    dir.rejects(&["info", "PRIVATE"], 1);
}

#[test]
fn section_lengths_are_not_trust_claims() {
    let dir = Scratch::new("sections");
    let mut buf = vec![0; MAX_PACKAGE_BYTES];
    let n = build_xapp(
        b"id=demo\nname=test\nversion=1\nentry=x\ngrant=storage.read\n",
        b"PRIVATE",
        b"r",
        b"ss",
        b"lll",
        &[0; 64],
        &mut buf,
    )
    .unwrap();
    fs::write(dir.0.join("demo"), &buf[..n]).unwrap();
    let out = dir.run(&["info", "--json", "demo"]);
    assert!(out.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap(),
        json!({"schema_version":1,"id":"demo","version":"1","entry":"x","payload_bytes":7,
            "resources_bytes":1,"schemas_bytes":2,"license_bytes":3,"signature_bytes":64,"grant_count":1})
    );
}

fn inputs(label: &str) -> Scratch {
    let dir = Scratch::new(label);
    fs::write(
        dir.0.join("app.json"),
        include_bytes!("../../../samples/hello-nagi/manifest.json"),
    )
    .unwrap();
    fs::write(dir.0.join("data"), [255, 0, 1]).unwrap();
    dir
}

#[test]
fn plan_predicts_the_complete_size_without_creating_output() {
    let dir = inputs("plan");
    let plan = dir.run(&["plan", "app.json", "data"]);
    assert!(plan.status.success() && plan.stderr.is_empty(), "{plan:?}");
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
    let summary: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
    let overhead = summary["overhead_bytes"].as_u64().unwrap() as usize;
    assert!(dir
        .run(&["build", "app.json", "data", "demo"])
        .status
        .success());
    let size = fs::read(dir.0.join("demo")).unwrap().len();
    assert_eq!(size, overhead + 3);
    assert_eq!(
        summary,
        json!({"schema_version":1,"payload_bytes":3,"package_bytes":size,
        "overhead_bytes":overhead,"remaining_bytes":MAX_PACKAGE_BYTES-size})
    );
    let limit = MAX_PACKAGE_BYTES - overhead;
    fs::write(dir.0.join("data"), vec![0; limit]).unwrap();
    let exact = dir.run(&["plan", "app.json", "data"]);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&exact.stdout).unwrap()["remaining_bytes"],
        0
    );
    fs::write(dir.0.join("data"), vec![0; limit + 1]).unwrap();
    dir.rejects(&["plan", "app.json", "data"], 1);
    dir.rejects(&["build", "app.json", "data", "too-big"], 1);
    assert!(!dir.0.join("too-big").exists());
}

#[test]
fn compare_checks_saved_bytes_including_reserved_header_and_payload() {
    let dir = inputs("compare");
    let args = ["compare", "app.json", "data", "saved file"];
    assert!(dir
        .run(&["build", "app.json", "data", "saved file"])
        .status
        .success());
    let saved = dir.0.join("saved file");
    let original = fs::read(&saved).unwrap();
    let ok = dir.run(&args);
    assert!(ok.status.success() && ok.stderr.is_empty());
    assert_eq!(ok.stdout, b"unsigned XAPP bytes match\n");
    for offset in [0, 22, original.len() - 1] {
        let mut changed = original.clone();
        changed[offset] ^= 1;
        fs::write(&saved, &changed).unwrap();
        dir.rejects(&args, 1);
        assert_eq!(fs::read(&saved).unwrap(), changed);
    }
    fs::write(&saved, &original).unwrap();
    fs::write(dir.0.join("data"), [254, 0, 1]).unwrap();
    dir.rejects(&args, 1);
    fs::write(dir.0.join("data"), [255, 0, 1]).unwrap();
    let path = dir.0.join("app.json");
    let mut app: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    app["version"] = json!("1.2.3");
    fs::write(path, app.to_string()).unwrap();
    dir.rejects(&args, 1);
    assert_eq!(fs::read(saved).unwrap(), original);
}

#[test]
fn plan_and_compare_reject_invalid_inputs_without_writing() {
    let dir = inputs("errors");
    dir.rejects(&["compare", "app.json", "data"], 2);
    dir.rejects(&["plan", "app.json", "data", "PRIVATE"], 2);
    dir.rejects(&["compare", "app.json", "data", "PRIVATE"], 1);
    assert!(!dir.0.join("PRIVATE").exists());
    fs::write(dir.0.join("PRIVATE"), vec![0; MAX_PACKAGE_BYTES + 1]).unwrap();
    dir.rejects(&["compare", "app.json", "data", "PRIVATE"], 1);
    fs::write(dir.0.join("data"), []).unwrap();
    dir.rejects(&["plan", "app.json", "data"], 1);
    fs::write(dir.0.join("app.json"), b"{").unwrap();
    dir.rejects(&["plan", "app.json", "data"], 1);
}

#[test]
fn info_and_compare_diagnose_corrupt_containers_without_echoing_bytes() {
    let dir = inputs("corruption");
    let saved = dir.0.join("PRIVATE");
    assert!(dir
        .run(&["build", "app.json", "data", "PRIVATE"])
        .status
        .success());
    let valid = fs::read(&saved).unwrap();
    let mutate = |offset: usize, replacement: &[u8]| {
        let mut changed = valid.clone();
        changed[offset..offset + replacement.len()].copy_from_slice(replacement);
        changed
    };
    for (bytes, diagnostic) in [
        (valid[..23].to_vec(), "truncated XAPP header"),
        (mutate(0, b"NOPE"), "invalid XAPP magic"),
        (mutate(4, &[2, 0]), "unsupported XAPP format version"),
        (
            valid[..valid.len() - 1].to_vec(),
            "section sizes do not match file length",
        ),
        (
            [valid.as_slice(), b"PRIVATE"].concat(),
            "section sizes do not match file length",
        ),
        (
            mutate(10, &u32::MAX.to_le_bytes()),
            "declared XAPP size exceeds",
        ),
        (mutate(24, b"PRIVATE"), "invalid XAPP metadata"),
        (
            vec![0; MAX_PACKAGE_BYTES + 1],
            "input exceeds the 1048576-byte limit",
        ),
    ] {
        fs::write(&saved, &bytes).unwrap();
        for args in [
            &["info", "PRIVATE"][..],
            &["info", "--json", "PRIVATE"],
            &["compare", "app.json", "data", "PRIVATE"],
        ] {
            let error = dir.rejects(args, 1);
            assert!(error.contains(diagnostic), "{error:?}");
        }
        assert_eq!(fs::read(&saved).unwrap(), bytes);
    }
}

#[test]
fn plan_and_compare_report_invalid_metadata_and_bounded_payloads() {
    let dir = inputs("bad-inputs");
    assert!(dir
        .run(&["build", "app.json", "data", "saved"])
        .status
        .success());
    let manifest = dir.0.join("app.json");
    let original = fs::read(&manifest).unwrap();
    let payload = dir.0.join("data");
    let saved = dir.0.join("saved");
    let saved_bytes = fs::read(&saved).unwrap();
    for args in [
        &["plan", "app.json", "data"][..],
        &["compare", "app.json", "data", "saved"],
    ] {
        fs::write(&manifest, br#"{"PRIVATE": "#).unwrap();
        assert!(dir.rejects(args, 1).contains("manifest"));
        fs::write(&manifest, &original).unwrap();
        fs::write(&payload, []).unwrap();
        assert!(dir.rejects(args, 1).contains("EmptyExecutable"));
        fs::write(&payload, vec![0; MAX_PACKAGE_BYTES]).unwrap();
        assert!(dir.rejects(args, 1).contains("byte limit"));
    }
    assert_eq!(fs::read(saved).unwrap(), saved_bytes);
}

#[cfg(unix)]
#[test]
fn invalid_utf8_command_exits_with_usage() {
    use std::os::unix::ffi::OsStrExt;

    let output = Command::new(env!("CARGO_BIN_EXE_nagi-pkg"))
        .arg(std::ffi::OsStr::from_bytes(b"PRIVATE\xFF"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.starts_with(
            "unknown command
"
        ) && !error.contains("PRIVATE")
    );
}
