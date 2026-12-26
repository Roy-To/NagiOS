"""Verify source and content identity for development QEMU bundle results."""
import hashlib
import json
import re

from boot_acceptance import _init_from_newc

BUNDLE_FILES = ("kernel.bzImage", "initramfs.cpio", "system.raw", "data-template.raw")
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
