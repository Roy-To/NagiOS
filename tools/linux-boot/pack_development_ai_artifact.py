#!/usr/bin/env python3
"""Prepare a local ZIP handoff of the three reviewed E-4 media inputs."""

import argparse
import hashlib
import json
import os
import stat
import tempfile
import zipfile
from pathlib import Path

from extract_development_ai_artifact import EXPECTED, MAX_MODEL_DISK
from prepare_development_model_media import is_digest, read_bounded

RECEIPT, GEOMETRY, MODEL_DISK = EXPECTED


def pack(source, archive, receipt_sha):
    receipt_bytes = read_bounded(source / RECEIPT, EXPECTED[RECEIPT])
    if not is_digest(receipt_sha) or hashlib.sha256(receipt_bytes).hexdigest() != receipt_sha:
        raise ValueError("receipt differs from the reviewed media input")
    receipt = json.loads(receipt_bytes)
    if (
        not isinstance(receipt, dict)
        or receipt.get("scope") != "unsigned_development_e4_media_candidate"
        or any(receipt.get(key) is not False for key in ("signed", "mounted", "activated"))
    ):
        raise ValueError("expected a receipt for unsigned development media")
    geometry = read_bounded(source / GEOMETRY, EXPECTED[GEOMETRY])
    image_sha, image_size = receipt.get("image_sha256"), receipt.get("image_size_bytes")
    if (hashlib.sha256(geometry).hexdigest() != receipt.get("geometry_metadata_sha256")
            or not is_digest(image_sha) or type(image_size) is not int
            or not 0 < image_size <= MAX_MODEL_DISK):
        raise ValueError("invalid pinned geometry or image")
    if archive.exists():
        raise FileExistsError(archive)
    fd = os.open(source / MODEL_DISK, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as model, tempfile.NamedTemporaryFile(dir=archive.parent) as staging:
        info = os.fstat(model.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size != image_size:
            raise ValueError("image differs from the pinned type or length")
        image_digest = hashlib.sha256()
        with zipfile.ZipFile(staging, "w") as output:
            output.writestr(RECEIPT, receipt_bytes)
            output.writestr(GEOMETRY, geometry)
            with output.open(MODEL_DISK, "w", force_zip64=True) as payload:
                remaining = image_size
                while remaining:
                    chunk = model.read(min(1024 * 1024, remaining))
                    if not chunk:
                        raise ValueError("image became shorter during packaging")
                    remaining -= len(chunk)
                    image_digest.update(chunk)
                    payload.write(chunk)
                if model.read(1) or image_digest.hexdigest() != image_sha:
                    raise ValueError("image differs from the pinned digest")
        staging.flush()
        os.fsync(staging.fileno())
        staging.seek(0)
        artifact_sha = hashlib.file_digest(staging, "sha256").hexdigest()
        os.link(staging.name, archive)
    return {"archive_sha256": artifact_sha, "receipt_sha256": receipt_sha, "image_sha256": image_sha}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--receipt-sha256", required=True)
    args = parser.parse_args()
    try:
        print(json.dumps(pack(args.source, args.archive, args.receipt_sha256), indent=2))
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
