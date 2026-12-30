"""Build one development A/B pair with a shared throwaway trust anchor and Data."""

from dataclasses import dataclass
from pathlib import Path
import re
import shutil
import subprocess

from build_main_image import APPS, SELECTION_DOMAIN, Signer, build
from main_image_evidence import evidence, system_app_packages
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


def check_shared_system_packages(a: Path, b: Path) -> None:
    """The existing PID 1 bootstrap reopens only exact installed package bytes."""
    expected = {name for name, *_ in APPS}
    for bundle in (a, b):
        present = {name for name in system_app_packages(bundle) if name.endswith(".xapp")}
        if present != expected:
            raise ValueError("A/B System image differs from the fixed bootstrap package set")
    for name in sorted(expected):
        packages = [
            subprocess.run(
                ["debugfs", "-R", f"cat /{name}", bundle / "system.raw"],
                check=True, capture_output=True, timeout=20,
            ).stdout
            for bundle in (a, b)
        ]
        if not packages[0] or packages[0] != packages[1]:
            raise ValueError(f"A/B bootstrap package differs: {name}")


def build_pair(
    repo_a: Path, source_a: str, repo_b: Path, source_b: str, assets: Path, output: Path
) -> SystemPair:
    """Build in disposable checkouts from the two independently fixed source IDs."""
    if any(not re.fullmatch("[0-9a-f]{40}", source) for source in (source_a, source_b)):
        raise ValueError("A/B development builds require fixed source IDs")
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
        build(repo_b, assets, work_b, b, shared_signer=signer, data_fixture=data_fixture)
        b_identity = evidence(b, source_b)
    finally:
        signer.close()

    selection = verified_payload(data_fixture.signed_selection, SELECTION_DOMAIN, signer.public)
    a_digest = verify_bundle(a, a_identity, signer.public, selection)
    b_digest = verify_bundle(b, b_identity, signer.public, selection)
    if a_digest == b_digest or a_identity["artifacts"]["system.raw"] == b_identity["artifacts"]["system.raw"]:
        raise ValueError("the two A/B builds must have different System images")
    check_shared_system_packages(a, b)
    data = output / "data.raw"
    shutil.copyfile(data_fixture.template, data)
    return SystemPair(a, b, a_identity, b_identity, signer.public, selection, data)
