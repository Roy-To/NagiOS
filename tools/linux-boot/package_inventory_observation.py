"""Verify package evidence from a stopped development guest's System and Data.

PID 1 runs the built-in apps from System. Their evidence is the signed package
in the System image and the line PID 1 logs for each package it admits. Only an
app installed on Data, such as the SDK sample, is read from the package store.
"""

import hashlib
import json
import re
import subprocess
import tempfile
from pathlib import Path

from main_image_data import DataError, read_data_tree

BASE_APPS = ("login", "notes", "files", "settings", "calendar")
SDK_SAMPLE_ID = "com.example.hello-nagi"
SDK_SAMPLE_PACKAGE = "hello-nagi-dev"
BOOT_PHASES = ("initial_boot", "same_data_reboot")
RECEIPT_FIELDS = {
    "identifier", "version", "generation", "signed_package_bytes",
    "signed_package_sha256", "executable_bytes", "executable_sha256",
    "trusted_public_key_sha256",
}
DIGEST = re.compile("[0-9a-f]{64}")
BOOTSTRAP_STAGE = ".package-index-bootstrap.tmp"
BOOTSTRAP_PAYLOAD = b"NGPKIDX1\x00"
INDEX_NAME = "package-digest-index.v1"
ADMITTED = "nagi-init: System package admitted "
# The package owner never issues 0 or u64::MAX.
GENERATIONS = range(1, 2**64 - 1)
ADMITTED_LINE = re.compile(
    re.escape(ADMITTED) + r"(\S+) ([1-9][0-9]{0,19}) ([0-9a-f]{64}) ([0-9a-f]{64})"
)


def seed_bootstrap_residue(data):
    """Stage an interrupted first-index fixture on a fresh disposable Data image."""
    directory = "/package-store"
    destination = f"{directory}/{BOOTSTRAP_STAGE}"

    def inspect(command):
        return subprocess.run(
            ["debugfs", "-R", command, str(data)],
            check=True, capture_output=True, timeout=20,
        ).stdout

    if b"Inode:" in inspect(f"stat {directory}"):
        raise DataError("bootstrap fixture requires a fresh package store")
    with tempfile.TemporaryDirectory(prefix="minagi-bootstrap-") as scratch:
        source = Path(scratch) / "index-fragment"
        source.write_bytes(BOOTSTRAP_PAYLOAD)
        script = Path(scratch) / "debugfs.commands"
        script.write_text(
            "\n".join([
                f"mkdir {directory}",
                f"sif {directory} uid 0", f"sif {directory} gid 0",
                f"sif {directory} mode 040700",
                f'write "{source}" {destination}',
                f"sif {destination} uid 0", f"sif {destination} gid 0",
                f"sif {destination} mode 0100600",
            ]) + "\n", encoding="ascii",
        )
        subprocess.run(
            ["debugfs", "-w", "-f", str(script), str(data)],
            check=True, capture_output=True, timeout=20,
        )
    for path, kind, mode in ((directory, b"directory", b"0700"), (destination, b"regular", b"0600")):
        details = inspect(f"stat {path}")
        if (not re.search(rb"Type:\s+" + kind + rb"\s+Mode:\s+" + mode + rb"\b", details)
                or not re.search(rb"User:\s+0\s+Group:\s+0\b", details)):
            raise DataError("could not stage a trusted package bootstrap fixture")
    if inspect(f"cat {destination}") != BOOTSTRAP_PAYLOAD:
        raise DataError("could not stage the exact package bootstrap bytes")


def empty_index():
    """The first index PID 1 publishes: its magic, a zero count and a checksum."""
    header = b"NGPKIDX1" + bytes(4)
    return header + hashlib.sha256(header).digest()


def admitted_packages(lines):
    """Read the System packages PID 1 admitted in one boot, by identifier."""
    admitted = {}
    for line in lines:
        line = line.strip()
        if not line.startswith(ADMITTED):
            continue
        match = ADMITTED_LINE.fullmatch(line)
        if match is None or match[1] in admitted or int(match[2]) not in GENERATIONS:
            raise DataError("PID 1 did not log one exact line for each System package")
        admitted[match[1]] = {
            "generation": int(match[2]),
            "signed_package_sha256": match[3], "executable_sha256": match[4],
        }
    return admitted


