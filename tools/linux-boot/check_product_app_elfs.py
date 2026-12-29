#!/usr/bin/env python3
"""Build the std Linux product apps and check that PID 1 can start them.

The release PID 1 refuses an executable whose entry point is not inside an
executable PT_LOAD segment. Issue #1095 was such a build: the C runtime start
file was not linked, so the entry point was 0. This script builds each std
product app with the flags of the main boot image (build_main_image.py) and
runs .github/scripts/check_static_product_elf.py on the result. The standalone
Terminal product executable uses the same flags and is checked here too.

On an x86_64 Linux host it also starts each app without the Desktop surface.
The app must reach its own main and exit with an error status, not a signal.

This is a pull request check, not a release build: nothing is signed, packaged
or booted. Login is no_std with its own entry point and is not covered here.
Files is covered by the "Build and inspect the Linux product Files ELF" step
in ci.yml.
"""

from __future__ import annotations

import argparse
import os
import platform
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from build_main_image import APPS, TOOLCHAIN, cargo_build, run  # noqa: E402

COVERED_ELSEWHERE = ("login.xapp", "files.xapp")
CHECKER = Path(".github/scripts/check_static_product_elf.py")
START_TIMEOUT_SECONDS = 30
TERMINAL_BINARY = "nagi-terminal-product"
TERMINAL_MISSING_SURFACE = "nagi-terminal: inherited surface fd 3:"


def checked_apps():
    return [app for app in APPS if app[0] not in COVERED_ELSEWHERE]


def executable_recipes():
    for _, _, manifest, binary, features in checked_apps():
        yield manifest, binary, features
    yield "user/nagi-terminal/Cargo.toml", TERMINAL_BINARY, "linux-product-entry"


def app_environment(environ, sysroot: str, host: str, target_dir: Path) -> dict[str, str]:
    """Build settings of the std apps in build_main_image.build_executables."""
    env = {key: value for key, value in environ.items() if "RUSTFLAGS" not in key}
    env.update(
        CARGO_TARGET_DIR=str(target_dir),
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=f"{sysroot}/lib/rustlib/{host}/bin/rust-lld",
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C relocation-model=static",
        CARGO_PROFILE_RELEASE_OPT_LEVEL="z",
        CARGO_PROFILE_RELEASE_PANIC="abort",
        CARGO_PROFILE_RELEASE_LTO="true",
        CARGO_PROFILE_RELEASE_STRIP="true",
        CARGO_PROFILE_RELEASE_CODEGEN_UNITS="1",
    )
    return env


def rustc_output(*arguments: str) -> str:
    return run(["rustc", f"+{TOOLCHAIN}", *arguments], capture_output=True, text=True).stdout


def host_triple(version: str) -> str:
    return next(line.removeprefix("host: ") for line in version.splitlines()
                if line.startswith("host: "))


def start_failure(command, expected_diagnostic: str | None = None) -> str | None:
    """Start one app without its surface; return why the result is wrong."""
    try:
        # close_fds (the default) leaves fd 3 and 4 closed in the child.
        result = subprocess.run([str(part) for part in command], stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                timeout=START_TIMEOUT_SECONDS)
    except subprocess.TimeoutExpired:
        return f"still running after {START_TIMEOUT_SECONDS} seconds without a surface"
    output = result.stdout.decode(errors="replace")
    print(output.rstrip())
    if result.returncode < 0:
        return f"ended by signal {-result.returncode}"
    if result.returncode == 0:
        return "reported success without a surface"
    if expected_diagnostic and not any(
        line.startswith(expected_diagnostic) for line in output.splitlines()
    ):
        return "exited without the expected startup diagnostic"
    return None


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("repo", type=Path)
    parser.add_argument("target_dir", type=Path)
    args = parser.parse_args(argv)
    repo = args.repo.resolve()

    env = app_environment(os.environ, rustc_output("--print", "sysroot").strip(),
                          host_triple(rustc_output("-vV")), args.target_dir.resolve())
    can_start = platform.system() == "Linux" and platform.machine() == "x86_64"
    failures = []
    for manifest, binary, features in executable_recipes():
        executable = cargo_build(repo, manifest, binary, features, env)
        checked = subprocess.run([sys.executable, "-I", repo / CHECKER, binary, executable])
        if checked.returncode != 0:
            failures.append(f"{binary}: PID 1 would refuse this executable")
        elif can_start:
            expected = TERMINAL_MISSING_SURFACE if binary == TERMINAL_BINARY else None
            reason = start_failure([executable, "--locale", "en-US"], expected)
            if reason:
                failures.append(f"{binary}: {reason}")
            else:
                print(f"{binary}: reached main and exited with an error status")
        else:
            print(f"{binary}: not started (needs an x86_64 Linux host)")
    for failure in failures:
        print(failure, file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
