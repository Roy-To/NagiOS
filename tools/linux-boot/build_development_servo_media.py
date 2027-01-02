#!/usr/bin/env python3
"""Round-trip a pinned, baked-in-resource Servo worker in an unsigned development medium."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

from build_development_ai_media import readback
from development_local_ai_bundle import stage_verified_image
from prepare import InputError, validate_init_elf_fd
import release_system_image as system
from system_verity import SHA256_PATTERN


WORKER_NAME = "servo-worker-x86_64"


def build(worker: Path, worker_sha256: str, worker_size: int, blocks: int, output: Path) -> str:
    if not SHA256_PATTERN.fullmatch(worker_sha256) or worker_size <= 0:
        raise ValueError("invalid Servo worker pin")
    system.check_geometry(blocks)
    output = output.parent.resolve(strict=True) / output.name
    pin = {"sha256": worker_sha256, "size_bytes": worker_size}
    with tempfile.TemporaryDirectory(prefix=".servo-media-", dir=output.parent) as temporary:
        work = Path(temporary)
        staging = work / "staging"
        staging.mkdir(mode=0o700)
        staged_worker = staging / WORKER_NAME
        stage_verified_image(
            worker, staged_worker, worker_size, worker_sha256, input_description="development Servo worker",
        )
        # Check the private copy whose pinned bytes will be packed into ext4.
        with staged_worker.open("rb") as executable:
            try:
                validate_init_elf_fd(executable.fileno(), worker_size, "x86_64")
            except InputError as error:
                detail = str(error).replace("Nagi init", "Servo worker")
                raise ValueError(detail) from error
        staged_worker.chmod(0o555)
        geometry = work / "geometry"
        system.create_image(staging, geometry, blocks, "mke2fs")
        actual = readback(geometry / system.IMAGE_NAME, work, {WORKER_NAME: pin}, "debugfs")
        raw_metadata = (geometry / system.METADATA_NAME).read_bytes()
        metadata = json.loads(raw_metadata)
        receipt = system.encode_metadata({
            "scope": "unsigned_development_servo_media_candidate",
            "signed": False,
            "mounted": False,
            "activated": False,
            "image": "geometry/" + system.IMAGE_NAME,
            "image_sha256": metadata["system"]["sha256"],
            "image_size_bytes": metadata["system"]["size_bytes"],
            "geometry_metadata_sha256": hashlib.sha256(raw_metadata).hexdigest(),
            "readback": actual,
            "verity": metadata["verity"],
        })
        output.mkdir(mode=0o700)
        try:
            geometry.rename(output / "geometry")
            with (output / "readback.json").open("xb") as stream:
                stream.write(receipt)
        except OSError:
            shutil.rmtree(output)
            raise
        return hashlib.sha256(receipt).hexdigest()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("worker", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--worker-sha256", required=True)
    parser.add_argument("--worker-size", type=int, required=True)
    parser.add_argument("--data-blocks", type=int, required=True)
    args = parser.parse_args()
    try:
        print(build(args.worker, args.worker_sha256, args.worker_size, args.data_blocks, args.output))
    except (OSError, ValueError, system.VerityError, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
