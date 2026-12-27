use std::fs;
use std::path::Path;

fn run_fixture_git(
    root: &Path,
    args: &[&str],
    injected_environment: &[(&str, std::ffi::OsString)],
) -> String {
    let empty_global_config = root
        .parent()
        .unwrap_or(root)
        .join(".nagi-empty-global-gitconfig");
    if !empty_global_config.exists() {
        fs::write(&empty_global_config, b"").expect("create empty fixture git config");
    }
    let mut command = std::process::Command::new("git");
    command.args([
        "-c",
        "user.name=Nagi Test",
        "-c",
        "user.email=nagi@example.test",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.hooksPath=.git/hooks",
    ]);
    command.current_dir(root);
    // Apply these first to model inherited contamination; the sanitizer below
    // must remove them without changing the test process environment.
    for (key, value) in injected_environment {
        command.env(key, value);
    }
    let inherited_git_keys = std::env::vars_os()
        .map(|(key, _)| key)
        .filter(|key| {
            key.to_string_lossy()
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("GIT_"))
        })
        .collect::<Vec<_>>();
    for key in inherited_git_keys {
        command.env_remove(key);
    }
    for (key, _) in injected_environment {
        command.env_remove(key);
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &empty_global_config)
        .args(args);
    let output = command.output().expect("run fixture git");
    let succeeded = output.status.success();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8(output.stdout).expect("fixture git output is UTF-8");
    let _ = fs::remove_file(&empty_global_config);
    assert!(succeeded, "git {args:?}: {stderr}");
    stdout.trim().to_owned()
}

use nagi_cli::commands::{
    execute, parse_command, Command, EXIT_CONFIG_ERROR, EXIT_SUCCESS, EXIT_USAGE,
};
use nagi_cli::config::load_toolchain_requirements;
use nagi_cli::doctor::{
    run_doctor, run_doctor_with_requirements, CommandEvidence, DoctorPolicy, HostProbe,
    OvmfEvidence, SystemProbe, ToolchainRequirements,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OvmfMode {
    Missing,
    Compatible,
    Mismatch,
}

#[derive(Debug)]
struct StaticProbe {
    commands: Vec<&'static str>,
    ovmf_mode: OvmfMode,
    bad_output: bool,
    exit_code: Option<i32>,
}

impl Default for StaticProbe {
    fn default() -> Self {
        Self {
            commands: Vec::new(),
            ovmf_mode: OvmfMode::Missing,
            bad_output: false,
            exit_code: None,
        }
    }
}

impl HostProbe for StaticProbe {
    fn command(&self, candidates: &[&str], _args: &[&str]) -> Option<CommandEvidence> {
        let candidate = candidates
            .iter()
            .find(|candidate| self.commands.contains(candidate))?;
        let output = if self.bad_output {
            "some unrelated program 0.1.0"
        } else {
            canned_version(candidate)
        };
        Some(CommandEvidence {
            path: format!("test://{candidate}"),
            exit_code: Some(self.exit_code.unwrap_or(0)),
            output: output.to_owned(),
        })
    }

    fn ovmf(&self) -> Option<OvmfEvidence> {
        match self.ovmf_mode {
            OvmfMode::Missing => None,
            OvmfMode::Compatible => Some(OvmfEvidence::new(
                "test://edk2-x86_64-code.fd",
                "test://edk2-i386-vars.fd",
            )),
            OvmfMode::Mismatch => Some(OvmfEvidence::new(
                "test://OVMF_CODE_4M.fd",
                "test://OVMF_VARS.fd",
            )),
        }
    }
}

fn canned_version(candidate: &str) -> &'static str {
    if candidate.starts_with("git") {
        "git version 2.54.0"
    } else if candidate.starts_with("rustc") {
        "rustc 1.90.0-nightly (test 2025-07-31)"
    } else if candidate.starts_with("cargo") {
        "cargo 1.90.0-nightly (test 2025-07-31)"
    } else if candidate.starts_with("rustup") {
        "rustup 1.28.2"
    } else if candidate.starts_with("clang") {
        "clang version 23.1.1"
    } else if candidate.starts_with("ld.lld") || candidate.starts_with("lld-link") {
        "LLD 23.1.1"
    } else if candidate.starts_with("qemu") {
        "QEMU emulator version 11.1.0"
    } else if candidate.starts_with("cmake") {
        "cmake version 4.4.3"
    } else if candidate.starts_with("meson") {
        "1.12.0"
    } else if candidate.starts_with("ninja") {
        "1.12.1"
    } else {
        "Python 3.12.10"
    }
}

