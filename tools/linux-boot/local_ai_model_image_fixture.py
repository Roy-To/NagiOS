#!/usr/bin/env python3
"""Create and verify a synthetic read-only model image, without release keys."""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import select
import stat
import subprocess
import tempfile
import time
from typing import BinaryIO

import release_system_image as system

DESCRIPTOR = "model-image.fixture.json"
SCHEMA = "nagi-local-ai-image-fixture-v1"
MAX_DESCRIPTOR = 16 * 1024
READBACK_CHUNK_BYTES = 256 * 1024
DEBUGFS_READBACK_SECONDS = 10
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


def require_generation(generation: int) -> None:
    if type(generation) is not int or not 1 <= generation <= 0xFFFFFFFFFFFFFFFF:
        raise ValueError("generation must be a nonzero unsigned 64-bit integer")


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
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
        metadata = os.fstat(source.fileno())
        if not stat.S_ISREG(metadata.st_mode):
            raise ValueError("fixture descriptor is not a regular file")
        if metadata.st_size > MAX_DESCRIPTOR:
            raise ValueError("fixture descriptor exceeds its size limit")
        raw = source.read(MAX_DESCRIPTOR + 1)
    if len(raw) > MAX_DESCRIPTOR:
        raise ValueError("fixture descriptor exceeds its size limit")
    return raw


def sync_directory(path: Path) -> None:
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def create(output: Path, generation: int, mke2fs: str) -> str:
    require_generation(generation)
    with tempfile.TemporaryDirectory(prefix="model-image-fixture-") as temporary:
        staging = Path(temporary)
        for name, payload in PAYLOADS.items():
            (staging / name).write_bytes(payload)
        system.create_image(staging, output, system.MIN_DATA_BLOCKS, mke2fs)
    descriptor_path = output / DESCRIPTOR
    descriptor_created = False
    try:
        storage = json.loads(read_descriptor(output / system.METADATA_NAME))
        raw = system.encode_metadata(descriptor(generation, storage))
        with descriptor_path.open("xb") as destination:
            descriptor_created = True
            destination.write(raw)
            destination.flush()
            os.fchmod(destination.fileno(), 0o444)
            os.fsync(destination.fileno())
        sync_directory(output)
        sync_directory(output.parent)
    except (OSError, ValueError, KeyboardInterrupt):
        if descriptor_created:
            descriptor_path.unlink()
        (output / system.METADATA_NAME).unlink()
        (output / system.IMAGE_NAME).unlink()
        output.rmdir()
        raise
    return digest(raw)


@dataclass(frozen=True)
class VerifiedFixture:
    generation: int
    descriptor_sha256: str

    def select_runtime(self, features: set[str]) -> dict:
        profile = "avx2" if features.issuperset(PROFILES["avx2"]["features"]) else "baseline"
        engine = PROFILES[profile]["path"]
        return {
            "generation": self.generation,
            "descriptor_sha256": self.descriptor_sha256,
            "profile": profile,
            "engine_sha256": digest(PAYLOADS[engine]),
            "model_sha256": digest(PAYLOADS["model.gguf"]),
        }


def stage_image(source: BinaryIO, destination: Path, size: int) -> None:
    remaining = size
    with destination.open("xb") as staged:
        while remaining:
            chunk = source.read(min(remaining, READBACK_CHUNK_BYTES))
            if not chunk:
                raise ValueError("fixture image length changed during staging")
            staged.write(chunk)
            remaining -= len(chunk)
        if source.read(1):
            raise ValueError("fixture image length changed during staging")
        os.fchmod(staged.fileno(), 0o400)


def readback_payload(command: list[str], expected: bytes, name: str) -> None:
    deadline = time.monotonic() + DEBUGFS_READBACK_SECONDS
    with subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
    ) as readback:
        assert readback.stdout is not None
        try:
            observed = bytearray()
            limit = len(expected) + 1
            while len(observed) < limit:
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not select.select([readback.stdout], [], [], remaining)[0]:
                    raise subprocess.TimeoutExpired(command, DEBUGFS_READBACK_SECONDS)
                chunk = os.read(readback.stdout.fileno(), limit - len(observed))
                if not chunk:
                    break
                observed.extend(chunk)
            if observed != expected:
                raise ValueError(f"synthetic payload mismatch: {name}")
            if readback.wait(timeout=max(0, deadline - time.monotonic())) != 0:
                raise subprocess.CalledProcessError(readback.returncode, command)
        finally:
            if readback.poll() is None:
                readback.kill()


def verify(output: Path, pin: str, generation: int, debugfs: str) -> VerifiedFixture:
    require_generation(generation)
    raw = read_descriptor(output / DESCRIPTOR)
    if digest(raw) != pin:
        raise ValueError("fixture descriptor does not match the supplied pin")
    record = json.loads(raw)
    if not isinstance(record, dict) or not isinstance(record.get("storage"), dict):
        raise ValueError("fixture descriptor and storage must be objects")
    storage = record["storage"]
    if raw != system.encode_metadata(descriptor(generation, storage)):
        raise ValueError("fixture version, generation or payload contract mismatch")
    image_metadata = storage.get("system")
    verity = storage.get("verity")
    if not isinstance(image_metadata, dict) or not isinstance(verity, dict):
        raise ValueError("fixture system and verity must be objects")
    blocks = verity.get("num_data_blocks")
    if type(blocks) is not int or blocks != system.MIN_DATA_BLOCKS:
        raise ValueError("unexpected fixture geometry")
    size = image_metadata.get("size_bytes")
    expected_size = (
        blocks * system.DATA_BLOCK_SIZE + system._expected_tree_blocks(blocks) * system.HASH_BLOCK_SIZE
    )
    if type(size) is not int or size != expected_size:
        raise ValueError("fixture image length does not match its geometry")
    fd = os.open(output / system.IMAGE_NAME, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
        metadata = os.fstat(source.fileno())
        if not stat.S_ISREG(metadata.st_mode) or metadata.st_size != size:
            raise ValueError("fixture image is not a regular file of the expected size")
        with tempfile.TemporaryDirectory(prefix="model-image-readback-") as temporary:
            image = Path(temporary) / system.IMAGE_NAME
            stage_image(source, image, size)
            source.close()
            system.verify_image(image, system.encode_metadata(storage))
            for name, expected in PAYLOADS.items():
                command = [debugfs, "-R", f"cat /{name}", str(image)]
                readback_payload(command, expected, name)
    return VerifiedFixture(generation, pin)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    build = commands.add_parser("create")
    build.add_argument("--mke2fs", default="mke2fs")
    read = commands.add_parser("verify")
    select = commands.add_parser("select-runtime")
    select.add_argument("--cpu-feature", action="append", default=[])
    for command in (read, select):
        command.add_argument("--debugfs", default="debugfs")
        command.add_argument("--descriptor-sha256", required=True)
    for command in (build, read, select):
        command.add_argument("output", type=Path)
        command.add_argument("--generation", type=int, required=True)
    args = parser.parse_args()
    try:
        require_generation(args.generation)
    except ValueError as exc:
        parser.error(str(exc))
    try:
        if args.command == "create":
            print(create(args.output, args.generation, args.mke2fs))
        else:
            verified = verify(args.output, args.descriptor_sha256, args.generation, args.debugfs)
            if args.command == "select-runtime":
                print(json.dumps(verified.select_runtime(set(args.cpu_feature)), sort_keys=True))
    except (OSError, ValueError, KeyError, TypeError, system.VerityError, subprocess.SubprocessError) as exc:
        parser.exit(1, f"{exc}\n")


if __name__ == "__main__":
    main()
