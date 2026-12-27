"""Build and package the portable Hello Nagi sample in a separate workspace."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[2]
SAMPLE = ROOT / "samples/hello-nagi"
PACKAGE_CLI = ROOT / "tools/nagi-pkg/Cargo.toml"


def cargo_run(manifest, *args, cwd):
    return subprocess.run(
        ["cargo", "run", "--quiet", "--locked", "--offline", "--manifest-path", manifest, *args],
        cwd=cwd,
        check=True,
        stdout=subprocess.PIPE,
        text=True,
    ).stdout.strip()


def validated_app_id(manifest, project):
    spec = json.loads(manifest.read_text(encoding="utf-8"))
    revision = spec["sdkContractVersion"]
    report = cargo_run(PACKAGE_CLI, "--", "manifest", "validate", manifest, cwd=project)
    validation, _, sdk_identity = report.rpartition(" AppId=")
    sdk_id, _, sdk_version = sdk_identity.partition(" ")
    if (
        not validation.startswith("PASS nagi-pkg manifest validate: ")
        or not sdk_id.isascii()
        or not sdk_id.isdecimal()
        or sdk_version != f"sdk={revision['major']}.{revision['minor']}"
    ):
        raise SystemExit(f"Unexpected SDK validation report for {manifest.name}: {report}")
    return sdk_id


def build_external_sample(project):
    shutil.copytree(SAMPLE / "src", project / "src")
    for name in ("Cargo.lock", "manifest.json", "manifest-v1.json"):
        shutil.copyfile(SAMPLE / name, project / name)
    manifest = project / "Cargo.toml"
    original = (SAMPLE / "Cargo.toml").read_text(encoding="utf-8")
    sdk_dependency = 'nagi-sdk = { path = "../../sdk/rust" }'
    if original.count(sdk_dependency) != 1:
        raise SystemExit("Expected one sample dependency on the checked-in public SDK.")
    sdk_path = json.dumps(str(ROOT / "sdk/rust"), ensure_ascii=False)
    manifest.write_text(
        original.replace(sdk_dependency, f"nagi-sdk = {{ path = {sdk_path} }}"),
        encoding="utf-8",
    )

    metadata = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked",
         "--offline", "--manifest-path", manifest],
        cwd=project,
        check=True,
        stdout=subprocess.PIPE,
        text=True,
    )
    workspace = json.loads(metadata.stdout)
    [sample] = workspace["packages"]
    if Path(workspace["workspace_root"]).resolve() != project:
        raise SystemExit("Cargo did not use the external directory as its workspace.")
    if Path(sample["manifest_path"]).resolve() != manifest:
        raise SystemExit("Cargo did not load the copied sample manifest.")
    dependencies = sample["dependencies"]
    if len(dependencies) != 1:
        raise SystemExit("Expected exactly one dependency on the public SDK.")
    [sdk] = dependencies
    if (sdk["name"], sdk["kind"], sdk["source"], sdk.get("path")) != (
        "nagi-sdk", None, None, str(ROOT / "sdk/rust")
    ):
        raise SystemExit("Expected Cargo to resolve the checked-in public SDK.")

    sdk_manifest = project / "manifest-v1.json"
    spec = json.loads(sdk_manifest.read_text(encoding="utf-8"))
    if spec["entrypoint"]["kind"] != "portable" or spec["requestedCapabilities"]:
        raise SystemExit("Expected a portable sample that declares no capabilities.")
    executable = (project / spec["entrypoint"]["target"]).resolve()
    if not executable.is_relative_to(project):
        raise SystemExit("Expected the sample entrypoint to be inside the workspace.")
    cargo_run(manifest, "--bin", "hello-nagi-package", "--", executable, cwd=project)
    payload = executable.read_bytes()
    staged = project / "staged sample"
    cargo_run(manifest, "--bin", "hello-nagi-package", "--", "--stage", staged, cwd=project)
    if (staged / "hello.napp").read_bytes() != payload:
        raise SystemExit("The staged sample payload differs from the external build.")
    source_manifest = (project / "manifest.json").read_bytes()
    if (staged / "manifest.json").read_bytes() != source_manifest:
        raise SystemExit("The staged SDK manifest differs from the embedded sample manifest.")

    if len(payload) < 8 or payload[:5] != b"NAPP\x01":
        raise SystemExit("The external sample did not emit a version 1 NAPP payload.")
    if payload[5] != 1:
        raise SystemExit("The NAPP sample did not emit the supported print operation.")
    body_length = int.from_bytes(payload[6:8], "little")
    if body_length == 0 or body_length != len(payload) - 8:
        raise SystemExit("The NAPP print body is empty or does not match its declared length.")

    sdk_id = validated_app_id(sdk_manifest, project)
    if validated_app_id(staged / "manifest.json", project) != sdk_id:
        raise SystemExit("The staged and external manifests have different AppIds.")

    package = project / "hello.xapp"
    report = cargo_run(PACKAGE_CLI, "--", "build-hello", executable, package, cwd=project)
    packaging, _, package_id = report.rpartition(" AppId=")
    if not packaging.startswith("PASS nagi-pkg build: ") or package_id != sdk_id:
        raise SystemExit(f"Unexpected package build report for AppId {sdk_id}: {report}")
    report = cargo_run(PACKAGE_CLI, "--", "info", package, cwd=project)
    expected = f"{spec['id']} {spec['version']} {executable.stat().st_size}"
    if report != expected:
        raise SystemExit(f"Unexpected package info: {report}; expected {expected}.")
    return payload, package.read_bytes()


def verify_readme_with_parent_workspace(parent, expected_payload, expected_package):
    parent.mkdir()
    manifest = parent / "Cargo.toml"
    workspace = b'[workspace]\nmembers = []\nresolver = "2"\n'
    manifest.write_bytes(workspace)

    blocks = (ROOT / "sdk/README.md").read_text(encoding="utf-8").split("```sh\n")
    [example] = [
        block.split("\n```", 1)[0]
        for block in blocks[1:]
        if "NAGI_HOST_PROJECTS" in block.split("\n```", 1)[0]
    ]
    subprocess.run(
        ["/bin/sh", "-c", example],
        cwd=ROOT,
        env={**os.environ, "NAGI_HOST_PROJECTS": str(parent)},
        check=True,
        stdout=subprocess.PIPE,
        text=True,
    )
    if manifest.read_bytes() != workspace or (parent / "Cargo.lock").exists():
        raise SystemExit("The README example modified the surrounding Cargo workspace.")

    [sample] = parent.glob("hello-nagi.*")
    if (sample / "bin/hello-nagi.napp").read_bytes() != expected_payload:
        raise SystemExit("The README example built a different portable payload.")
    if (sample / "hello-nagi.xapp").read_bytes() != expected_package:
        raise SystemExit("The README example built a different XAPP package.")
    if not (sample / "Cargo.lock").is_file():
        raise SystemExit("Expected the README example to use its own Cargo lockfile.")


def main():
    with tempfile.TemporaryDirectory(prefix="nagi-hello-external-") as directory:
        root = Path(directory).resolve()
        if root.is_relative_to(ROOT):
            raise SystemExit("Choose a temporary directory outside the checkout.")

        first_payload, first_package = build_external_sample(root / "first")
        second_payload, second_package = build_external_sample(root / "second build")
        if first_payload != second_payload or first_package != second_package:
            raise SystemExit("The external builds produced different NAPP or XAPP bytes.")

        verify_readme_with_parent_workspace(root / "parent workspace", first_payload, first_package)

    print("PASS external portable sample validation and independent NAPP/XAPP readback")


if __name__ == "__main__":
    main()
