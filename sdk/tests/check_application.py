"""Check application@1 regeneration and public C and Rust clients on the host."""

import os
from pathlib import Path
import shlex
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[2]
BINDINGS = {
    "rust/application.rs": "sdk/rust/src/generated.rs",
    "c/nagi_sdk.h": "sdk/c/include/nagi_sdk.h",
    "c/nagi_sdk.c": "sdk/c/src/nagi_sdk.c",
}


def run(*args):
    subprocess.run(args, cwd=ROOT, check=True)


def main():
    with tempfile.TemporaryDirectory(prefix="nagi-application-") as directory:
        output = Path(directory)
        run(
            "cargo", "run", "--locked", "-p", "nagi-idl", "--",
            "generate", "idl/application.nidl", output,
        )
        for generated, checked_in in BINDINGS.items():
            if (output / generated).read_bytes() != (ROOT / checked_in).read_bytes():
                raise SystemExit(f"FAIL {checked_in} differs from nagi-idl output")

        client = output / "application-test"
        run(
            *shlex.split(os.environ.get("CC", "cc")),
            "-std=c11", "-Wall", "-Wextra", "-Werror", "-UNDEBUG",
            "-Isdk/c/include", "sdk/c/src/nagi_sdk.c", "sdk/c/tests/application.c",
            "-o", client,
        )
        run(client)
        run("cargo", "test", "--locked", "-p", "nagi-sdk", "--test", "application")
    print("PASS application@1 generated bindings and C/Rust host clients")


if __name__ == "__main__":
    main()
