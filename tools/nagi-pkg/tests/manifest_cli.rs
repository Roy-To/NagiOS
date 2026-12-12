use std::path::Path;
use std::process::Command;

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
