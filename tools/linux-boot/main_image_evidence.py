"""Verify source and content identity for development QEMU bundle results."""
import hashlib
import json
import re
import subprocess

from boot_acceptance import _init_from_newc

BUNDLE_FILES = ("kernel.bzImage", "initramfs.cpio", "system.raw", "data-template.raw")
INPUT_ACCEPTANCE_PACKAGES = (
    "calendar.xapp", "files.xapp", "home.xapp", "notes.xapp", "settings.xapp",
)
REQUIRED_CRITERIA = frozenset(
    f"{stage}_{app}" for stage in ("reopened", "stored")
    for app in ("notes", "calendar", "files")
)
SOURCE = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")
DIGEST = re.compile(r"[0-9a-f]{64}")


def evidence(bundle, expected_source):
    build = json.loads((bundle / "build.json").read_text())
    if not isinstance(build, dict):
        raise ValueError("bundle manifest must be a JSON object")
    if not SOURCE.fullmatch(expected_source) or build.get("source") != expected_source:
        raise ValueError("bundle source does not match the expected checkout")
    artifacts = {}
    for name in BUNDLE_FILES:
        with (bundle / name).open("rb") as stream:
            artifacts[name] = hashlib.file_digest(stream, "sha256").hexdigest()
    artifacts["init"] = hashlib.sha256(
        _init_from_newc((bundle / "initramfs.cpio").read_bytes())
    ).hexdigest()
    for name, actual in artifacts.items():
        if build.get(name) != actual:
            raise ValueError(f"bundle digest mismatch: {name}")
    return {"source": expected_source, "artifacts": artifacts}


def input_acceptance_preflight(bundle, expected_source):
    """Check the fixed bundle contains the five app files before any guest boot."""
    identity = evidence(bundle, expected_source)
    listing = subprocess.run(
        ["debugfs", "-R", "ls -p /", str(bundle / "system.raw")],
        check=True, capture_output=True, text=True, timeout=20,
    )
    # debugfs -p uses slash-delimited inode/mode/uid/gid/name/size records.
    regular_file = re.compile(r"/\d+/10[0-7]{4}/\d+/\d+/([^/]+)/[1-9]\d*/")
    present = {
        entry.group(1)
        for line in listing.stdout.splitlines()
        if (entry := regular_file.fullmatch(line))
    }
    missing = [name for name in INPUT_ACCEPTANCE_PACKAGES if name not in present]
    if missing:
        raise ValueError("System image needs nonempty application files: " + ", ".join(missing))
    return {**identity, "scope": "input_acceptance_preflight",
            "packages": list(INPUT_ACCEPTANCE_PACKAGES)}


def require_guest_check(result, identity):
    if (result.get("scope") != "development_guest"
            or result.get("passed") is not True):
        raise ValueError("expected a successful development guest check")
    source = identity.get("source")
    artifacts = identity.get("artifacts", {})
    if (not isinstance(source, str) or not SOURCE.fullmatch(source)
            or set(artifacts) != {*BUNDLE_FILES, "init"}
            or any(not isinstance(item, str) or not DIGEST.fullmatch(item)
                   for item in artifacts.values())
            or result.get("source") != source or result.get("artifacts") != artifacts):
        raise ValueError("guest evidence does not match fixed source and artifacts")
    criteria = result.get("criteria")
    if (not isinstance(criteria, dict) or set(criteria) != REQUIRED_CRITERIA
            or any(value is not True for value in criteria.values())):
        raise ValueError("guest criteria were not all observed")


if __name__ == "__main__":
    import argparse
    from pathlib import Path

    parser = argparse.ArgumentParser(description="Verify the five-app input acceptance bundle.")
    parser.add_argument("bundle", type=Path)
    parser.add_argument("--source", required=True, help="full commit ID used to build the bundle")
    args = parser.parse_args()
    try:
        print(json.dumps(input_acceptance_preflight(args.bundle, args.source), indent=2))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"{error}\n")
