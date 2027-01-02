#!/usr/bin/env python3
"""Verify the native SDK sample through a signed development System and Data."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import tempfile
import time
from pathlib import Path

from main_image_evidence import evidence
from package_inventory_observation import SDK_SAMPLE_ID, read_installed_inventory
from run_main_image_flow import FAILURE_MARKERS, Flow, Guest

MARKER = "nagi-init: development SDK sample exact reap"
RECEIPT = re.compile(
    rf"{MARKER} generation=([1-9][0-9]{{0,19}}) executable_sha256=([0-9a-f]{{64}})"
    r" no_undeclared_grant=true retired=true"
)
OOM = re.compile(r"out of memory|oom-kill|oom_reaper", re.I)
SCOPE = "development_sdk_sample"


def sample_witness(serial, *, pending_ok=False):
    for failure in FAILURE_MARKERS:
        if failure in serial:
            raise ValueError(f"SDK sample guest failed: {failure}")
    if OOM.search(serial):
        raise ValueError("SDK sample guest failed: out of memory")
    complete, _, trailing = serial.rpartition("\n")
    markers = [line.rstrip("\r") for line in complete.split("\n") if line.startswith(MARKER)]
    if pending_ok and not markers:
        return None
    witness = RECEIPT.fullmatch(markers[0]) if len(markers) == 1 else None
    if witness is None or trailing.startswith(MARKER):
        raise ValueError("SDK sample launch does not match its stopped Data generation")
    return witness


def wait_for_sample_witness(guest, timeout) -> tuple[re.Match[str], bytes]:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        exited = guest.process.poll() is not None
        witness = None
        serial = b""
        if guest.serial.exists():
            serial = guest.serial.read_bytes()
            witness = sample_witness(serial.decode("utf-8", errors="replace"), pending_ok=True)
        if exited or (witness is not None and guest.process.poll() is not None):
            raise RuntimeError("QEMU exited before the SDK sample witness was confirmed")
        if witness is not None:
            if time.monotonic() >= deadline:
                break
            return witness, serial
        time.sleep(0.2)
    raise TimeoutError("SDK sample witness was not confirmed before the deadline")


def checked_sample(witness, installed):
    if int(witness[1]) != installed["generation"] or witness[2] != installed["executable_sha256"]:
        raise ValueError("SDK sample launch does not match its stopped Data generation")
    return {**installed, "no_undeclared_grant": True, "retired": True}


def system_state(path):
    observed = path.lstat()
    if not stat.S_ISREG(observed.st_mode):
        raise ValueError("SDK sample System image must be a regular file")
    return (observed.st_dev, observed.st_ino, observed.st_size,
            observed.st_mtime_ns, observed.st_ctime_ns)


def run(bundle, scratch, source, public_key, receipt_tool):
    system = bundle / "system.raw"
    fixed_system = system_state(system)

    def check_system():
        if system_state(system) != fixed_system:
            raise ValueError("SDK sample System image changed")

    identity = evidence(bundle, source)
    check_system()
    build = json.loads((bundle / "build.json").read_text())
    if build.get("sdk_sample") is not True:
        raise ValueError("the pinned bundle does not contain the SDK sample")
    data = scratch / "data.raw"
    shutil.copyfile(bundle / "data-template.raw", data)
    with data.open("rb") as original:
        before = os.fstat(original.fileno())
        if hashlib.file_digest(original, "sha256").hexdigest() != identity["artifacts"]["data-template.raw"]:
            raise ValueError("SDK sample Data copy differs from the verified template")
        if not os.path.samestat(before, data.lstat()):
            raise ValueError("SDK sample Data image was replaced")
        check_system()
        guest = Guest(bundle, scratch, 1)
        try:
            media = guest.boot_media(bundle)
            check_system()
            if not os.path.samestat(before, data.lstat()):
                raise ValueError("SDK sample Data image was replaced")
            flow = Flow(bundle, scratch, "en")
            flow.register_and_unlock(guest)
            live_witness, live_serial = wait_for_sample_witness(guest, 30)
        except BaseException as primary:
            try:
                guest.stop()
            except (OSError, RuntimeError, subprocess.SubprocessError) as cleanup:
                primary.add_note(f"QEMU cleanup failed ({type(cleanup).__name__})")
            raise
        if not guest.stop():
            raise ValueError("QEMU did not exit successfully with an acknowledged SDK sample quit")
        check_system()
        if not os.path.samestat(before, data.lstat()):
            raise ValueError("SDK sample Data image was replaced")
        stopped_serial = guest.serial.read_bytes()
        witness = sample_witness(stopped_serial.decode("utf-8", errors="replace"))
        if witness.groups() != live_witness.groups():
            raise ValueError("SDK sample witness changed after QEMU stopped")
        if not stopped_serial.startswith(live_serial):
            raise ValueError("SDK sample serial changed after QEMU stopped")
        installed = read_installed_inventory(
            data, system, public_key, receipt_tool,
            stopped_serial.decode("utf-8", errors="replace").splitlines(),
            include_sdk_sample=True, expected_data_identity=before,
        )[SDK_SAMPLE_ID]
        check_system()
        sample = checked_sample(witness, installed)
        if sample["executable_sha256"] != build.get("sdk_sample_executable_sha256"):
            raise ValueError("SDK sample receipt differs from the built ELF")
        if not os.path.samestat(before, data.lstat()):
            raise ValueError("SDK sample Data image was replaced")
    return {
        **identity, "scope": SCOPE, "passed": True, "release_accepted": False,
        "boot_media": media, "sample": sample,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("result", type=Path)
    parser.add_argument("--source", required=True)
    parser.add_argument("--public-key", type=Path, required=True)
    parser.add_argument("--receipt-tool", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="nagi-sdk-sample-") as directory:
        result = run(args.bundle.resolve(), Path(directory), args.source,
                     args.public_key.resolve(), args.receipt_tool.resolve())
    # Expose only a complete receipt and preserve exclusive result creation.
    with tempfile.TemporaryDirectory(dir=args.result.parent, prefix=".sdk-result-") as directory:
        staged = Path(directory) / args.result.name
        with staged.open("x", encoding="utf-8") as stream:
            json.dump(result, stream, indent=2)
            stream.write("\n")
        os.link(staged, args.result)


if __name__ == "__main__":
    main()
