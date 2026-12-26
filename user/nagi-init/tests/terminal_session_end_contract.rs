//! The Terminal Session end entries are for one boot-test image only. These
//! checks keep them out of every other build of PID 1.

use std::fs;
use std::path::{Path, PathBuf};

const CFG: &str = "linux_dev_terminal_session_end";
const MODULE: &str = "terminal_session_end_entry";
const MARKERS: [&str; 3] = [
    "nagi.dev_terminal_session_end",
    "NAGI_DEV_TERMINAL_SESSION_REVOKED",
    "NAGI_DEV_TERMINAL_STORAGE_END_FAILED",
];

fn crate_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn files(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            files(&entry.path(), found);
        } else if kind.is_file() {
            found.push(entry.path());
        }
    }
}

/// The source without every item, statement or arm that the cfg removes.
fn without_gated_code(source: &str) -> String {
    let gate = format!("#[cfg({CFG})]");
    let mut rest = source;
    let mut kept = String::new();
    while let Some(start) = rest.find(&gate) {
        kept.push_str(&rest[..start]);
        rest = &rest[start + gate.len()..];
        let mut depth = 0i32;
        let end = rest
            .char_indices()
            .find_map(|(index, character)| {
                match character {
                    '(' | '[' | '{' => depth += 1,
                    ')' | ']' | '}' => depth -= 1,
                    _ => {}
                }
                let closed_block = character == '}' && depth == 0;
                let ended = character == ';' && depth == 0;
                (closed_block || ended).then_some(index + 1)
            })
            .expect("gated code must end");
        rest = &rest[end..];
    }
    kept.push_str(rest);
    kept
}

#[test]
fn only_gated_code_uses_the_entries() {
    let mut sources = Vec::new();
    files(&crate_root().join("src"), &mut sources);
    let mut gated_files = 0;
    for path in sources {
        let name = path.file_name().unwrap().to_str().unwrap();
        if path.extension().is_none_or(|extension| extension != "rs")
            || name == format!("{MODULE}.rs")
        {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        gated_files += usize::from(source.contains(&format!("#[cfg({CFG})]")));
        let mut kept = without_gated_code(&source);
        if name == "main.rs" {
            // Besides the test image, only the unit tests compile the module.
            let declaration = format!(
                "#[cfg(any(\n    {CFG},\n    all(test, target_os = \"linux\", target_arch = \"x86_64\")\n))]\nmod {MODULE};\n"
            );
            assert!(kept.contains(&declaration));
            kept = kept.replace(&declaration, "");
        }
        for name in MARKERS.iter().chain([&MODULE]) {
            assert!(!kept.contains(name), "{} uses {name}", path.display());
        }
    }
    assert_eq!(gated_files, 2, "the Desktop and the storage owners");
}

#[test]
fn no_image_build_turns_the_entries_on() {
    let repository = crate_root().join("../..");
    let mut inputs = vec![
        repository.join("nagi"),
        crate_root().join("Cargo.toml"),
        repository.join("Cargo.toml"),
    ];
    for directory in [
        "tools",
        "release",
        ".github",
        ".cargo",
        "user/nagi-init/.cargo",
    ] {
        let directory = repository.join(directory);
        if directory.is_dir() {
            files(&directory, &mut inputs);
        }
    }
    let image_builder = repository.join("tools/linux-boot/build_main_image.py");
    assert!(inputs.contains(&image_builder));
    for path in inputs {
        let Ok(content) = fs::read(&path) else {
            continue;
        };
        assert!(
            !content
                .windows(CFG.len())
                .any(|window| window == CFG.as_bytes()),
            "{} sets {CFG}",
            path.display()
        );
    }
}

#[test]
fn the_build_script_only_declares_the_cfg() {
    let script = fs::read_to_string(crate_root().join("build.rs")).unwrap();
    let declaration = format!("    println!(\"cargo:rustc-check-cfg=cfg({CFG})\");\n");
    assert_eq!(script.matches(&declaration).count(), 1);
    assert!(
        !script.replace(&declaration, "").contains(CFG),
        "build.rs does more than declare {CFG}"
    );
    // A cfg whose name is put together at build time would not show above, so
    // the one cfg that the script may turn on is fixed too.
    assert_eq!(script.matches("rustc-cfg").count(), 1);
    assert!(script.contains("println!(\"cargo:rustc-cfg=nagi_release_build\");"));
    assert!(!script.contains("rustc-flags"));
}
