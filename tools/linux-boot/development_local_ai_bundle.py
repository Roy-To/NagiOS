"""Assemble the optional E-4 media inputs for a development-only boot bundle."""

from collections.abc import Callable
import hashlib
import json
import os
from pathlib import Path
import stat
import tempfile
import tomllib

from prepare_development_model_media import (
    DOMAIN, MAX_METADATA, MAX_RECEIPT, make_preimage, read_bounded,
)

IMAGE_NAME = "local-ai-model.raw"
CPIO_DESCRIPTOR = "nagi-development-model-media.signed"
CPIO_MOUNT = "nagi-model"
GENERATION = 1


def stage_verified_image(
    source: Path, destination: Path, length: int, digest: str, *,
    input_description: str = "development model disk",
) -> None:
    """Hash the exact copied bytes and publish only an authenticated-length copy."""
    fd = os.open(source, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as media:
        info = os.fstat(media.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size != length:
            raise ValueError(f"{input_description} is not a regular file of the pinned size")
        sha = hashlib.sha256()
        with tempfile.NamedTemporaryFile(dir=destination.parent, prefix=".model-copy-") as staging:
            remaining = length
            while remaining:
                chunk = media.read(min(1024 * 1024, remaining))
                if not chunk:
                    raise ValueError(f"{input_description} became shorter during copy")
                staging.write(chunk)
                sha.update(chunk)
                remaining -= len(chunk)
            if media.read(1) or sha.hexdigest() != digest:
                raise ValueError(f"{input_description} SHA-256 differs from the pinned image")
            staging.flush()
            os.fchmod(staging.fileno(), 0o444)
            os.fsync(staging.fileno())
            # A new bundle may publish the staged inode exactly once.
            os.link(staging.name, destination)


def stage(
    source: Path,
    receipt_sha256: str,
    models_lock: Path,
    running_system_sha256: str,
    destination: Path,
    sign_development: Callable[[bytes], bytes],
) -> list[tuple[str, int, bytes]]:
    """Prepare the model disk and CPIO entries using the caller's existing test signer."""
    model = tomllib.loads(models_lock.read_text(encoding="utf-8"))["models"]["granite_4_2_3b"]
    raw_receipt = read_bounded(source / "readback.json", MAX_RECEIPT)
    geometry = source / "geometry"
    metadata = read_bounded(geometry / "system-boot-metadata.unsigned.json", MAX_METADATA)
    preimage = make_preimage(
        raw_receipt, receipt_sha256, metadata, running_system_sha256,
        GENERATION, model["revision"], model["license_reference"],
    )
    payload = preimage[len(DOMAIN):]
    record = json.loads(payload)
    pinned_model = {"sha256": model["sha256"], "size_bytes": model["size_bytes"]}
    if record["model"]["id"] != "granite_4_2_3b" or record["model"]["file"] != pinned_model:
        raise ValueError("development model payload differs from models.lock")

    image = record["image"]
    stage_verified_image(
        geometry / "system.raw", destination / IMAGE_NAME, image["size_bytes"], image["sha256"],
    )
    signature = sign_development(preimage)
    if not isinstance(signature, bytes) or len(signature) != 64:
        raise ValueError("development model signer did not provide a raw Ed25519 signature")
    return [(CPIO_MOUNT, 0o40755, b""), (CPIO_DESCRIPTOR, 0o100644, payload + signature)]
