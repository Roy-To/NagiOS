"""Build one development A/B pair with a shared throwaway trust anchor and Data."""

from dataclasses import dataclass
import json
from pathlib import Path
import re
import shutil
import subprocess

from boot_acceptance import _parse_newc_records
from build_main_image import (
    APPS, CATALOG_DOMAIN, IDENTITY_EXECUTABLE, SELECTION_DOMAIN,
    BootIdentityFixture, BuiltinAppFixture, Signer, build, sha256,
)
from main_image_evidence import DIGEST, evidence, system_app_packages
from system_ab_bundle import verified_payload, verify_bundle


@dataclass(frozen=True)
class TrialIdentityEvidence:
    a_generation: int
    b_generation: int
    b_sha256: dict[str, str]


@dataclass(frozen=True)
class SystemPair:
    a: Path
    b: Path
    a_identity: dict
    b_identity: dict
    public_key: bytes
    data_selection: bytes
    data: Path
    identity_sha256: dict[str, str]
    trial_identity: TrialIdentityEvidence | None = None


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


def identity_descriptor(signed_catalog: bytes, public_key: bytes) -> dict:
    payload = verified_payload(signed_catalog, CATALOG_DOMAIN, public_key)
    try:
        descriptor = json.loads(json.loads(payload)["descriptor_json"])
    except (KeyError, TypeError, ValueError) as error:
        raise ValueError("invalid A/B Identity catalog descriptor") from error
    if not isinstance(descriptor, dict):
        raise ValueError("invalid A/B Identity catalog descriptor")
    return descriptor


def identity_digests(identity: BootIdentityFixture) -> dict[str, str]:
    return {
        "executable": sha256(identity.executable),
        "signed_package": sha256(identity.signed_package),
        "signed_catalog": sha256(identity.signed_catalog),
    }


def read_identity_inputs(bundle: Path, work: Path, public_key: bytes) -> BootIdentityFixture:
    """Read Identity from a preverified System and its pinned initramfs."""
    package = (work / "identity.xapp").read_bytes()
    package_path = f"package-store/package-{sha256(package)}.xapp"
    catalog_path = "catalog.bin"
    _, records = _parse_newc_records(
        (bundle / "initramfs.cpio").read_bytes(), retain_payloads={catalog_path, package_path},
    )
    catalog = [data for name, _, data in records if name == catalog_path]
    packaged = [data for name, _, data in records if name == package_path]
    if len(catalog) != 1 or not package or packaged != [package]:
        raise ValueError("verified A/B bundle lacks the exact Identity package or catalog")
    descriptor = identity_descriptor(catalog[0], public_key)
    try:
        expected = descriptor["executable"]["expected_sha256"]
    except (KeyError, TypeError) as error:
        raise ValueError("invalid A/B Identity catalog descriptor") from error
    executable = subprocess.run(
        ["debugfs", "-R", f"cat /{IDENTITY_EXECUTABLE}", bundle / "system.raw"],
        check=True, capture_output=True, timeout=20,
    ).stdout
    if not executable or sha256(executable) != expected:
        raise ValueError("A/B Identity executable differs from the signed catalog")
    return BootIdentityFixture(executable, package, catalog[0])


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
    repo_a: Path, source_a: str, repo_b: Path, source_b: str, assets: Path, output: Path,
    *, trial_identity_generation: int | None = None,
) -> SystemPair:
    """Build from fixed sources, optionally staging a distinct Identity in B."""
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
        identity = read_identity_inputs(a, work_a, signer.public)
        build(repo_b, assets, work_b, b, shared_signer=signer, data_fixture=data_fixture,
              shared_apps=apps, shared_identity=identity if trial_identity_generation is None else None,
              trial_identity_generation=trial_identity_generation)
        b_identity = evidence(b, source_b)
    finally:
        signer.close()

    b_digest = verify_bundle(b, b_identity, signer.public, selection)
    if a_digest == b_digest or a_identity["artifacts"]["system.raw"] == b_identity["artifacts"]["system.raw"]:
        raise ValueError("the two A/B builds must have different System images")
    check_shared_system_packages(a, b)
    b_boot_identity = read_identity_inputs(b, work_b, signer.public)
    trial_identity = None
    if trial_identity_generation is None:
        if b_boot_identity != identity:
            raise ValueError("the two A/B builds must share the verified A Identity")
    else:
        a_generation = identity_descriptor(identity.signed_catalog, signer.public).get("generation")
        b_generation = identity_descriptor(b_boot_identity.signed_catalog, signer.public).get("generation")
        if (type(a_generation) is not int or type(b_generation) is not int
                or b_generation != trial_identity_generation or b_generation <= a_generation):
            raise ValueError("the signed B Identity generation must match the trial and be newer than A")
        if b_boot_identity.executable == identity.executable or b_boot_identity.signed_package == identity.signed_package:
            raise ValueError("the trial requires a distinct B Identity payload and signed package")
        trial_identity = TrialIdentityEvidence(a_generation, b_generation, identity_digests(b_boot_identity))
    data = output / "data.raw"
    shutil.copyfile(data_fixture.template, data)
    return SystemPair(a, b, a_identity, b_identity, signer.public, selection, data,
                      identity_digests(identity), trial_identity)
