#!/usr/bin/env python3
"""Inspect the fixed inputs for one E-4 development guest before starting QEMU."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import stat
import tomllib

from boot_acceptance import _parse_newc_records
from development_local_ai_bundle import CPIO_DESCRIPTOR, CPIO_MOUNT, GENERATION, IMAGE_NAME
from main_image_evidence import evidence
from prepare_development_model_media import (
    DOMAIN, MAX_METADATA, MAX_RECEIPT, is_digest, make_preimage, read_bounded,
)
from run_main_image_flow import qemu_argv

MAX_CPIO_BYTES = 128 * 1024 * 1024


def pinned_preimage(bundle, receipt, receipt_sha, models_lock):
    """Reconstruct the exact descriptor expected from the reviewed media receipt."""
    build = json.loads((bundle / "build.json").read_text())
    model = tomllib.loads(models_lock.read_text())["models"]["granite_4_2_3b"]
    raw = make_preimage(
        read_bounded(receipt / "readback.json", MAX_RECEIPT), receipt_sha,
        read_bounded(receipt / "geometry" / "system-boot-metadata.unsigned.json", MAX_METADATA),
        build["system.raw"], GENERATION, model["revision"], model["license_reference"],
    )
    if json.loads(raw[len(DOMAIN):])["model"]["file"] != {
        "sha256": model["sha256"], "size_bytes": model["size_bytes"],
    }:
        raise ValueError("development model payload differs from models.lock")
    return raw


def preflight(bundle, source, receipt_sha, expected_preimage):
    """Bind physical inputs and CPIO payload without asserting signature or guest acceptance."""
    for path in ("build.json", "kernel.bzImage", "initramfs.cpio", "system.raw", "data-template.raw"):
        if not stat.S_ISREG((bundle / path).lstat().st_mode):
            raise ValueError(f"expected an ordinary bundle file: {path}")
    build = json.loads((bundle / "build.json").read_text())
    if not is_digest(receipt_sha) or build.get("local_ai_receipt_sha256") != receipt_sha:
        raise ValueError("bundle development receipt SHA-256 differs")
    if not expected_preimage.startswith(DOMAIN):
        raise ValueError("expected a pinned development descriptor preimage")
    expected_payload = expected_preimage[len(DOMAIN):]
    identity = evidence(bundle, source)
    _, records = _parse_newc_records(
        read_bounded(bundle / "initramfs.cpio", MAX_CPIO_BYTES),
        retain_payloads={CPIO_DESCRIPTOR},
    )
    mount = next(((fields[1], data) for name, fields, data in records if name == CPIO_MOUNT), None)
    signed = next(((fields[1], data) for name, fields, data in records if name == CPIO_DESCRIPTOR), None)
    if (
        mount != (0o40755, b"") or signed is None or signed[0] != 0o100644
        or len(signed[1]) != len(expected_payload) + 64 or signed[1][:-64] != expected_payload
    ):
        raise ValueError("development CPIO descriptor or mount differs from the pinned input")
    descriptor = json.loads(expected_payload)
    if descriptor["system_image_sha256"] != identity["artifacts"]["system.raw"]:
        raise ValueError("development descriptor does not bind the running System")
    pinned_image = descriptor["image"]
    fd = os.open(bundle / IMAGE_NAME, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as image:
        info = os.fstat(image.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size != pinned_image["size_bytes"]:
            raise ValueError("development media differs from the pinned file size or type")
        digest = hashlib.file_digest(image, "sha256").hexdigest()
    if digest != pinned_image["sha256"] or digest != build.get(IMAGE_NAME):
        raise ValueError("development media digest differs from the pinned input")
    return {
        **identity,
        "artifacts": {**identity["artifacts"], IMAGE_NAME: digest},
        "receipt_sha256": receipt_sha,
        "descriptor_sha256": hashlib.sha256(signed[1]).hexdigest(),
        "generation": descriptor["generation"],
        "model_sha256": descriptor["model"]["file"]["sha256"],
        "worker_sha256": {kind: worker["sha256"] for kind, worker in descriptor["workers"].items()},
        "guest_started": False,
    }


def development_argv(bundle):
    """Use the main reference guest with one extra raw disk after System and Data."""
    if "," in str(bundle):
        raise ValueError("bundle path cannot contain QEMU option separators")
    return [
        *qemu_argv(bundle),
        "-drive", f"if=none,file={bundle / IMAGE_NAME},format=raw,readonly=on,id=modeldisk",
        "-device", "virtio-blk-pci,drive=modeldisk",
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("--source", required=True)
    parser.add_argument("--media-receipt", type=Path, required=True)
    parser.add_argument("--media-receipt-sha256", required=True)
    parser.add_argument("--models-lock", type=Path, required=True)
    args = parser.parse_args()
    bundle = args.bundle.resolve()
    try:
        expected = pinned_preimage(bundle, args.media_receipt, args.media_receipt_sha256, args.models_lock)
        result = preflight(bundle, args.source, args.media_receipt_sha256, expected)
        development_argv(bundle)
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
