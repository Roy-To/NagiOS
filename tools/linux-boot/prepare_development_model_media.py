#!/usr/bin/env python3
"""Emit the unsigned E-4 signing preimage from a pinned development media readback."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import stat
import sys

import release_system_image as system
from system_verity import SHA256_PATTERN, _expected_tree_blocks


SCHEMA = "nagi-development-model-media-v1"
DOMAIN = SCHEMA.encode("ascii") + b"\0"
MAX_METADATA = 4096
MAX_RECEIPT = 16384
FILES = {"model.gguf", "engine-x86_64", "engine-x86_64-avx2"}


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def is_digest(value) -> bool:
    return isinstance(value, str) and SHA256_PATTERN.fullmatch(value) is not None


def read_bounded(path: Path, maximum: int) -> bytes:
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise ValueError("expected a regular metadata file")
        data = stream.read(maximum + 1)
    if len(data) > maximum:
        raise ValueError("metadata exceeds its size limit")
    return data


def make_preimage(
    raw_receipt: bytes,
    receipt_sha256: str,
    raw_geometry: bytes,
    running_system_sha256: str,
    generation: int,
    model_revision: str,
    terms_ref: str,
) -> bytes:
    if not is_digest(running_system_sha256):
        raise ValueError("expected the exact running System SHA-256")
    if type(generation) is not int or not 1 <= generation < 1 << 64:
        raise ValueError("generation must be a nonzero u64")
    if len(raw_receipt) > MAX_RECEIPT or digest(raw_receipt) != receipt_sha256:
        raise ValueError("development media receipt SHA-256 mismatch")
    receipt = json.loads(raw_receipt)
    if (
        not isinstance(receipt, dict)
        or receipt.get("scope") != "unsigned_development_e4_media_candidate"
        or any(receipt.get(key) is not False for key in ("signed", "mounted", "activated"))
    ):
        raise ValueError("expected an unsigned development media receipt")
    if len(raw_geometry) > MAX_METADATA or digest(raw_geometry) != receipt.get("geometry_metadata_sha256"):
        raise ValueError("geometry SHA-256 does not match the pinned receipt")

    geometry = json.loads(raw_geometry)
    if not isinstance(geometry, dict) or geometry.get("schema") != "nagi-system-verity-unsigned-v1":
        raise ValueError("expected the existing unsigned verity geometry")
    image = geometry.get("system")
    verity = geometry.get("verity")
    if (
        not isinstance(image, dict)
        or image.keys() != {"sha256", "data_sha256", "size_bytes"}
        or not isinstance(verity, dict)
        or not is_digest(image["sha256"])
        or not is_digest(image["data_sha256"])
        or not is_digest(verity.get("root_digest"))
        or not is_digest(verity.get("salt"))
    ):
        raise ValueError("invalid image geometry")
    if (
        image["sha256"] != receipt.get("image_sha256")
        or image["size_bytes"] != receipt.get("image_size_bytes")
        or verity != receipt.get("verity")
    ):
        raise ValueError("image geometry does not match the pinned receipt")

    blocks = verity.get("num_data_blocks")
    system.check_geometry(blocks)
    tree_blocks = _expected_tree_blocks(blocks)
    data_bytes = blocks * system.DATA_BLOCK_SIZE
    expected_verity = {
        "algorithm": "sha256", "data_block_size": system.DATA_BLOCK_SIZE,
        "format_version": 1, "hash_block_size": system.HASH_BLOCK_SIZE,
        "hash_start_block": blocks, "num_data_blocks": blocks, "tree_blocks": tree_blocks,
        "root_digest": verity["root_digest"], "salt": verity["salt"],
    }
    if (
        system.encode_metadata(verity) != system.encode_metadata(expected_verity)
        or type(image["size_bytes"]) is not int
        or image["size_bytes"] != data_bytes + tree_blocks * system.HASH_BLOCK_SIZE
    ):
        raise ValueError("unsupported image geometry")

    readback = receipt.get("readback")
    if not isinstance(readback, dict) or readback.keys() != FILES:
        raise ValueError("expected readback for all three fixed payloads")
    for file in readback.values():
        if (
            not isinstance(file, dict)
            or file.keys() != {"sha256", "size_bytes"}
            or not is_digest(file["sha256"])
            or type(file["size_bytes"]) is not int
            or not 1 <= file["size_bytes"] <= data_bytes
        ):
            raise ValueError("invalid readback payload")
    model_id = receipt.get("model_lock_key")
    for label in (model_id, model_revision, terms_ref):
        if not isinstance(label, str) or not label.strip() or not label.isascii() or not label.isprintable():
            raise ValueError("expected explicit printable model identity, revision and terms reference")

    canonical = system.encode_metadata({
        "architecture": "x86_64",
        "generation": generation,
        "image": image,
        "model": {
            "file": readback["model.gguf"], "id": model_id, "revision": model_revision,
            "terms_ref": terms_ref,
        },
        "runtime_abi": 1,
        "schema": SCHEMA,
        "system_image_sha256": running_system_sha256,
        "verity": verity,
        "workers": {"baseline": readback["engine-x86_64"], "avx2": readback["engine-x86_64-avx2"]},
    })
    if len(canonical) > MAX_METADATA:
        raise ValueError("development descriptor exceeds its size limit")
    return DOMAIN + canonical


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--receipt", type=Path, required=True)
    parser.add_argument("--receipt-sha256", required=True)
    parser.add_argument("--geometry", type=Path, required=True)
    parser.add_argument("--running-system-sha256", required=True)
    parser.add_argument("--generation", type=int, required=True)
    parser.add_argument("--model-revision", required=True)
    parser.add_argument("--terms-ref", required=True)
    args = parser.parse_args()
    try:
        preimage = make_preimage(
            read_bounded(args.receipt, MAX_RECEIPT),
            args.receipt_sha256,
            read_bounded(args.geometry, MAX_METADATA),
            args.running_system_sha256,
            args.generation,
            args.model_revision,
            args.terms_ref,
        )
    except (OSError, ValueError) as exc:
        parser.exit(1, f"{exc}\n")
    sys.stdout.buffer.write(preimage)


if __name__ == "__main__":
    main()
