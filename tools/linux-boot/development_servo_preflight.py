#!/usr/bin/env python3
"""Validate a pinned Servo development bundle and plan a boot without starting QEMU."""

import argparse
import hashlib
import json
from pathlib import Path
import stat

from boot_acceptance import _parse_newc_records
from build_main_image import SERVO_MEDIA_MARKERS
from development_local_ai_bundle import (
    CPIO_DESCRIPTOR as AI_DESCRIPTOR, IMAGE_NAME as AI_IMAGE,
)
from main_image_evidence import BUNDLE_FILES, evidence
from prepare_development_model_media import is_digest, read_bounded
from prepare_development_servo_media import (
    BOOT_DESCRIPTOR, BOOT_GENERATION, BOOT_IMAGE, BOOT_MAX_IMAGE_BYTES, BOOT_MOUNT,
    DOMAIN, make_preimage,
)
from release_system_image import VerityError
from run_main_image_flow import qemu_argv
from system_verity_build_inputs import sha256_file

SERVO_DESKTOP_MARKERS = (
    b"NAGI_DEV_SERVO_DESKTOP_FRAME_COMMITTED",
    b"NAGI_DEV_SERVO_DESKTOP_EXACT_REAP",
)


def plan(bundle: Path, source: str, medium: Path, receipt_sha: str) -> tuple[dict, list[str]]:
    """Check the bundle against the pinned inputs and append a read-only third disk.

    PID 1 still authenticates the signature and verifies the actual block device.
    """
    bundle = bundle.resolve()
    if "," in str(bundle):
        raise ValueError("bundle path cannot contain QEMU option separators")
    if (bundle / AI_IMAGE).exists():
        raise ValueError("Servo and E-4 require separate disk slots")
    for name in (*BUNDLE_FILES, "build.json", BOOT_IMAGE):
        if not stat.S_ISREG((bundle / name).lstat().st_mode):
            raise ValueError(f"expected a regular boot bundle file: {name}")
    build = json.loads(read_bounded(bundle / "build.json", 64 * 1024))
    if (not isinstance(build, dict) or not is_digest(receipt_sha)
            or build.get("servo_receipt_sha256") != receipt_sha):
        raise ValueError("bundle Servo receipt SHA-256 differs")

    raw_cpio = read_bounded(bundle / "initramfs.cpio", 128 * 1024 * 1024)
    identity = evidence(bundle, source)
    if hashlib.sha256(raw_cpio).hexdigest() != identity["artifacts"]["initramfs.cpio"]:
        raise ValueError("Servo initramfs changed during verification")
    init, parsed = _parse_newc_records(raw_cpio, retain_payloads={BOOT_DESCRIPTOR})
    entries = {name: (fields, content) for name, fields, content in parsed}
    mount_fields, _ = entries.get(BOOT_MOUNT, ([], b""))
    signed_fields, signed = entries.get(BOOT_DESCRIPTOR, ([], b""))
    if (
        mount_fields[1:4] != [0o40755, 0, 0]
        or signed_fields[1:4] != [0o100644, 0, 0]
        or any(name.startswith(BOOT_MOUNT + "/") for name in entries)
        or AI_DESCRIPTOR in entries
        or any(marker not in init for marker in SERVO_MEDIA_MARKERS)
    ):
        raise ValueError("Servo initramfs differs from the dedicated media mode")
    if any(marker not in init for marker in SERVO_DESKTOP_MARKERS):
        raise ValueError("Servo Desktop frame and reap paths must be linked into PID 1")

    system_sha = identity["artifacts"]["system.raw"]
    preimage = make_preimage(medium, receipt_sha, system_sha, BOOT_GENERATION)
    payload = preimage[len(DOMAIN):]
    if len(signed) != len(payload) + 64 or signed[:-64] != payload:
        raise ValueError("Servo initramfs descriptor differs from the pinned medium or System")
    descriptor = json.loads(payload)
    pinned = descriptor["image"]
    length = (bundle / BOOT_IMAGE).stat().st_size
    if length != pinned["size_bytes"] or not 0 < length <= BOOT_MAX_IMAGE_BYTES:
        raise ValueError("Servo disk length differs from the pinned image or receiver limit")
    digest = sha256_file(bundle / BOOT_IMAGE)
    if digest != pinned["sha256"] or digest != build.get(BOOT_IMAGE):
        raise ValueError("Servo disk digest differs from the pinned image")

    argv = [
        *qemu_argv(bundle),
        "-drive", f"if=none,file={bundle / BOOT_IMAGE},format=raw,readonly=on,id=servodisk",
        "-device", "virtio-blk-pci,drive=servodisk",
    ]
    return {
        "scope": "servo_development_host_preflight",
        **identity,
        "artifacts": {**identity["artifacts"], BOOT_IMAGE: digest},
        "receipt_sha256": receipt_sha,
        "descriptor_sha256": hashlib.sha256(signed).hexdigest(),
        "generation": descriptor["generation"],
        "worker_sha256": descriptor["worker"]["sha256"],
        "planned_disk_order": ["System", "Data", "Servo"],
        "guest_started": False,
    }, argv


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", required=True, type=Path)
    parser.add_argument("--expected-source", required=True)
    parser.add_argument("--medium", required=True, type=Path)
    parser.add_argument("--receipt-sha256", required=True)
    args = parser.parse_args()
    try:
        receipt, _ = plan(args.bundle, args.expected_source, args.medium, args.receipt_sha256)
    except (OSError, ValueError, VerityError) as exc:
        parser.exit(1, f"{exc}\n")
    print(json.dumps(receipt, sort_keys=True))


if __name__ == "__main__":
    main()