#[test]
fn parses_the_linux_developer_command_surface() {
    let commands = [
        ("doctor", Command::Doctor),
        ("diagnostics", Command::Diagnostics),
        ("verify", Command::Verify),
        ("smoke", Command::Smoke),
        ("fetch", Command::Fetch),
        ("build", Command::Build),
        ("run", Command::Run),
        ("test", Command::Test),
        ("clean", Command::Clean),
        ("fmt", Command::Fmt),
        ("lint", Command::Lint),
    ];

    for (name, expected) in commands {
        assert_eq!(parse_command(&[name.to_owned()]).unwrap(), expected);
    }
    assert_eq!(
        parse_command(&["dev".into(), "status".into()]).unwrap(),
        Command::Dev
    );
}

fn host_cli_output(args: &[&str]) -> std::process::Output {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repository root");
    let binary = option_env!("CARGO_BIN_EXE_nagi-bootstrap")
        .or(option_env!("CARGO_BIN_EXE_nagi"))
        .expect("host CLI binary");
    std::process::Command::new(binary)
        .args(args)
        .current_dir(root)
        .env("SOURCE_DATE_EPOCH", "1780272000")
        .output()
        .expect("run host CLI")
}

#[test]
fn legal_delegation_preserves_json_and_error_exit_status() {
    assert_eq!(parse_command(&["legal".into()]).unwrap(), Command::Legal);
    let help = host_cli_output(&["legal", "--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("nagi-legal"));
    let unknown = host_cli_output(&["legal", "unsupported"]);
    assert_eq!(unknown.status.code(), Some(EXIT_USAGE));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unsupported command"));
    let invalid = host_cli_output(&["legal", "scan", "--format", "invalid"]);
    assert_eq!(invalid.status.code(), Some(EXIT_USAGE));
    let missing = host_cli_output(&[
        "legal",
        "diff",
        "--before",
        "absent.json",
        "--after",
        "absent.json",
    ]);
    assert!(!missing.status.success());
    let scan = host_cli_output(&["legal", "scan", "--json"]);
    assert!(
        scan.status.success(),
        "{}",
        String::from_utf8_lossy(&scan.stderr)
    );
    let inventory: serde_json::Value = serde_json::from_slice(&scan.stdout)
        .expect("delegated stdout is JSON without a PASS prefix");
    assert!(inventory["components"].is_array());
}

#[test]
fn delegated_legal_outputs_are_deterministic_and_notice_remains_a_candidate() {
    let output_dir = std::env::temp_dir().join(format!("nagi-legal-cli-{}", std::process::id()));
    fs::create_dir_all(&output_dir).expect("create output directory");
    let inventory = output_dir.join("inventory.json");
    let sbom_a = output_dir.join("a.spdx.json");
    let sbom_b = output_dir.join("b.spdx.json");
    let notice = output_dir.join("NOTICE.candidate.md");
    for args in [
        vec!["legal", "scan", "--output", inventory.to_str().unwrap()],
        vec!["legal", "check"],
        vec!["legal", "sbom", "--output", sbom_a.to_str().unwrap()],
        vec!["legal", "sbom", "--output", sbom_b.to_str().unwrap()],
        vec!["legal", "notice", "--output", notice.to_str().unwrap()],
        vec![
            "legal",
            "diff",
            "--before",
            inventory.to_str().unwrap(),
            "--after",
            inventory.to_str().unwrap(),
        ],
    ] {
        let output = host_cli_output(&args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_eq!(fs::read(&sbom_a).unwrap(), fs::read(&sbom_b).unwrap());
    let spdx: serde_json::Value = serde_json::from_slice(&fs::read(&sbom_a).unwrap()).unwrap();
    assert_eq!(spdx["spdxVersion"], "SPDX-2.3");
    assert!(fs::read_to_string(&notice)
        .unwrap()
        .to_lowercase()
        .contains("candidate"));
    for file in [&sbom_a, &notice] {
        let content = fs::read_to_string(file).unwrap();
        assert!(
            !content.contains(output_dir.to_str().unwrap()),
            "private output path leaked"
        );
    }
    fs::remove_dir_all(output_dir).expect("remove output fixture");
}

#[test]
fn fingerprint_binary_and_library_dispatch_fail_closed_for_missing_artifacts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap();
    let args = [
        "dev",
        "fingerprint",
        "--artifact",
        "missing=out/host-test-does-not-exist.bin",
    ];
    let library = execute(&args.map(str::to_owned), root, &StaticProbe::default());
    assert_ne!(library.exit_code, EXIT_SUCCESS);
    assert_eq!(
        host_cli_output(&args).status.code(),
        Some(library.exit_code)
    );
}

#[test]
fn acceptance_runner_is_nested_under_the_existing_test_command() {
    assert_eq!(
        parse_command(&["test".into(), "--acceptance".into()]).unwrap(),
        Command::Acceptance
    );
    assert_eq!(parse_command(&["test".into()]).unwrap(), Command::Test);
    assert!(parse_command(&["test".into(), "--unknown".into()]).is_err());
}

#[test]
fn acceptance_list_uses_the_registry_and_rejects_unregistered_milestones() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let args = ["test", "--acceptance", "--list", "--milestone", "M0"].map(str::to_owned);
    let result = nagi_cli::commands::execute(&args, root, &SystemProbe::default());
    assert_eq!(result.exit_code, EXIT_SUCCESS);
    assert_eq!(result.lines.len(), 2);
    assert!(result
        .lines
        .iter()
        .all(|line| line.contains("\tM0\t") && line.contains("\thost\t")));

    let args = ["test", "--acceptance", "--list", "--milestone", "M17"].map(str::to_owned);
    let result = nagi_cli::commands::execute(&args, root, &SystemProbe::default());
    assert_eq!(result.exit_code, EXIT_USAGE);
    assert!(result.lines[0].contains("no registered cases match"));
}

#[test]
fn rejects_unknown_commands_with_usage_exit_code() {
    let error = parse_command(&["unknown".to_owned()]).unwrap_err();

    assert_eq!(error.exit_code(), EXIT_USAGE);
}

#[test]
fn dev_requires_a_subcommand_and_rejects_unknown_dev_actions() {
    assert_eq!(
        parse_command(&["dev".to_owned()]).unwrap_err().exit_code(),
        EXIT_USAGE
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let error = nagi_cli::development::execute(&["unknown".into()], root).unwrap_err();
    assert_eq!(error.exit_code(), EXIT_USAGE);
}

#[test]
fn dev_status_resume_and_verify_read_the_registered_workstream() {
    // Exercise every branch case regardless of the caller's checkout or CI merge ref.
    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let fixture = Fixture(std::env::temp_dir().join(format!(
        "nagi-dev-cli-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("fixture timestamp")
            .as_nanos()
    )));
    let root = &fixture.0;
    fs::create_dir(root).expect("create isolated repository");
    let git = |args: &[&str]| run_fixture_git(root, args, &[]);
    git(&[
        "init",
        "--initial-branch=codex/integration-next-phase",
        "--template=",
    ]);
    let registry_path = root.join(".dev/workstreams.json");
    let state_path = root.join(".dev/workstreams/integration-next-phase/state.json");
    fs::create_dir_all(state_path.parent().unwrap()).expect("create fixture workstream");
    fs::write(
        &registry_path,
        include_bytes!("../../../.dev/workstreams.json"),
    )
    .expect("write fixture registry");
    fs::write(
        &state_path,
        include_bytes!("../../../.dev/workstreams/integration-next-phase/state.json"),
    )
    .expect("write fixture state");
    git(&["add", ".dev"]);
    git(&["commit", "-m", "test fixture"]);
    let head = git(&["rev-parse", "HEAD"]);

    let status = nagi_cli::development::execute(&["status".into()], root)
        .expect("registered workstream status");
    assert!(status
        .iter()
        .any(|line| line.starts_with("Workstream: integration-next-phase (")));
    assert!(status
        .iter()
        .any(|line| line == "Branch: codex/integration-next-phase"));
    assert!(status.iter().any(|line| line == &format!("HEAD: {head}")));
    let resume = nagi_cli::development::execute(&["resume".into()], root).expect("resume summary");
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).expect("read tracked fixture state"))
            .expect("parse tracked fixture state");
    assert!(resume.iter().any(|line| line == "Worktree: clean"));
    assert!(resume.iter().any(|line| line.starts_with(&format!(
        "Last verified commit: {} (",
        state["last_verified"]["commit_sha"].as_str().unwrap()
    ))));
    let expected_action = format!("Next action: {}", state["next_action"].as_str().unwrap());
    assert!(resume.contains(&expected_action));
    let verify = nagi_cli::development::execute(&["verify".into()], root)
        .expect("state and registry validation");
    assert!(verify[0].starts_with("PASS development state:"));
    assert!(verify[0].contains("1 state files validated"));

    fs::remove_file(&state_path).expect("remove current workstream state from fixture");
    let error = nagi_cli::development::execute(&["verify".into()], root)
        .expect_err("verify must reject a missing state on the registered current branch");
    assert_eq!(error.exit_code(), nagi_cli::commands::EXIT_CONFIG_ERROR);
    assert!(error
        .to_string()
        .contains("registered current workstream `integration-next-phase` has no state file"));
    let error = nagi_cli::development::execute(&["resume".into()], root)
        .expect_err("resume must reject a missing state on the registered current branch");
    assert_eq!(error.exit_code(), nagi_cli::commands::EXIT_CONFIG_ERROR);
    assert!(
        error.to_string().contains("cannot resolve state file"),
        "{error}"
    );
    git(&[
        "restore",
        "--",
        ".dev/workstreams/integration-next-phase/state.json",
    ]);
    let resumed = nagi_cli::development::execute(&["resume".into()], root)
        .expect("resume from restored tracked state");
    assert_eq!(resumed, resume);

    for args in [
        ["checkout", "-b", "codex/unregistered-fixture"],
        ["checkout", "--detach", "HEAD"],
    ] {
        git(&args);
        for action in ["status", "resume"] {
            let error = nagi_cli::development::execute(&[action.into()], root)
                .expect_err("unregistered branches cannot guess their workstream");
            assert_eq!(error.exit_code(), nagi_cli::commands::EXIT_CONFIG_ERROR);
            assert!(error.to_string().contains("is not registered"));
        }
        let verify = nagi_cli::development::execute(&["verify".into()], root)
            .expect("verify validates registry and states independently of branch registration");
        assert!(verify[0].starts_with("PASS development state:"));
    }

    git(&["checkout", "codex/integration-next-phase"]);
    for path in [&state_path, &registry_path] {
        let valid = fs::read(path).expect("read valid fixture");
        fs::write(path, b"{").expect("corrupt fixture JSON");
        for action in ["status", "resume", "verify"] {
            let error = nagi_cli::development::execute(&[action.into()], root)
                .expect_err("malformed state and registry must be rejected");
            assert_eq!(error.exit_code(), nagi_cli::commands::EXIT_CONFIG_ERROR);
            assert!(error.to_string().contains("invalid JSON"));
        }
        fs::write(path, valid).expect("restore valid fixture");
    }
}

#[test]
fn fixture_git_ignores_inherited_repository_environment() {
    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let fixture = Fixture(std::env::temp_dir().join(format!(
        "nagi-dev-cli-git-env-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )));
    fs::create_dir_all(&fixture.0).unwrap();
    let outer = fixture.0.join("outer");
    let scratch = fixture.0.join("scratch");
    fs::create_dir(&outer).unwrap();
    fs::create_dir(&scratch).unwrap();
    run_fixture_git(
        &outer,
        &["init", "--initial-branch=main", "--template="],
        &[],
    );
    fs::write(outer.join("sentinel"), b"outer repository").unwrap();
    run_fixture_git(&outer, &["add", "sentinel"], &[]);
    run_fixture_git(&outer, &["commit", "-m", "outer sentinel"], &[]);
    let outer_head = run_fixture_git(&outer, &["rev-parse", "HEAD"], &[]);
    let outer_index = fs::read(outer.join(".git/index")).unwrap();
    let outer_config = fs::read(outer.join(".git/config")).unwrap();

    run_fixture_git(
        &scratch,
        &[
            "init",
            "--initial-branch=codex/integration-next-phase",
            "--template=",
        ],
        &[],
    );
    fs::write(outer.join("candidate.txt"), b"outer-only candidate").unwrap();
    fs::write(scratch.join("candidate.txt"), b"scratch-only candidate").unwrap();
    let git_environment_before = std::env::vars_os()
        .filter(|(key, _)| {
            key.to_string_lossy()
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("GIT_"))
        })
        .collect::<Vec<_>>();
    let injected = [
        ("GIT_DIR", outer.join(".git").into_os_string()),
        ("GIT_WORK_TREE", outer.clone().into_os_string()),
        ("GIT_INDEX_FILE", outer.join(".git/index").into_os_string()),
        (
            "GIT_OBJECT_DIRECTORY",
            outer.join(".git/objects").into_os_string(),
        ),
        (
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            outer.join(".git/objects").into_os_string(),
        ),
        ("GIT_CONFIG_COUNT", "1".into()),
        ("GIT_CONFIG_KEY_0", "core.hooksPath".into()),
        (
            "GIT_CONFIG_VALUE_0",
            outer.join("unsafe-hooks").into_os_string(),
        ),
    ];
    run_fixture_git(&scratch, &["add", "candidate.txt"], &injected);
    assert_eq!(
        run_fixture_git(&outer, &["rev-parse", "HEAD"], &[]),
        outer_head
    );
    assert_eq!(fs::read(outer.join(".git/index")).unwrap(), outer_index);
    assert_eq!(fs::read(outer.join(".git/config")).unwrap(), outer_config);
    assert_eq!(
        run_fixture_git(&outer, &["status", "--porcelain"], &[]),
        "?? candidate.txt"
    );
    assert_eq!(
        run_fixture_git(&scratch, &["status", "--porcelain"], &[]),
        "A  candidate.txt"
    );
    assert_eq!(
        std::env::vars_os()
            .filter(|(key, _)| {
                key.to_string_lossy()
                    .get(..4)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("GIT_"))
            })
            .collect::<Vec<_>>(),
        git_environment_before,
        "fixture setup must not mutate process-global Git environment"
    );

    let registry_path = scratch.join(".dev/workstreams.json");
    let state_path = scratch.join(".dev/workstreams/integration-next-phase/state.json");
    fs::create_dir_all(state_path.parent().unwrap()).unwrap();
    fs::write(
        &registry_path,
        include_bytes!("../../../.dev/workstreams.json"),
    )
    .unwrap();
    fs::write(
        &state_path,
        include_bytes!("../../../.dev/workstreams/integration-next-phase/state.json"),
    )
    .unwrap();
    run_fixture_git(&scratch, &["add", ".dev"], &[]);
    run_fixture_git(&scratch, &["commit", "-m", "fixture workstream"], &[]);
    let status = nagi_cli::development::execute(&["status".into()], &scratch)
        .expect("production status path reads the isolated fixture repository");
    assert!(status
        .iter()
        .any(|line| line == "Branch: codex/integration-next-phase"));
}

#[test]
fn x86_64_host_commands_use_the_workspace() {
    for command in ["build", "test", "clippy"] {
        let args = nagi_cli::commands::host_workspace_args_for_arch(command, "x86_64");
        assert!(args.contains(&"--workspace"));
        assert!(args.contains(&"--locked"));
    }
}

#[test]
fn host_clippy_command_keeps_warning_deny_boundary() {
    let args = nagi_cli::commands::host_workspace_args_for_arch("clippy", "x86_64");
    assert!(args.windows(2).any(|pair| pair == ["--", "-D"]));
    assert_eq!(args.last(), Some(&"warnings"));
}

#[test]
fn format_commands_match_ci_source_scope_without_vendored_servo() {
    let commands = nagi_cli::commands::host_format_commands();
    assert_eq!(commands.len(), 3);

    let (cargo, workspace_args) = &commands[0];
    assert_eq!(*cargo, "cargo");
    assert_eq!(workspace_args.first(), Some(&"fmt"));
    assert!(!workspace_args.contains(&"--all"));
    for package in [
        "nagi-cli",
        "nagi-idl",
        "nagi-abi",
        "nagi-model",
        "libnagi",
        "nagi-net",
        "nagi-pal",
        "nagi-posix",
        "nagi-audio",
        "nagi-history",
        "nagi-model-manager",
        "nagi-search",
        "nagi-ai",
        "nagi-init",
        "nagi-package",
        "nagi-sdk",
    ] {
        assert!(workspace_args
            .windows(2)
            .any(|pair| pair == ["--package", package]));
    }
    assert!(workspace_args.ends_with(&["--", "--check"]));

    assert_eq!(
        commands[1],
        (
            "cargo",
            vec![
                "fmt",
                "--manifest-path",
                "tools/nagi-pkg/Cargo.toml",
                "--",
                "--check"
            ]
        )
    );
    assert_eq!(
        commands[2],
        ("rustfmt", vec!["--check", "user/nagi-albert/src/lib.rs"])
    );
    assert!(commands
        .iter()
        .flat_map(|(_, args)| args)
        .all(|arg| !arg.contains("third_party/servo")));
}

#[test]
fn arm64_host_commands_select_only_host_compatible_packages() {
    let host_packages = [
        "nagi-cli",
        "nagi-idl",
        "nagi-abi",
        "nagi-model",
        "nagi-audio",
        "nagi-history",
        "nagi-package",
        "nagi-model-manager",
        "nagi-search",
        "nagi-ai",
    ];

    for command in ["build", "test", "clippy"] {
        let args = nagi_cli::commands::host_workspace_args_for_arch(command, "aarch64");
        assert_eq!(args.first(), Some(&command));
        assert!(!args.contains(&"--workspace"));
        assert!(args.contains(&"--locked"));
        for package in host_packages {
            assert!(args.windows(2).any(|pair| pair == ["--package", package]));
        }
        for target_only_package in ["libnagi", "nagi-net", "nagi-pal", "nagi-posix", "nagi-init"] {
            assert!(!args
                .windows(2)
                .any(|pair| pair == ["--package", target_only_package]));
        }
    }

    let clippy = nagi_cli::commands::host_workspace_args_for_arch("clippy", "aarch64");
    assert!(clippy.contains(&"--all-targets"));
    assert!(clippy.windows(2).any(|pair| pair == ["--", "-D"]));
    assert_eq!(clippy.last(), Some(&"warnings"));
}

#[test]
fn rejects_unexpected_arguments_for_every_command() {
    for name in [
        "doctor",
        "diagnostics",
        "verify",
        "smoke",
        "fetch",
        "build",
        "run",
        "test",
        "clean",
        "fmt",
        "lint",
    ] {
        let error = parse_command(&[name.to_owned(), "unexpected".to_owned()]).unwrap_err();
        assert_eq!(error.exit_code(), EXIT_USAGE, "{name}");
    }
}

#[test]
fn diagnostics_commands_validate_modes_and_options() {
    assert_eq!(
        parse_command(&[
            "verify".into(),
            "--scope".into(),
            "diagnostics".into(),
            "--format".into(),
            "json".into(),
        ])
        .unwrap(),
        Command::Verify
    );
    assert_eq!(
        parse_command(&["diagnostics".into(), "--json".into()]).unwrap(),
        Command::Diagnostics
    );
    assert_eq!(
        parse_command(&[
            "smoke".into(),
            "--host-only".into(),
            "--format".into(),
            "json".into()
        ])
        .unwrap(),
        Command::Smoke
    );
    for args in [
        vec!["verify".into(), "--format".into(), "xml".into()],
        vec!["verify".into(), "--scope".into(), "".into()],
        vec!["smoke".into(), "--vm".into(), "--host-only".into()],
        vec!["diagnostics".into(), "--unknown".into()],
        vec![
            "verify".into(),
            "--json".into(),
            "--format".into(),
            "json".into(),
        ],
    ] {
        assert_eq!(parse_command(&args).unwrap_err().exit_code(), EXIT_USAGE);
    }
}

#[test]
fn focused_diagnostics_verification_emits_a_machine_report() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let result = execute(
        &[
            "verify".into(),
            "--scope".into(),
            "diagnostics".into(),
            "--format".into(),
            "json".into(),
        ],
        root,
        &StaticProbe::default(),
    );
    assert_eq!(
        result.exit_code,
        EXIT_SUCCESS,
        "{}",
        result.lines.join("\n")
    );
    let report: serde_json::Value = serde_json::from_str(&result.lines.join("\n")).unwrap();
    assert_eq!(report["outcome"], "PASS");
    assert_eq!(report["requested_scope"], "diagnostics");
    assert_eq!(report["checks"][0]["evidence_kind"], "HOST");
}

#[test]
fn report_output_messages_escape_control_characters_in_paths() {
    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let fixture = Fixture(std::env::temp_dir().join(format!(
        "nagi-cli-report-output-controls-{}",
        std::process::id()
    )));

    #[cfg(unix)]
    {
        std::fs::create_dir_all(&fixture.0).expect("create report fixture directory");
        let report_name = "report\nPASS-\u{1b}[2J-\u{2028}.json";
        let report = fixture.0.join(report_name);

        let success = execute(
            &[
                "verify".into(),
                "--scope".into(),
                "diagnostics".into(),
                "--format".into(),
                "json".into(),
                "--output".into(),
                report.to_string_lossy().into_owned(),
            ],
            root,
            &StaticProbe::default(),
        );
        assert_eq!(success.exit_code, EXIT_SUCCESS);
        assert!(report.is_file());
        for line in &success.lines {
            assert!(!line
                .chars()
                .any(|character| character.is_control()
                    || matches!(character, '\u{2028}' | '\u{2029}')));
        }
        assert!(success
            .lines
            .join("\n")
            .contains("report\\nPASS-\\u{1b}[2J-\\u{2028}.json"));
    }

    let failed_output = fixture
        .0
        .join("missing")
        .join("report\nFAIL-\u{1b}[3J-\u{2029}.json");
    let failed = execute(
        &[
            "verify".into(),
            "--scope".into(),
            "diagnostics".into(),
            "--format".into(),
            "json".into(),
            "--output".into(),
            failed_output.to_string_lossy().into_owned(),
        ],
        root,
        &StaticProbe::default(),
    );
    assert_eq!(failed.exit_code, EXIT_CONFIG_ERROR);
    for line in &failed.lines {
        assert!(!line.chars().any(
            |character| character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')
        ));
    }
    assert!(failed
        .lines
        .join("\n")
        .contains("report\\nFAIL-\\u{1b}[3J-\\u{2029}.json"));
}

#[test]
fn registered_workstream_validator_reports_verified_state() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let result = execute(
        &[
            "verify".into(),
            "--scope".into(),
            "workstreams".into(),
            "--format".into(),
            "json".into(),
        ],
        root,
        &StaticProbe::default(),
    );
    assert_eq!(
        result.exit_code,
        EXIT_SUCCESS,
        "{}",
        result.lines.join("\n")
    );
    let report: serde_json::Value = serde_json::from_str(&result.lines.join("\n")).unwrap();
    assert_eq!(report["outcome"], "PASS");
    assert_eq!(report["checks"][0]["status"], "PASS");
    assert_eq!(report["checks"][0]["evidence_kind"], "HOST");
    assert_eq!(report["checks"][0]["id"], "workstream-state-registry");
    assert!(report["checks"][0]["summary"]
        .as_str()
        .unwrap()
        .contains("state files validated"));
}

