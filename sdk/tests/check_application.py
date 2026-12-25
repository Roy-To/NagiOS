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
APPLICATION_V1_FIXTURE = ROOT / "sdk/fixtures/application-v1.contract"


def run(*args):
    subprocess.run(args, cwd=ROOT, check=True)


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
        "  printf(\"%d %016\" PRIx64 \" %016\" PRIx64\n"
        "         \" %016\" PRIx64 \" %016\" PRIx64 \"\\n\",\n"
        "         result, app.app_id.value, app.session_id.value,\n"
        "         surface.value, node.value);\n"
        "  return 0;\n"
        "}\n"
    )
    executable = output / "application-fixture"
    run(
        *shlex.split(os.environ.get("CC", "cc")),
        "-std=c11", "-Wall", "-Wextra", "-Werror", "-UNDEBUG",
        "-Isdk/c/include", "sdk/c/src/nagi_sdk.c", str(driver),
        "-o", str(executable),
    )
    observed = subprocess.check_output([executable], cwd=ROOT, text=True).strip()
    expected = " ".join([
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


def main():
    fixture = read_fixture()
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
        check_c_fixture(output, fixture)
        run("cargo", "test", "--locked", "-p", "nagi-sdk", "--test", "application")
    print("PASS application@1 generated bindings and shared C/Rust fixture")


if __name__ == "__main__":
    main()