def package_receipt(stdout, identifier, package, public_key_digest, admitted=None):
    """Check a receipt. A System package takes its generation from `admitted`."""
    fields = dict(line.split("=", 1) for line in stdout.splitlines())
    expected = RECEIPT_FIELDS if admitted is None else RECEIPT_FIELDS - {"generation"}
    if set(fields) != expected or len(stdout.splitlines()) != len(expected):
        raise ValueError("unexpected installed package receipt fields")
    if admitted is not None:
        if any(fields[name] != admitted[name]
               for name in ("signed_package_sha256", "executable_sha256")):
            raise ValueError("the package PID 1 admitted differs from the System package")
        fields["generation"] = str(admitted["generation"])
    observed_identifier = json.loads(fields["identifier"])
    version = json.loads(fields["version"])
    generation = int(fields["generation"])
    executable_size = int(fields["executable_bytes"])
    package_digest = hashlib.sha256(package).hexdigest()
    if (
        observed_identifier != identifier or not isinstance(version, str) or not version
        or generation not in GENERATIONS or not 0 < executable_size < len(package)
        or int(fields["signed_package_bytes"]) != len(package)
        or fields["signed_package_sha256"] != package_digest
        or not DIGEST.fullmatch(fields["executable_sha256"])
        or fields["trusted_public_key_sha256"] != public_key_digest
    ):
        raise ValueError("installed package receipt differs from the fixed System package")
    return {
        "version": version, "generation": generation,
        "signed_package_sha256": package_digest,
        "executable_sha256": fields["executable_sha256"],
    }


def require_guest_package_store(image):
    """Check the guest metadata before debugfs extracts files as the host user."""
    details = subprocess.run(
        ["debugfs", "-R", "stat /package-store", str(image)],
        check=True, capture_output=True, timeout=20,
    ).stdout
    if (not re.search(rb"Type:\s+directory\s+Mode:\s+0700\b", details)
            or not re.search(rb"User:\s+0\s+Group:", details)):
        raise DataError("development Data package store is not root-owned mode 0700")


def require_unpublished_bootstrap_index(data):
    """Validate stopped Data after interruption before publishing the first index."""
    # A fixture's partial header is not enough.
    expected = empty_index()

    def verify_metadata(image):
        require_guest_package_store(image)
        details = subprocess.run(
            ["debugfs", "-R", f"stat /package-store/{BOOTSTRAP_STAGE}", str(image)],
            check=True, capture_output=True, timeout=20,
        ).stdout
        if (not re.search(rb"Type:\s+regular\s+Mode:\s+0600\b", details)
                or not re.search(rb"User:\s+0\s+Group:\s+0\b", details)
                or not re.search(rb"Links:\s+1\b", details)):
            raise DataError("missing trusted first-index staging file")

    with read_data_tree(data, validate_image=verify_metadata) as (tree, _, fixed):
        if fixed:
            raise DataError("first-index interruption required filesystem repairs")
        store = tree / "package-store"
        if {entry.name for entry in store.iterdir()} != {BOOTSTRAP_STAGE, ".package-store.lock"}:
            raise DataError("the interrupted store must contain only the staging file and lock")
        staging = store / BOOTSTRAP_STAGE
        with staging.open("rb") as stream:
            if stream.read(len(expected) + 1) != expected:
                raise DataError("first-index staging does not contain the synced empty index")