#[test]
fn diagnostics_bundle_is_local_and_versioned() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let result = execute(
        &[
            "diagnostics".into(),
            "--scope".into(),
            "diagnostics".into(),
            "--format".into(),
            "json".into(),
        ],
        root,
        &StaticProbe::default(),
    );
    assert_eq!(
        result.exit_code,
        EXIT_SUCCESS,
        "{}",
        result.lines.join("\n")
    );
    let report: serde_json::Value = serde_json::from_str(&result.lines.join("\n")).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["verification"]["outcome"], "PASS");
    assert_eq!(
        report["events"][0]["event_code"],
        "DIAGNOSTICS.REPORT_CREATED"
    );
}

#[test]
fn complete_probe_report_passes_and_reports_every_dependency() {
    let probe = StaticProbe {
        commands: vec![
            "git",
            "rustc",
            "cargo",
            "rustup",
            "clang",
            "ld.lld",
            "qemu-system-x86_64",
            "cmake",
            "meson",
            "ninja",
            "python",
        ],
        ovmf_mode: OvmfMode::Compatible,
        bad_output: false,
        exit_code: None,
    };

    let report = run_doctor(&probe, DoctorPolicy::Strict);

    assert_eq!(report.exit_code, EXIT_SUCCESS);
    assert_eq!(report.checks.len(), 12);
    assert!(report.checks.iter().all(|check| check.is_pass()));
}

