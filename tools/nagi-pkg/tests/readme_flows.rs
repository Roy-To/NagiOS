#[cfg(unix)]
mod unix {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const README: &str = include_str!("../../../sdk/README.md");
    static NEXT_FLOW: AtomicUsize = AtomicUsize::new(0);

    fn block_containing(needle: &str) -> &'static str {
        let mut rest = README;
        while let Some(start) = rest.find("```sh\n") {
            let after_open = &rest[start + "```sh\n".len()..];
            let end = after_open.find("\n```").expect("closed shell block");
            let block = &after_open[..end];
            if block.contains(needle) {
                return block;
            }
            rest = &after_open[end + "\n```".len()..];
        }
        panic!("README shell block containing {needle:?}");
    }

    fn run_block(
        block: &str,
        fail_match: Option<&str>,
        fail_code: &str,
    ) -> (Output, Vec<String>, PathBuf) {
        let unique = NEXT_FLOW.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("nagi-readme-flow-{}-{unique}", std::process::id()));
        let host_projects = root.join("host-projects");
        fs::create_dir_all(&host_projects).unwrap();
        let log = root.join("cargo.log");
        let cargo = root.join("cargo");
        fs::write(
            &cargo,
            r#"#!/bin/sh
printf '%s\n' "$*" >> "$NAGI_README_CARGO_LOG"
if [ "$1" = init ]; then
  last=
  for arg in "$@"; do last="$arg"; done
  mkdir -p "$last/src"
fi
if [ "$1" = build ] && [ -n "${NAGI_README_REQUIRE_MANIFEST:-}" ] \
  && [ ! -f manifest.json ]; then
  printf '%s\n' 'embedded manifest.json is missing' >&2
  exit 97
fi
if [ -n "${NAGI_README_FAIL_MATCH:-}" ]; then
  case "$*" in
    *"$NAGI_README_FAIL_MATCH"*) exit "$NAGI_README_FAIL_CODE" ;;
  esac
fi
"#,
        )
        .unwrap();
        let mut permissions = fs::metadata(&cargo).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&cargo, permissions).unwrap();

        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap();
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(block)
            .current_dir(repo_root)
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    root.display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .env("NAGI_HOST_PROJECTS", &host_projects)
            .env("NAGI_README_CARGO_LOG", &log);
        if block.contains("NAGI_HOST_PROJECTS") {
            command.env("NAGI_README_REQUIRE_MANIFEST", "1");
        }
        if let Some(fail_match) = fail_match {
            command
                .env("NAGI_README_FAIL_MATCH", fail_match)
                .env("NAGI_README_FAIL_CODE", fail_code);
        }
        let output = command.output().unwrap();
        let calls = if log.exists() {
            fs::read_to_string(&log)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect()
        } else {
            Vec::new()
        };
        (output, calls, root)
    }

    #[test]
    fn readme_examples_stop_on_generation_and_validation_failures() {
        let separate = block_containing("NAGI_HOST_PROJECTS");
        let (output, calls, root) = run_block(separate, Some("hello-nagi-package"), "42");
        fs::remove_dir_all(root).unwrap();
        assert_eq!(output.status.code(), Some(42));
        assert!(calls.iter().any(|call| call.contains("hello-nagi-package")));
        assert!(
            !calls.iter().any(|call| call.contains("manifest validate")),
            "{calls:?}"
        );

        let (output, calls, root) = run_block(separate, Some("build --locked --offline"), "41");
        fs::remove_dir_all(root).unwrap();
        assert_eq!(output.status.code(), Some(41));
        assert!(calls
            .iter()
            .any(|call| call.contains("build --locked --offline")));
        assert!(!calls.iter().any(|call| call.contains("hello-nagi-package")));
        assert!(!calls.iter().any(|call| call.contains("manifest validate")));

        let staged = block_containing("build-hello");
        let (output, calls, root) = run_block(staged, Some("--stage"), "42");
        fs::remove_dir_all(root).unwrap();
        assert_eq!(output.status.code(), Some(42));
        assert!(calls.iter().any(|call| call.contains("--stage")));
        assert!(!calls.iter().any(|call| call.contains("manifest validate")));
        assert!(!calls.iter().any(|call| call.contains("build-hello")));

        let (output, calls, root) = run_block(staged, Some("manifest validate"), "43");
        fs::remove_dir_all(root).unwrap();
        assert_eq!(output.status.code(), Some(43));
        assert!(calls.iter().any(|call| call.contains("manifest validate")));
        assert!(!calls.iter().any(|call| call.contains("build-hello")));
    }

    #[test]
    fn readme_success_flows_reach_validation_and_packaging() {
        let separate = block_containing("NAGI_HOST_PROJECTS");
        let (output, calls, root) = run_block(separate, None, "0");
        fs::remove_dir_all(root).unwrap();
        assert!(output.status.success());
        assert!(calls
            .iter()
            .any(|call| call.contains("build --locked --offline")));
        assert!(calls.iter().any(|call| call.contains("manifest validate")));

        let staged = block_containing("build-hello");
        let (output, calls, root) = run_block(staged, None, "0");
        fs::remove_dir_all(root).unwrap();
        assert!(output.status.success());
        assert!(calls.iter().any(|call| call.contains("manifest validate")));
        assert!(calls.iter().any(|call| call.contains("build-hello")));
    }
}
