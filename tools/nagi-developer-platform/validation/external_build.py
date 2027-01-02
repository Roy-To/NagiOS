#!/usr/bin/env python3
"""Build, test and package the generated Level 0 template outside the repository.

The real generator writes the template into a private temporary directory with the
SDK pinned to a full commit SHA. Cargo then tests it with a fixed argument vector,
the resolved packages are compared with the public SDK crates, and Stage 1 checks
the generated Manifest. Only then is the static Linux executable built, checked and
passed to the real `nagi-pkg`, whose unsigned package is read back and compared.

By default the commit comes from a temporary Git repository that holds only the
public SDK crates of this checkout, so nothing is downloaded and an undeclared
dependency on the rest of Nagi fails the build. `--rev SHA` fetches that commit from
the real SDK repository instead.

`--library-only` checks the default library template, which has no executable. The
executable is never run. Signing, installation and launch on Nagi are not attempted.
Host results are not Nagi target acceptance.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile

import generated_check
import payload
import validate

REPO = validate.REPO
# The complete public SDK: nagi-sdk and the one crate it depends on.
SDK_CRATES = {"nagi-sdk": "sdk/rust", "nagi-model": "crates/nagi-model"}
PROJECT = "level-zero"
LIBRARY, EXECUTABLE = "host-contract-library", "linux-static-executable"
MAX_OUTPUT = 1_048_576
MAX_DETAIL = 2000


class StepFailed(Exception):
    def __init__(self, reason, status="failed", detail=""):
        super().__init__(reason)
        self.reason, self.status, self.detail = reason, status, detail


def _environment(scratch):
    """An allowlist, so caller settings cannot redirect or alter the build."""
    env = {name: os.environ[name] for name in ("PATH", "CARGO_BUILD_JOBS") if name in os.environ}
    rustup = os.environ.get("RUSTUP_HOME") or str(Path.home() / ".rustup")
    toolchain = re.search(r'(?m)^channel = "([^"]+)"$',
                          (REPO / "rust-toolchain.toml").read_text(encoding="utf-8"))
    env.update(HOME=str(scratch / "home"), CARGO_HOME=str(scratch / "cargo"), RUSTUP_HOME=rustup,
               TMPDIR=str(scratch), LC_ALL="C", CARGO_TERM_COLOR="never",
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_TERMINAL_PROMPT="0")
    if toolchain:
        # A missing toolchain is an error here, not a reason to download one.
        env.update(RUSTUP_TOOLCHAIN=toolchain[1], RUSTUP_AUTO_INSTALL="0")
    return env


def _step(reason, command, cwd, env, scratch, timeout, cancel):
    done = validate._run(command, cwd, timeout, cancel, output_limit=MAX_OUTPUT, env=env)
    if done["status"] == "exited" and done["exit_code"] == 0:
        return done["stdout"].decode("utf-8", "replace")
    detail = done["stderr"].decode("utf-8", "replace")
    for path in {str(scratch), str(REPO), str(Path.home())}:
        detail = detail.replace(path, "<path>")
    status = "failed" if done["status"] in ("exited", "output_limit", "io_error") else done["status"]
    raise StepFailed(reason, status, detail[-MAX_DETAIL:])


def _snapshot(scratch, env, timeout, cancel):
    """Commit only the public SDK crates to a new repository and return (path, SHA)."""
    snapshot = scratch / "sdk-snapshot"
    for relative in SDK_CRATES.values():
        shutil.copytree(REPO / relative, snapshot / relative, symlinks=True,
                        ignore=shutil.ignore_patterns("target"))
    for arguments in (["init", "--quiet"], ["add", "--all", "--force"],
                      ["-c", "user.name=ndp", "-c", "user.email=ndp@example.invalid",
                       "commit", "--quiet", "--message", "Public SDK snapshot"]):
        _step("sdk_snapshot_failed", ["git", *arguments], snapshot, env, scratch, timeout, cancel)
    revision = _step("sdk_snapshot_failed", ["git", "rev-parse", "HEAD"], snapshot, env,
                     scratch, timeout, cancel)
    return snapshot, revision.strip()


def _check_packages(metadata, reference, revision):
    """Every package except the template must be an SDK crate from the pinned commit."""
    source = "git+{0}?rev={1}#{1}".format(reference["git"], revision)
    packages = {(item["name"], item["source"]) for item in json.loads(metadata)["packages"]}
    if packages != {(PROJECT, None), *((name, source) for name in SDK_CRATES)}:
        raise StepFailed("unexpected_dependency")


def _target_installed(target, project, env, scratch, timeout, cancel):
    libraries = _step("toolchain_query_failed",
                      ["rustc", "--print", "target-libdir", "--target", target],
                      project, env, scratch, timeout, cancel)
    return any(Path(libraries.strip()).glob("libstd-*.rlib"))


def _build_payload(project, target, env, scratch, timeout, cancel):
    if not _target_installed(target, project, env, scratch, timeout, cancel):
        # Never downloaded here: the developer or CI prepares the toolchain.
        raise StepFailed("rust_target_unavailable", "unavailable", target)
    _step("payload_build_failed",
          ["cargo", "build", "--release", "--locked", "--offline", "--target", target,
           "--bin", PROJECT], project, env, scratch, timeout, cancel)
    path = project / "target/{}/release/{}".format(target, PROJECT)
    problem = payload.payload_problem(path.read_bytes())
    if problem:
        raise StepFailed(problem)
    return path


def package(manifest, executable, output, env, scratch, timeout, cancel=None):
    """Build an unsigned package with the real `nagi-pkg` and read it back."""
    def tool(reason, *arguments):
        return _step(reason, [str(validate.VALIDATOR), *map(str, arguments)], scratch, env,
                     scratch, timeout, cancel)

    tool("package_build_failed", "build", manifest, executable, output)
    info = json.loads(tool("package_readback_failed", "info", "--json", output))
    # Compares every byte with a second encoding of the same two inputs.
    tool("package_readback_failed", "compare", manifest, executable, output)
    source = json.loads(manifest.read_text(encoding="utf-8"))
    expected = {"id": source["id"], "version": source["version"],
                "entry": source["entrypoint"]["target"].rpartition("/")[2],
                "payload_bytes": executable.stat().st_size,
                "signature_bytes": 0, "grant_count": 0}
    if any(info.get(name) != value for name, value in expected.items()):
        raise StepFailed("package_readback_failed")
    return {**expected, "package_bytes": output.stat().st_size}


def check_external(revision=None, timeout=300, cancel=None, library_only=False):
    result = {"stage": 2, "check": "external_template_build", "scope": "host_build_only",
              "sdk_source": "local_snapshot" if revision is None else "git",
              "profile": LIBRARY if library_only else EXECUTABLE, "built": False,
              "tests": "not_run", "manifest": "not_run", "payload": "not_run",
              "package": "not_run", "signed": False, "target_acceptance": "not_run"}
    if library_only:
        result["package_reason"] = "no_entrypoint_payload"
    if revision is not None and re.fullmatch("[0-9a-f]{40}", revision) is None:
        return {**result, "status": "failed", "reason": "full_sdk_commit_sha_required"}
    if not 0 < timeout <= 900:
        return {**result, "status": "failed", "reason": "invalid_timeout"}
    if shutil.which("cargo") is None or shutil.which("git") is None:
        return {**result, "status": "unavailable", "reason": "cargo_or_git_unavailable"}
    generator = generated_check.load_generator()
    contract = generator.contract_module.load_contract()
    reference = contract["externalSdkReference"]
    with tempfile.TemporaryDirectory(prefix="nagi-ndp-external-") as directory:
        scratch = Path(directory).resolve()
        if REPO in scratch.parents:
            return {**result, "status": "failed", "reason": "scratch_inside_repository"}
        step = None
        try:
            env = _environment(scratch)
            projects = scratch / "projects"
            for path in (projects, scratch / "home", scratch / "cargo"):
                path.mkdir()
            if revision is None:
                snapshot, revision = _snapshot(scratch, env, timeout, cancel)
                # Cargo.toml keeps the real URL; only this process maps it to the snapshot.
                env.update(CARGO_NET_GIT_FETCH_WITH_CLI="true", GIT_CONFIG_COUNT="1",
                           GIT_CONFIG_KEY_0="url.{}.insteadOf".format(snapshot.as_uri()),
                           GIT_CONFIG_VALUE_0=reference["git"])
            generator.generate(dict(generated_check.DEFAULT_INPUTS, output_dir=PROJECT,
                                    sdk_rev=revision, profile=result["profile"]), projects)
            project = projects / PROJECT
            _step("build_failed", ["cargo", "build", "--lib"], project, env, scratch,
                  timeout, cancel)
            metadata = _step("metadata_failed",
                             ["cargo", "metadata", "--format-version", "1", "--locked", "--offline"],
                             project, env, scratch, timeout, cancel)
            _check_packages(metadata, reference, revision)
            result["built"] = True
            step = "tests"
            _step("tests_failed", ["cargo", "test", "--lib", "--locked", "--offline"], project,
                  env, scratch, timeout, cancel)
            result["tests"] = "passed"
            step = None
            manifest = validate.validate(project, generated_check.MANIFEST_NAME, cancel=cancel)
            result.update(status=manifest["status"], reason=manifest["reason"],
                          manifest=manifest["status"])
            # An unaccepted Manifest stops here: no executable and no package.
            if library_only or manifest["status"] != "passed":
                return result
            step = "payload"
            executable = _build_payload(project, contract["profiles"][EXECUTABLE]["rustTarget"],
                                        env, scratch, timeout, cancel)
            result["payload"] = "passed"
            step = "package"
            result["package_info"] = package(project / generated_check.MANIFEST_NAME, executable,
                                             scratch / (PROJECT + ".xapp"), env, scratch,
                                             timeout, cancel)
            result.update(package="passed", reason="package_verified")
        except generator.GenerationError as error:
            return {**result, "status": "failed", "reason": "generation_failed",
                    "detail": error.code}
        except StepFailed as error:
            return {**result, **({step: error.status} if step else {}), "status": error.status,
                    "reason": error.reason, "detail": error.detail}
        except (OSError, ValueError):
            return {**result, **({step: "failed"} if step else {}), "status": "failed",
                    "reason": "io_error"}
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rev", metavar="SHA",
                        help="fetch the SDK from its Git repository at this full commit SHA")
    parser.add_argument("--timeout", type=float, default=300, help="seconds for each step")
    parser.add_argument("--library-only", action="store_true",
                        help="check the default library template and stop before packaging")
    args = parser.parse_args(argv)
    try:
        result = check_external(args.rev, args.timeout, library_only=args.library_only)
    except KeyboardInterrupt:
        result = {"status": "cancelled", "reason": "cancelled"}
    print(json.dumps(result, sort_keys=True, ensure_ascii=False))
    return {"passed": 0, "unavailable": 2, "not_run": 3, "timeout": 124,
            "cancelled": 130}.get(result["status"], 1)


if __name__ == "__main__":
    sys.exit(main())