#[test]
fn doctor_recognizes_python3_without_a_python_alias() {
    let probe = StaticProbe {
        commands: vec![
            "git",
            "rustc",
            "cargo",
            "rustup",
            "clang",
            "ld.lld",
            "qemu-system-x86_64",
            "cmake",
            "meson",
            "ninja",
            "python3",
        ],
        ovmf_mode: OvmfMode::Compatible,
        bad_output: false,
        exit_code: None,
    };

    let report = run_doctor(&probe, DoctorPolicy::Strict);

    assert_eq!(report.exit_code, EXIT_SUCCESS);
    assert!(report.checks.iter().any(|check| {
        check.name == "Python" && check.is_pass() && check.detail.contains("python3")
    }));
}

#[test]
fn configured_minimums_are_enforced_by_the_doctor() {
    let probe = StaticProbe {
        commands: vec!["clang"],
        ..StaticProbe::default()
    };
    let requirements = ToolchainRequirements {
        llvm_min_version: (24, 0, 0),
        ..ToolchainRequirements::default()
    };

    let report = run_doctor_with_requirements(&probe, DoctorPolicy::Strict, &requirements);

    assert_eq!(report.exit_code, nagi_cli::commands::EXIT_DOCTOR_FAILURE);
    assert!(report
        .checks
        .iter()
        .any(|check| check.name == "LLVM/Clang" && check.is_fail()));
}

