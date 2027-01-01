#!/usr/bin/env python3
"""Rebuild unsigned E-4 media inside the development runner, without uploading it."""

import argparse
import hashlib
import importlib
import json
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import tomllib
import zipfile

import release_system_image as system


# The reviewed archive from the Ubuntu job that executed both of these ELFs.
WORKER_CI = {
    "artifact": 18375657117,
    "attempt": 1,
    "job": 164348984667,
    "pr_head": "7735535a36399f092ce762ecef69e3eed35d1547",
    "run": 53073073277,
    "source": "e8ba40b4d335ecb47086cc29114e3e67a5629c8e",
    "archive_sha256": "5ea8b9725303a6cd1837baf0c3a71679938623c512b1c5ccebb5eadd17e1d36c",
}
WORKERS = {
    "engine-x86_64": {
        "sha256": "861e2897786680d78c6d48ff15d173e72821bcabb4ea1c0c2f9d1cdc74429f62",
        "size_bytes": 5872208,
    },
    "engine-x86_64-avx2": {
        "sha256": "f647fa886fbbd90d6966310444e496918171677762b7d343fc1fae5eb5910600",
        "size_bytes": 6204048,
    },
}
MODEL_LOCK_KEY = "granite_4_2_3b"
DATA_BLOCKS = 583792


def identity(path):
    with path.open("rb") as source:
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    return {"sha256": digest, "size_bytes": path.stat().st_size}


def stage_workers(archive, staging):
    if identity(archive)["sha256"] != WORKER_CI["archive_sha256"]:
        raise ValueError("archive differs from the reviewed Ubuntu job")
    with zipfile.ZipFile(archive) as package:
        expected_names = {*WORKERS, "SHA256SUMS", "pull-request-head.txt", "source-commit.txt"}
        names = package.namelist()
        if set(names) != expected_names or len(names) != len(expected_names):
            raise ValueError("unexpected entries in the reviewed worker archive")
        for name, pin in WORKERS.items():
            entry = package.getinfo(name)
            mode = stat.S_IFMT(entry.external_attr >> 16)
            if entry.file_size != pin["size_bytes"] or mode not in (0, stat.S_IFREG):
                raise ValueError(f"unexpected size or type for {name}")
            target = staging / name
            with target.open("xb") as stream:
                stream.write(package.read(entry))
            if identity(target) != pin:
                raise ValueError(f"{name} differs from the executed ELF")
            target.chmod(0o555)


def readback(image, temporary, payloads, debugfs):
    actual = {}
    for name, pin in payloads.items():
        path = temporary / "payload"
        subprocess.run(
            [debugfs, "-R", f"dump /{name} payload", str(image)],
            cwd=temporary, check=True, capture_output=True,
        )
        actual[name] = identity(path)
        if actual[name] != pin:
            raise ValueError(f"readback differs from the pinned {name}")
        path.unlink()
    return actual


def build(archive, model_path, model, output, *, mke2fs="mke2fs", debugfs="debugfs"):
    output.mkdir(mode=0o700)
    geometry = output / "geometry"
    model_pin = {key: model[key] for key in ("sha256", "size_bytes")}
    if identity(model_path) != model_pin:
        raise ValueError("model differs from models.lock")
    with tempfile.TemporaryDirectory(prefix=".e4-stage-", dir=output) as name:
        temporary = Path(name)
        staging = temporary / "staging"
        staging.mkdir(mode=0o700)
        stage_workers(archive, staging)
        (staging / "model.gguf").hardlink_to(model_path)
        system.create_image(staging, geometry, DATA_BLOCKS, mke2fs)
        image_path = geometry / system.IMAGE_NAME
        actual = readback(image_path, temporary, {**WORKERS, "model.gguf": model_pin}, debugfs)
    metadata = (geometry / system.METADATA_NAME).read_bytes()
    description = json.loads(metadata)
    receipt = {
        "scope": "unsigned_development_e4_media_candidate",
        "signed": False,
        "mounted": False,
        "activated": False,
        "image": "geometry/system.raw",
        "image_sha256": description["system"]["sha256"],
        "image_size_bytes": description["system"]["size_bytes"],
        "geometry_metadata_sha256": hashlib.sha256(metadata).hexdigest(),
        "model_lock_key": MODEL_LOCK_KEY,
        "readback": actual,
        "verity": description["verity"],
        "worker_ci": WORKER_CI,
    }
    raw = system.encode_metadata(receipt)
    with (output / "readback.json").open("xb") as stream:
        stream.write(raw)
    return hashlib.sha256(raw).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("models_lock", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--model", type=Path, help="Use a previously downloaded model after checking its lock")
    args = parser.parse_args()
    try:
        with args.models_lock.open("rb") as lock:
            model = tomllib.load(lock)["models"][MODEL_LOCK_KEY]
        if args.model is not None:
            print(build(args.archive, args.model, model, args.output.resolve()))
            return
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "llama"))
        benchmark = importlib.import_module("measure-granite")
        with tempfile.TemporaryDirectory(prefix=".e4-model-", dir=args.output.parent) as cache:
            model_path = benchmark.fetch_model(Path(cache), model)
            model_path.chmod(0o444)
            print(build(args.archive, model_path, model, args.output.resolve()))
    except (OSError, KeyError, ValueError, system.VerityError, zipfile.BadZipFile, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
