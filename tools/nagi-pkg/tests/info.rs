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

    fn rejects(&self, args: &[&str], code: i32) {
        let out = self.run(args);
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        assert!(out.stdout.is_empty());
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(!err.is_empty() && !err.contains("panicked") && !err.contains("PRIVATE"));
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
