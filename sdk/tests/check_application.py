"""Check application@1 regeneration and public C and Rust clients on the host."""

import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[2]
BINDINGS = {
    "rust/application.rs": "sdk/rust/src/generated.rs",
    "c/nagi_sdk.h": "sdk/c/include/nagi_sdk.h",
    "c/nagi_sdk.c": "sdk/c/src/nagi_sdk.c",
}


def run(*args, cwd=ROOT):
    subprocess.run(args, cwd=cwd, check=True)


def rustc_for_checkout():
    configured = os.environ.get("RUSTC")
    if configured:
        return configured
    rustup = shutil.which("rustup")
    if rustup is None:
        return "rustc"
    return subprocess.run(
        [rustup, "which", "rustc"],
        cwd=ROOT,
        check=True,
        stdout=subprocess.PIPE,
        text=True,
    ).stdout.strip()


def main():
    rustc = rustc_for_checkout()
    with tempfile.TemporaryDirectory(prefix="nagi-application-") as directory:
        output = Path(directory).resolve()
        if output.is_relative_to(ROOT):
            raise SystemExit("Choose a temporary directory outside the checkout.")
        run(
            "cargo", "run", "--locked", "--offline", "-p", "nagi-idl", "--",
            "generate", "idl/application.nidl", output,
        )
        for generated, checked_in in BINDINGS.items():
            if (output / generated).read_bytes() != (ROOT / checked_in).read_bytes():
                raise SystemExit(f"FAIL {checked_in} differs from nagi-idl output")

        client = output / "application-test"
        shutil.copyfile(ROOT / "sdk/c/tests/application.c", output / "application-test.c")
        run(
            *shlex.split(os.environ.get("CC", "cc")),
            "-std=c11", "-Wall", "-Wextra", "-Werror", "-UNDEBUG",
            "-Ic", "c/nagi_sdk.c", "application-test.c",
            "-o", client,
            cwd=output,
        )
        run(client, cwd=output)
        run(
            rustc,
            "--edition=2021", "--crate-name", "nagi_application_binding",
            "--crate-type", "lib", "rust/application.rs",
            cwd=output,
        )
        build = subprocess.run(
            ["cargo", "build", "--locked", "--offline", "-p", "nagi-sdk", "--lib", "--message-format=json"],
            cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True,
        )
        sdk_libraries = [
            Path(filename)
            for line in build.stdout.splitlines()
            for message in [json.loads(line)]
            if message["reason"] == "compiler-artifact"
            and message["target"]["name"] == "nagi_sdk"
            for filename in message["filenames"]
            if filename.endswith(".rlib")
        ]
        if len(sdk_libraries) != 1:
            raise SystemExit("FAIL expected exactly one compiled nagi-sdk library")
        sdk_library = sdk_libraries[0]
        rust_client = output / "application-test-rust"
        client_source = output / "application-test.rs"
        shutil.copyfile(ROOT / "sdk/rust/tests/application.rs", client_source)
        run(
            rustc, "--edition=2021", "--test", client_source,
            "--extern", f"nagi_sdk={sdk_library}",
            "-L", f"dependency={sdk_library.parent / 'deps'}",
            "-o", rust_client, cwd=output,
        )
        run(rust_client, cwd=output)
    print("PASS application@1 generated bindings and C/Rust host clients")


if __name__ == "__main__":
    main()
