//! Host-only checks for the M16 Hello Nagi sample. Never execute a payload.
use std::fs;
use std::process::Command;

#[test]
fn reject_invalid_sample_before_opening_the_destination() {
    let root = std::env::temp_dir().join(format!("nagi hello {}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let input = root.join("sample.napp");
    let output = root.join("sample.xapp");
    let run = |command: &str| {
        Command::new(env!("CARGO_BIN_EXE_nagi-pkg"))
            .arg(command)
            .arg(&input)
            .arg(&output)
            .output()
            .unwrap()
    };
    fs::write(&output, b"existing").unwrap();
    for bad in [
        &b"NAPP\x01\x01\x03\x00a"[..],
        b"NAPP\x01\x01\x01\x00ab",
        b"NAPP\x01\x01\x00\x00",
        b"NAPP\x02\x01\x01\x00a",
        b"NAPP\x01\x02\x01\x00a",
        b"NAPP\x01\x01\x01",
        b"NOPE\x01\x01\x01\x00a",
    ] {
        fs::write(&input, bad).unwrap();
        for command in ["build-hello", "build-signed-hello"] {
            let rejected = run(command);
            assert_eq!(rejected.status.code(), Some(2), "{command} {bad:?}");
            assert!(rejected.stdout.is_empty());
            assert!(String::from_utf8_lossy(&rejected.stderr).contains("NAPP"));
            assert_eq!(fs::read(&output).unwrap(), b"existing");
        }
    }
    fs::remove_file(&output).unwrap();
    fs::write(&input, nagi_sdk::HELLO_EXECUTABLE).unwrap();
    assert!(run("build-hello").status.success());
    let bytes = fs::read(&output).unwrap();
    let view = nagi_package::PackageView::parse(&bytes).unwrap();
    assert_eq!(view.executable(), nagi_sdk::HELLO_EXECUTABLE);
    assert_eq!(view.manifest().app_id(), nagi_sdk::HELLO_APP_ID);
    // Exercise the high length byte, including the largest representable body.
    for length in [256_u16, u16::MAX] {
        fs::remove_file(&output).unwrap();
        let mut data = b"NAPP\x01\x01".to_vec();
        data.extend_from_slice(&length.to_le_bytes());
        data.resize(8 + usize::from(length), b'a');
        fs::write(&input, &data).unwrap();
        assert!(run("build-hello").status.success());
        let bytes = fs::read(&output).unwrap();
        let view = nagi_package::PackageView::parse(&bytes).unwrap();
        assert_eq!(view.executable(), data);
    }
    fs::remove_file(input).unwrap();
    fs::remove_file(output).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn sample_build_reports_io_errors_and_preserves_the_previous_package() {
    let root = std::env::temp_dir().join(format!("nagi hello io {}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let input = root.join("sample.napp");
    let output = root.join("existing.xapp");
    fs::write(&output, b"previous package").unwrap();
    let run = |candidate: &std::path::Path, destination: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_nagi-pkg"))
            .arg("build-signed-hello")
            .arg(candidate)
            .arg(destination)
            .output()
            .unwrap()
    };
    let missing = run(&input, &output);
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("read NAPP executable"));
    assert_eq!(fs::read(&output).unwrap(), b"previous package");

    fs::write(&input, nagi_sdk::HELLO_EXECUTABLE).unwrap();
    let blocked = run(&input, &root);
    assert_eq!(blocked.status.code(), Some(1));
    assert!(root.is_dir());
    assert_eq!(fs::read(&output).unwrap(), b"previous package");

    let written = run(&input, &output);
    assert!(written.status.success(), "{:?}", written.stderr);
    let packaged = fs::read(&output).unwrap();
    assert_eq!(
        nagi_package::PackageView::parse(&packaged)
            .unwrap()
            .executable(),
        nagi_sdk::HELLO_EXECUTABLE
    );
    fs::remove_dir_all(root).unwrap();
}
