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
        run_block_with_projects(block, fail_match, fail_code, None)
    }

    fn run_block_with_projects(
        block: &str,
        fail_match: Option<&str>,
        fail_code: &str,
        projects_override: Option<&Path>,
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
if [ "$1" = add ] && [ -n "${NAGI_README_REQUIRE_MANIFEST:-}" ] \
  && ! grep -Fxq '[workspace]' Cargo.toml; then
  printf '%s\n' 'external sample is missing its own workspace' >&2
  exit 96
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

        if projects_override.is_some() {
            let mktemp = root.join("mktemp");
            fs::write(
                &mktemp,
                "#!/bin/sh\nprintf 'mktemp called\\n' >> \"$NAGI_README_CARGO_LOG\"\nexit 98\n",
            )
            .unwrap();
            fs::set_permissions(&mktemp, fs::Permissions::from_mode(0o755)).unwrap();
        }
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
            .env(
                "NAGI_HOST_PROJECTS",
                projects_override.unwrap_or(&host_projects),
            )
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

        let (output, calls, root) = run_block(separate, Some("manifest validate"), "43");
        fs::remove_dir_all(root).unwrap();
        assert_eq!(output.status.code(), Some(43));
        assert!(!calls.iter().any(|call| call.contains("build-hello")));
        assert!(!calls
            .iter()
            .any(|call| call.contains("info hello-nagi.xapp")));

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
    fn separate_project_reports_a_package_error_before_attempting_readback() {
        let separate = block_containing("NAGI_HOST_PROJECTS");
        let last_steps = |calls: &[String]| {
            calls
                .iter()
                .filter_map(|call| {
                    let (_, args) = call.split_once(" -- ")?;
                    Some(args.to_owned())
                })
                .collect::<Vec<_>>()
        };
        let validation = "manifest validate manifest-v1.json";
        let pack = "build-hello bin/hello-nagi.napp hello-nagi.xapp";
        let readback = "info hello-nagi.xapp";
        for (failed, code, expected) in [
            (pack, "44", vec![validation, pack]),
            (readback, "45", vec![validation, pack, readback]),
        ] {
            let (output, calls, root) = run_block(separate, Some(failed), code);
            fs::remove_dir_all(root).unwrap();
            assert_eq!(output.status.code(), Some(code.parse().unwrap()));
            let steps = last_steps(&calls);
            assert_eq!(
                steps.first().map(String::as_str),
                Some("bin/hello-nagi.napp")
            );
            assert_eq!(&steps[1..], expected, "{calls:?}");
        }
    }

    #[test]
    fn separate_project_rejects_a_checkout_directory_before_creating_any_files() {
        let separate = block_containing("NAGI_HOST_PROJECTS");
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap();
        for directory in [Path::new("."), root, Path::new(env!("CARGO_MANIFEST_DIR"))] {
            let (output, calls, scratch) =
                run_block_with_projects(separate, None, "0", Some(directory));
            fs::remove_dir_all(scratch).unwrap();
            assert_eq!(output.status.code(), Some(2), "{directory:?}: {calls:?}");
            assert!(calls.is_empty());
        }

        let alias_root = std::env::temp_dir().join(format!(
            "nagi-readme-alias-{}-{}",
            std::process::id(),
            NEXT_FLOW.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&alias_root).unwrap();
        let alias = alias_root.join("checkout alias");
        std::os::unix::fs::symlink(root, &alias).unwrap();
        let (output, calls, scratch) = run_block_with_projects(separate, None, "0", Some(&alias));
        fs::remove_dir_all(scratch).unwrap();
        fs::remove_dir_all(alias_root).unwrap();
        assert_eq!(output.status.code(), Some(2), "{calls:?}");
        assert!(calls.is_empty());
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
        assert!(calls.iter().any(|call| call.contains("build-hello")));
        assert!(calls
            .iter()
            .any(|call| call.contains("info hello-nagi.xapp")));

        let staged = block_containing("build-hello");
        let (output, calls, root) = run_block(staged, None, "0");
        fs::remove_dir_all(root).unwrap();
        assert!(output.status.success());
        assert!(calls.iter().any(|call| call.contains("manifest validate")));
        assert!(calls.iter().any(|call| call.contains("build-hello")));
    }
}