#[test]
fn project_manifest_supplies_the_pinned_host_requirements() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");

    let requirements = load_toolchain_requirements(root).expect("valid host requirements");

    assert_eq!(requirements.llvm_min_version, (19, 0, 0));
    assert_eq!(requirements.lld_min_version, (17, 0, 0));
    assert_eq!(requirements.qemu_min_version, (8, 0, 0));
    assert_eq!(requirements.python_min_version, (3, 10, 0));
    assert!(requirements
        .ovmf_pairs
        .iter()
        .any(|(code, vars)| { code == "edk2-x86_64-code.fd" && vars == "edk2-i386-vars.fd" }));
}

#[test]
fn strict_probe_report_fails_after_reporting_all_missing_dependencies() {
    let report = run_doctor(&StaticProbe::default(), DoctorPolicy::Strict);

    assert_eq!(report.exit_code, nagi_cli::commands::EXIT_DOCTOR_FAILURE);
    assert_eq!(report.checks.len(), 12);
    assert!(report.checks.iter().all(|check| check.is_fail()));
}

#[test]
fn allow_missing_probe_report_warns_without_hiding_missing_dependencies() {
    let report = run_doctor(&StaticProbe::default(), DoctorPolicy::AllowMissing);

    assert_eq!(report.exit_code, EXIT_SUCCESS);
    assert_eq!(report.checks.len(), 12);
    assert!(report.checks.iter().all(|check| check.is_warn()));
}

