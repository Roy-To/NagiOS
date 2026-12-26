#!/usr/bin/env python3
"""Create and verify a synthetic read-only model image, without release keys."""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

import release_system_image as system

DESCRIPTOR = "model-image.fixture.json"
SCHEMA = "nagi-local-ai-image-fixture-v1"
MAX_DESCRIPTOR = 16 * 1024
PAYLOADS = {
    "model.gguf": b"Nagi synthetic model fixture, not a real GGUF\n",
    "engine-x86_64": b"Nagi synthetic baseline engine, not executable code\n",
    "engine-x86_64-avx2": b"Nagi synthetic AVX2 engine, not executable code\n",
}
PROFILES = {
    "baseline": {"path": "engine-x86_64", "features": []},
    "avx2": {
        "path": "engine-x86_64-avx2",
        "features": ["avx", "avx2", "bmi2", "f16c", "fma", "sse4.2", "os-avx-state"],
    },
}


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def descriptor(generation: int, storage: dict) -> dict:
    return {
        "schema": SCHEMA,
        "generation": generation,
        "runtime_abi": 1,
        "profiles": PROFILES,
        "model": "model.gguf",
        "payloads": {
            name: {"size_bytes": len(data), "sha256": digest(data)}
            for name, data in PAYLOADS.items()
        },
        "storage": storage,
    }


def read_descriptor(path: Path) -> bytes:
    with path.open("rb") as source:
        raw = source.read(MAX_DESCRIPTOR + 1)
    if len(raw) > MAX_DESCRIPTOR:
        raise ValueError("fixture descriptor exceeds its size limit")
    return raw


def create(output: Path, generation: int, mke2fs: str) -> str:
    with tempfile.TemporaryDirectory(prefix="model-image-fixture-") as temporary:
        staging = Path(temporary)
        for name, payload in PAYLOADS.items():
            (staging / name).write_bytes(payload)
        system.create_image(staging, output, system.MIN_DATA_BLOCKS, mke2fs)
    storage = json.loads(read_descriptor(output / system.METADATA_NAME))
    raw = system.encode_metadata(descriptor(generation, storage))
    with (output / DESCRIPTOR).open("xb") as destination:
        destination.write(raw)
    (output / DESCRIPTOR).chmod(0o444)
    return digest(raw)


def verify(output: Path, pin: str, generation: int, debugfs: str) -> None:
    raw = read_descriptor(output / DESCRIPTOR)
    if digest(raw) != pin:
        raise ValueError("fixture descriptor does not match the supplied pin")
    record = json.loads(raw)
    storage = record["storage"]
    if raw != system.encode_metadata(descriptor(generation, storage)):
        raise ValueError("fixture version, generation or payload contract mismatch")
    if storage["verity"]["num_data_blocks"] != system.MIN_DATA_BLOCKS:
        raise ValueError("unexpected fixture geometry")
    image = (output / system.IMAGE_NAME).resolve(strict=True)
    system.verify_image(image, system.encode_metadata(storage))
    with tempfile.TemporaryDirectory(prefix="model-image-readback-") as temporary:
        for name, expected in PAYLOADS.items():
            subprocess.run(
                [debugfs, "-R", f"dump /{name} {name}", str(image)],
                cwd=temporary, check=True, capture_output=True,
            )
            with (Path(temporary) / name).open("rb") as observed:
                if observed.read(len(expected) + 1) != expected:
                    raise ValueError(f"synthetic payload mismatch: {name}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    build = commands.add_parser("create")
    build.add_argument("--mke2fs", default="mke2fs")
    read = commands.add_parser("verify")
    read.add_argument("--debugfs", default="debugfs")
    read.add_argument("--descriptor-sha256", required=True)
    for command in (build, read):
        command.add_argument("output", type=Path)
        command.add_argument("--generation", type=int, required=True)
    args = parser.parse_args()
    if not 1 <= args.generation <= 0xFFFFFFFFFFFFFFFF:
        parser.error("generation must be a nonzero unsigned 64-bit integer")
    try:
        if args.command == "create":
            print(create(args.output, args.generation, args.mke2fs))
        else:
            verify(args.output, args.descriptor_sha256, args.generation, args.debugfs)
    except (OSError, ValueError, KeyError, TypeError, system.VerityError, subprocess.SubprocessError) as exc:
        parser.exit(1, f"{exc}\n")


if __name__ == "__main__":
    main()
