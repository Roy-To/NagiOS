#!/usr/bin/env python3
"""Emit the unsigned B-8 signing preimage from a pinned Servo development medium."""

import argparse
from collections.abc import Callable
import json
import os
from pathlib import Path
import stat
import sys

from build_development_servo_media import WORKER_NAME
from development_local_ai_bundle import stage_verified_image
from prepare_development_model_media import MAX_METADATA, MAX_RECEIPT, digest, is_digest, read_bounded
import release_system_image as system


SCHEMA = "nagi-development-servo-media-v1"
DOMAIN = SCHEMA.encode("ascii") + b"\0"
BOOT_IMAGE = "servo-development.raw"
BOOT_DESCRIPTOR = "nagi-development-servo-media.signed"
BOOT_MOUNT = "nagi-servo"
BOOT_GENERATION = 1
# Same upper bound as the development PID 1 media receiver.
BOOT_MAX_IMAGE_BYTES = 384 * 1024 * 1024


def make_preimage(medium: Path, receipt_sha256: str, system_sha256: str, generation: int) -> bytes:
    if not is_digest(system_sha256):
        raise ValueError("expected the exact running System SHA-256")
    if type(generation) is not int or not 1 <= generation < 1 << 64:
        raise ValueError("generation must be a nonzero u64")
    raw_receipt = read_bounded(medium / "readback.json", MAX_RECEIPT)
    if digest(raw_receipt) != receipt_sha256:
        raise ValueError("development media receipt SHA-256 mismatch")
    receipt = json.loads(raw_receipt)
    if (
        not isinstance(receipt, dict)
        or system.encode_metadata(receipt) != raw_receipt
        or receipt.get("scope") != "unsigned_development_servo_media_candidate"
        or any(receipt.get(flag) is not False for flag in ("signed", "mounted", "activated"))
        or receipt.get("image") != "geometry/" + system.IMAGE_NAME
    ):
        raise ValueError("expected an unsigned Servo development medium receipt")

    geometry = medium / "geometry"
    raw_metadata = read_bounded(geometry / system.METADATA_NAME, MAX_METADATA)
    if digest(raw_metadata) != receipt.get("geometry_metadata_sha256"):
        raise ValueError("geometry SHA-256 does not match the pinned receipt")
    try:
        verity = json.loads(raw_metadata)["verity"]
        blocks = verity["num_data_blocks"]
        salt = verity["salt"]
    except (KeyError, TypeError) as exc:
        raise ValueError("invalid unsigned Servo verity geometry") from exc
    if not is_digest(salt):
        raise ValueError("invalid unsigned Servo verity salt")
    system.check_geometry(blocks)

    fd = os.open(geometry / system.IMAGE_NAME, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise ValueError("expected a regular Servo media image")
        actual = system.describe_image(stream, blocks, bytes.fromhex(salt), generate=False)
    image = actual["system"]
    if (
        system.encode_metadata(actual) != raw_metadata
        or system.encode_metadata(verity) != system.encode_metadata(receipt.get("verity"))
        or image["sha256"] != receipt.get("image_sha256")
        or type(receipt.get("image_size_bytes")) is not int
        or image["size_bytes"] != receipt["image_size_bytes"]
    ):
        raise ValueError("verified image does not match the pinned Servo media receipt")

    readback = receipt.get("readback")
    worker = readback.get(WORKER_NAME) if isinstance(readback, dict) else None
    if (
        not isinstance(worker, dict)
        or readback.keys() != {WORKER_NAME}
        or worker.keys() != {"sha256", "size_bytes"}
        or not is_digest(worker["sha256"])
        or type(worker["size_bytes"]) is not int
        or not 1 <= worker["size_bytes"] <= blocks * system.DATA_BLOCK_SIZE
    ):
        raise ValueError("expected verified readback for the fixed Servo worker")

    canonical = system.encode_metadata({
        "architecture": "x86_64",
        "generation": generation,
        "image": image,
        "runtime_abi": 1,
        "schema": SCHEMA,
        "system_image_sha256": system_sha256,
        "verity": verity,
        "worker": worker,
    })
    return DOMAIN + canonical



def stage(
    medium: Path, receipt_sha256: str, running_system_sha256: str,
    destination: Path, sign_servo: Callable[[bytes], bytes],
) -> list[tuple[str, int, bytes]]:
    """Stage the authenticated-size Servo disk and return its initramfs entries."""
    preimage = make_preimage(medium, receipt_sha256, running_system_sha256, BOOT_GENERATION)
    payload = preimage[len(DOMAIN):]
    image = json.loads(payload)["image"]
    if image["size_bytes"] > BOOT_MAX_IMAGE_BYTES:
        raise ValueError("development Servo disk exceeds the boot receiver limit")
    signature = sign_servo(preimage)
    if not isinstance(signature, bytes) or len(signature) != 64:
        raise ValueError("development Servo signer did not provide a raw Ed25519 signature")
    stage_verified_image(
        medium / "geometry" / system.IMAGE_NAME, destination / BOOT_IMAGE,
        image["size_bytes"], image["sha256"], input_description="development Servo disk",
    )
    return [(BOOT_MOUNT, 0o40755, b""), (BOOT_DESCRIPTOR, 0o100644, payload + signature)]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--medium", type=Path, required=True)
    parser.add_argument("--receipt-sha256", required=True)
    parser.add_argument("--running-system-sha256", required=True)
    parser.add_argument("--generation", type=int, required=True)
    args = parser.parse_args()
    try:
        preimage = make_preimage(args.medium, args.receipt_sha256, args.running_system_sha256, args.generation)
    except (OSError, ValueError, system.VerityError) as exc:
        parser.exit(1, f"{exc}\n")
    sys.stdout.buffer.write(preimage)


if __name__ == "__main__":
    main()