#[test]
fn wrong_program_output_is_not_a_pass() {
    let probe = StaticProbe {
        commands: vec!["clang"],
        bad_output: true,
        ..StaticProbe::default()
    };

    let report = run_doctor(&probe, DoctorPolicy::Strict);

    assert_eq!(report.exit_code, nagi_cli::commands::EXIT_DOCTOR_FAILURE);
    assert!(report
        .checks
        .iter()
        .any(|check| check.name == "LLVM/Clang" && check.is_fail()));
}

#[test]
fn nonzero_tool_exit_is_not_a_pass() {
    let probe = StaticProbe {
        commands: vec!["qemu-system-x86_64"],
        exit_code: Some(1),
        ..StaticProbe::default()
    };

    let report = run_doctor(&probe, DoctorPolicy::Strict);

    assert_eq!(report.exit_code, nagi_cli::commands::EXIT_DOCTOR_FAILURE);
    assert!(report
        .checks
        .iter()
        .any(|check| check.name == "QEMU" && check.is_fail()));
}

#[test]
fn an_incomplete_ovmf_pair_is_not_a_pass() {
    let probe = StaticProbe {
        commands: vec![
            "git",
            "rustc",
            "cargo",
            "rustup",
            "clang",
            "ld.lld",
            "qemu-system-x86_64",
            "cmake",
            "meson",
            "ninja",
            "python",
        ],
        ovmf_mode: OvmfMode::Missing,
        ..StaticProbe::default()
    };

    let report = run_doctor(&probe, DoctorPolicy::Strict);

    assert_eq!(report.exit_code, nagi_cli::commands::EXIT_DOCTOR_FAILURE);
    assert!(report
        .checks
        .iter()
        .any(|check| check.name == "OVMF CODE/VARS" && check.is_fail()));
}