def read_installed_inventory(data, system, public_key, receipt_tool, lines, *,
                             include_home=False, require_bootstrap_recovery=False,
                             include_sdk_sample=False, expected_data_identity=None):
    """Match each package of one stopped boot to System, its log and Data.

    Only for a run that started with fresh Data. Data from a System that still
    installed the built-in packages keeps those copies for a rollback, so this
    check refuses it; package_trust.rs covers that case on the Host.
    """
    with public_key.open("rb") as stream:
        key = stream.read(33)
    if len(key) != 32:
        raise DataError("expected the current development run's raw public key")
    key_digest = hashlib.sha256(key).hexdigest()
    inventory = {}
    with read_data_tree(
        data, validate_image=require_guest_package_store, expected_identity=expected_data_identity,
    ) as (tree, _, fixed):
        if fixed:
            raise DataError("package inventory requires Data without filesystem repairs")
        store = tree / "package-store"
        if store.is_symlink() or not store.is_dir():
            raise DataError("the development Data package store is absent")
        residue = store / BOOTSTRAP_STAGE
        if require_bootstrap_recovery and (residue.exists() or residue.is_symlink()):
            raise DataError("package bootstrap residue remains after the guest boot")
        apps = (*BASE_APPS, "home") if include_home else BASE_APPS
        packages = [(app, f"org.nagi.{app}") for app in apps]
        if include_sdk_sample:
            packages.append((SDK_SAMPLE_PACKAGE, SDK_SAMPLE_ID))
        build_manifest = system.with_name("build.json")
        build = json.loads(build_manifest.read_text()) if build_manifest.is_file() else {}
        if not isinstance(build, dict):
            raise DataError("invalid bundle build manifest")
        recorded_packages = build.get("system_packages")
        if "system_packages" in build and (
            not isinstance(recorded_packages, dict)
            or set(recorded_packages) != {f"{app}.xapp" for app, _ in packages}
        ):
            raise DataError("build manifest differs from the fixed System package set")
        admitted = admitted_packages(lines)
        if set(admitted) != {identifier for app, identifier in packages if app != SDK_SAMPLE_PACKAGE}:
            raise DataError("PID 1 did not admit exactly the fixed System packages")
        if not include_sdk_sample and (
            (store / INDEX_NAME).read_bytes() != empty_index() or any(store.glob("package-*.xapp"))
        ):
            raise DataError("a run with fresh Data must not install the built-in packages on it")
        for app, identifier in packages:
            installed = app == SDK_SAMPLE_PACKAGE
            try:
                package = subprocess.run(
                    ["debugfs", "-R", f"cat /{app}.xapp", str(system)],
                    check=True, capture_output=True, timeout=20,
                ).stdout
                if not package:
                    raise DataError(f"the fixed System package is absent: {identifier}")
                with tempfile.TemporaryDirectory(prefix="minagi-system-package-") as scratch:
                    file = Path(scratch) / f"{app}.xapp"
                    file.write_bytes(package)
                    # The sample is the only package on Data.
                    arguments = (
                        [str(store), str(store.stat().st_uid), str(public_key), identifier, "1"]
                        if installed else ["--system-package", str(file), str(public_key), identifier]
                    )
                    receipt = subprocess.run(
                        [str(receipt_tool), *arguments],
                        check=True, capture_output=True, text=True, encoding="utf-8", timeout=20,
                    ).stdout
            except (subprocess.SubprocessError, UnicodeError) as error:
                raise DataError(f"could not read the fixed package inventory: {identifier}") from error
            observation = package_receipt(
                receipt, identifier, package, key_digest, None if installed else admitted[identifier],
            )
            if recorded_packages is not None:
                expected = {field: observation[field]
                            for field in ("signed_package_sha256", "executable_sha256")}
                if recorded_packages[f"{app}.xapp"] != expected:
                    raise DataError(f"build manifest differs from installed package evidence: {identifier}")
            inventory[identifier] = observation
    return inventory


def require_inventory_readback(report, *, include_home):
    if not isinstance(report, dict) or set(report) != set(BOOT_PHASES):
        raise ValueError("expected package inventory observations on both boots")
    initial = report["initial_boot"]
    if report["same_data_reboot"] != initial:
        raise ValueError("package inventory changed after same-Data reboot")
    expected = set(BASE_APPS)
    if include_home:
        expected.add("home")
    if not isinstance(initial, dict) or set(initial) != {f"org.nagi.{app}" for app in expected}:
        raise ValueError("package inventory differs from the fixed built-in set")
    for entry in initial.values():
        if (
            not isinstance(entry, dict)
            or set(entry) != {"version", "generation", "signed_package_sha256", "executable_sha256"}
            or not isinstance(entry["version"], str)
            or not re.fullmatch(r"[0-9A-Za-z.+-]{1,128}", entry["version"])
            or type(entry["generation"]) is not int or not 1 <= entry["generation"] < 2**64
            or any(
                not isinstance(entry[digest], str) or not DIGEST.fullmatch(entry[digest])
                for digest in ("signed_package_sha256", "executable_sha256")
            )
        ):
            raise ValueError("invalid package inventory observation")
