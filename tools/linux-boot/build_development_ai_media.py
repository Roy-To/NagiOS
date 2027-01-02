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
from fresh_output_directory import format_output_error, fresh_output_directory, require_absent


# The reviewed archive from the Ubuntu job that executed both of these ELFs.
WORKER_CI = {
    "artifact": 18391750401,
    "attempt": 1,
    "job": 164464928323,
    "pr_head": "dc872daccc8ab7fa0515563c11bb8f18538b5bc6",
    "run": 53111074576,
    "source": "cc508408f6524279d4a27b5400bcf3e451de4b21",
    "archive_sha256": "e9865b27da9096594e9d4e0800a7d62828f6b90f0acb8f5f49cbb59aac40d0a5",
}
WORKERS = {
    "engine-x86_64": {
        "sha256": "6d74af9fe56850e2ba47752064f0531b0c74ee905f405e651893c6672d86b87e",
        "size_bytes": 5872144,
    },
    "engine-x86_64-avx2": {
        "sha256": "eb6dc17ed018b4c967897951b5a2c0b6fafcf25d4700f4073d215324228fd356",
        "size_bytes": 6203984,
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
    with fresh_output_directory(output) as output:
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


def output_path(path):
    """Resolve the parent without following an existing final path symlink."""
    path = Path(path)
    if path.name in ("", ".", ".."):
        raise ValueError("output must name a new directory")
    return path.parent.resolve() / path.name


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("models_lock", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--model", type=Path, help="Use a previously downloaded model after checking its lock")
    args = parser.parse_args()
    try:
        output = output_path(args.output)
        require_absent(output)
        with args.models_lock.open("rb") as lock:
            model = tomllib.load(lock)["models"][MODEL_LOCK_KEY]
        if args.model is not None:
            print(build(args.archive, args.model, model, output))
            return
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "llama"))
        benchmark = importlib.import_module("measure-granite")
        with tempfile.TemporaryDirectory(prefix=".e4-model-", dir=output.parent) as cache:
            model_path = benchmark.fetch_model(Path(cache), model)
            model_path.chmod(0o444)
            print(build(args.archive, model_path, model, output))
    except (OSError, KeyError, ValueError, system.VerityError, zipfile.BadZipFile, subprocess.CalledProcessError) as error:
        parser.error(format_output_error(error))


if __name__ == "__main__":
    main()