#[test]
fn mismatched_ovmf_families_are_not_a_pass() {
    let probe = StaticProbe {
        ovmf_mode: OvmfMode::Mismatch,
        ..StaticProbe::default()
    };

    let report = run_doctor(&probe, DoctorPolicy::Strict);

    assert_eq!(report.exit_code, nagi_cli::commands::EXIT_DOCTOR_FAILURE);
    assert!(report
        .checks
        .iter()
        .any(|check| check.name == "OVMF CODE/VARS" && check.is_fail()));
}

#[test]
fn unreadable_or_non_executable_tool_is_not_a_pass() {
    let directory = std::env::temp_dir().join(format!("nagi-doctor-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("temp directory");
    let fake = directory.join("qemu-system-x86_64");
    fs::write(&fake, b"not an executable").expect("fake tool");

    let probe = SystemProbe::from_path(directory.as_os_str().to_owned());
    let report = run_doctor(&probe, DoctorPolicy::Strict);
    let _ = fs::remove_dir_all(&directory);

    assert_eq!(report.exit_code, nagi_cli::commands::EXIT_DOCTOR_FAILURE);
    assert!(report
        .checks
        .iter()
        .any(|check| check.name == "QEMU" && check.is_fail()));
}

#[test]
fn repository_paths_are_not_used_by_probe_contract() {
    let report = run_doctor(&StaticProbe::default(), DoctorPolicy::AllowMissing);

    assert!(report
        .checks
        .iter()
        .all(|check| !Path::new(check.detail.as_str()).is_absolute()));
}

#[test]
fn formal_nagi_logo_asset_matches_the_boot_contract() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let asset = fs::read_to_string(root.join("assets/nagi/nagi_logo_formal.svg"))
        .expect("formal Nagi logo asset");

    assert!(asset.contains("<svg"));
    assert!(asset.contains("nagiGrad"));
    assert!(asset.contains("M36 49.5C51.5 66.4"));
}

#[test]
fn withdrawn_custom_kernel_commands_return_usage_errors() {
    for name in ["image", "shell", "gui", "desktop", "login", "m17", "m30"] {
        let error = parse_command(&[name.into()]).unwrap_err();
        assert_eq!(error.exit_code(), EXIT_USAGE);
        assert!(error.to_string().contains("unknown command"));
    }
}
