"""Build one development A/B pair with a shared throwaway trust anchor and Data."""

from dataclasses import dataclass
import json
from pathlib import Path
import re
import shutil
import subprocess

from build_main_image import APPS, SELECTION_DOMAIN, BuiltinAppFixture, Signer, build, sha256
from main_image_evidence import DIGEST, evidence, system_app_packages
from system_ab_bundle import verified_payload, verify_bundle


@dataclass(frozen=True)
class SystemPair:
    a: Path
    b: Path
    a_identity: dict
    b_identity: dict
    public_key: bytes
    data_selection: bytes
    data: Path


def read_system_packages(bundle: Path) -> dict[str, bytes]:
    expected = sorted(name for name, *_ in APPS)
    present = {name for name in system_app_packages(bundle) if name.endswith(".xapp")}
    if present != set(expected):
        raise ValueError("A/B System image differs from the fixed bootstrap package set")
    packages = {}
    for name in expected:
        raw = subprocess.run(
            ["debugfs", "-R", f"cat /{name}", bundle / "system.raw"],
            check=True, capture_output=True, timeout=20,
        ).stdout
        if not raw:
            raise ValueError(f"A/B bootstrap package is empty: {name}")
        packages[name] = raw
    return packages


def shared_app_inputs(bundle: Path) -> dict[str, BuiltinAppFixture]:
    recorded = json.loads((bundle / "build.json").read_text())["system_packages"]
    packages = read_system_packages(bundle)
    if not isinstance(recorded, dict) or recorded.keys() != packages.keys():
        raise ValueError("A/B build receipt differs from the fixed bootstrap package set")
    inputs = {}
    for name, package in packages.items():
        item = recorded[name]
        executable_digest = item.get("executable_sha256") if isinstance(item, dict) else None
        if (not isinstance(executable_digest, str) or not DIGEST.fullmatch(executable_digest)
                or item.get("signed_package_sha256") != sha256(package)):
            raise ValueError(f"A/B build receipt differs from the signed package: {name}")
        inputs[name] = BuiltinAppFixture(package, executable_digest)
    return inputs


def check_shared_system_packages(a: Path, b: Path) -> None:
    """The existing PID 1 bootstrap reopens only exact installed package bytes."""
    packages_b = read_system_packages(b)
    for name, raw in read_system_packages(a).items():
        if packages_b[name] != raw:
            raise ValueError(f"A/B bootstrap package differs: {name}")


def check_app_manifests(repo_a: Path, repo_b: Path) -> None:
    for name, manifest, *_ in APPS:
        path = manifest or "user/nagi-isolated-app/manifests/org.nagi.files.manifest"
        if (repo_a / path).read_bytes() != (repo_b / path).read_bytes():
            raise ValueError(f"A/B bootstrap package manifest differs: {name}")


def build_pair(
    repo_a: Path, source_a: str, repo_b: Path, source_b: str, assets: Path, output: Path
) -> SystemPair:
    """Build in disposable checkouts from the two independently fixed source IDs."""
    if any(not re.fullmatch("[0-9a-f]{40}", source) for source in (source_a, source_b)):
        raise ValueError("A/B development builds require fixed source IDs")
    check_app_manifests(repo_a, repo_b)
    output.mkdir(mode=0o700)
    a = output / "system-a"
    b = output / "system-b"
    work_a = output / "work-a"
    work_b = output / "work-b"
    work_a.mkdir(mode=0o700)
    work_b.mkdir(mode=0o700)
    signer = Signer()
    try:
        data_fixture = build(repo_a, assets, work_a, a, shared_signer=signer)
        a_identity = evidence(a, source_a)
        selection = verified_payload(data_fixture.signed_selection, SELECTION_DOMAIN, signer.public)
        a_digest = verify_bundle(a, a_identity, signer.public, selection)
        apps = shared_app_inputs(a)
        build(repo_b, assets, work_b, b, shared_signer=signer, data_fixture=data_fixture,
              shared_apps=apps)
        b_identity = evidence(b, source_b)
    finally:
        signer.close()

    b_digest = verify_bundle(b, b_identity, signer.public, selection)
    if a_digest == b_digest or a_identity["artifacts"]["system.raw"] == b_identity["artifacts"]["system.raw"]:
        raise ValueError("the two A/B builds must have different System images")
    check_shared_system_packages(a, b)
    data = output / "data.raw"
    shutil.copyfile(data_fixture.template, data)
    return SystemPair(a, b, a_identity, b_identity, signer.public, selection, data)
