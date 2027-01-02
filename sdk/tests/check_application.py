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
APPLICATION_V1_FIXTURE = ROOT / "sdk/fixtures/application-v1.contract"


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


def read_fixture():
    values = {}
    for raw in APPLICATION_V1_FIXTURE.read_text().splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        key, separator, value = line.partition("=")
        if not separator or not key or key in values:
            raise SystemExit(f"FAIL malformed or duplicate fixture line: {raw}")
        values[key] = value
    return values


def check_c_fixture(output, fixture):
    presentation = {
        "compact": "NAGI_PRESENTATION_COMPACT",
        "medium": "NAGI_PRESENTATION_MEDIUM",
        "expanded": "NAGI_PRESENTATION_EXPANDED",
    }[fixture["presentation_class"]]
    driver = output / "application-fixture.c"
    driver.write_text(
        "#include \"nagi_sdk.h\"\n"
        "#include <inttypes.h>\n"
        "#include <stdio.h>\n"
        "int main(void) {\n"
        f"  const nagi_application_t app = nagi_application_open(\n"
        f"      (nagi_app_id_t){{UINT64_C({fixture['app_id']})}},\n"
        f"      (nagi_app_session_id_t){{UINT64_C({fixture['session_id']})}});\n"
        f"  nagi_presentation_context_t context = {{\n"
        f"      .logical_width = {fixture['logical_width']},\n"
        f"      .logical_height = {fixture['logical_height']},\n"
        f"      .dpi = {fixture['dpi']},\n"
        f"      .touch = {int(fixture['touch'] == 'true')},\n"
        f"      .keyboard = {int(fixture['keyboard'] == 'true')},\n"
        f"      .pointer = {int(fixture['pointer'] == 'true')},\n"
        f"      .class_id = {presentation}}};\n"
        "  nagi_surface_id_t surface = {0};\n"
        "  nagi_node_id_t node = {0};\n"
        "  int result = nagi_application_surface(&app, context, &surface, &node);\n"
        "  printf(\"%u %d %016\" PRIx64 \" %016\" PRIx64\n"
        "         \" %016\" PRIx64 \" %016\" PRIx64 \"\\n\",\n"
        "         (unsigned)NAGI_APPLICATION_SERVICE_VERSION, result,\n"
        "         app.app_id.value, app.session_id.value,\n"
        "         surface.value, node.value);\n"
        "  return 0;\n"
        "}\n"
    )
    executable = output / "application-fixture"
    run(
        *shlex.split(os.environ.get("CC", "cc")),
        "-std=c11", "-Wall", "-Wextra", "-Werror", "-UNDEBUG",
        "-Ic", "c/nagi_sdk.c", str(driver),
        "-o", str(executable),
        cwd=output,
    )
    observed = subprocess.check_output([executable], cwd=ROOT, text=True).strip()
    expected = " ".join([
        str(int(fixture["version"], 0)),
        "0",
        f"{int(fixture['app_id'], 0):016x}",
        f"{int(fixture['session_id'], 0):016x}",
        f"{int(fixture['surface_id'], 0):016x}",
        f"{int(fixture['node_id'], 0):016x}",
    ])
    if observed != expected:
        raise SystemExit(
            f"FAIL C generated bindings changed application@1 fixture: "
            f"expected {expected!r}, got {observed!r}"
        )


def check_unversioned_idl_change_is_rejected(output):
    original = (ROOT / "idl/application.nidl").read_text(encoding="utf-8")
    modified = original.replace("logical_width: u16", "logical_width: u32", 1)
    if original == modified:
        raise SystemExit("FAIL expected application@1 logical_width declaration")
    drifted_idl = output / "changed-application.nidl"
    drifted_idl.write_text(modified, encoding="utf-8")
    rejected_output = output / "rejected"
    result = subprocess.run(
        ["cargo", "run", "--locked", "--offline", "-p", "nagi-idl", "--",
         "generate", drifted_idl, rejected_output],
        cwd=ROOT, capture_output=True, text=True,
    )
    if (
        result.returncode != 2
        or "IDL differs from the frozen application@1 declaration" not in result.stderr
        or rejected_output.exists()
    ):
        raise SystemExit("FAIL changed application@1 must be rejected before generating bindings")


def main():
    fixture = read_fixture()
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

        check_unversioned_idl_change_is_rejected(output)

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
        check_c_fixture(output, fixture)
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
        client_source = output / "sdk/rust/tests/application.rs"
        client_source.parent.mkdir(parents=True)
        fixture_directory = output / "sdk/fixtures"
        fixture_directory.mkdir()
        shutil.copyfile(APPLICATION_V1_FIXTURE, fixture_directory / APPLICATION_V1_FIXTURE.name)
        shutil.copyfile(ROOT / "sdk/rust/tests/application.rs", client_source)
        run(
            rustc, "--edition=2021", "--test", client_source,
            "--extern", f"nagi_sdk={sdk_library}",
            "-L", f"dependency={sdk_library.parent / 'deps'}",
            "-o", rust_client, cwd=output,
        )
        run(rust_client, cwd=output)
    print("PASS application@1 generated bindings and C/Rust host clients with the shared fixture")


if __name__ == "__main__":
    main()
