use std::fs;
use std::process::Command;

const PACKAGER: &str = env!("CARGO_BIN_EXE_hello-nagi-package");

#[test]
fn staged_manifest_and_legacy_output_share_the_same_payload() {
    let directory = std::env::temp_dir().join(format!("hello-nagi-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let run = |args: &[&str]| {
        Command::new(PACKAGER)
            .current_dir(&directory)
            .args(args)
            .output()
            .unwrap()
    };

    assert_eq!(run(&["--stage"]).status.code(), Some(2));
    assert_eq!(run(&["--stage", "app", "extra"]).status.code(), Some(2));
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);

    assert!(run(&["standalone.napp"]).status.success());
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
    assert!(run(&["--stage", "app"]).status.success());
    let staged = fs::read(directory.join("app/hello.napp")).unwrap();
    let standalone = fs::read(directory.join("standalone.napp")).unwrap();
    let manifest = fs::read_to_string(directory.join("app/manifest.json")).unwrap();
    fs::remove_dir_all(directory).unwrap();

    assert_eq!(manifest, include_str!("../manifest.json"));
    assert_eq!(staged, standalone);
    assert_eq!(staged, nagi_sdk::HELLO_EXECUTABLE);
}
