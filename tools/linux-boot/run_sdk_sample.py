#!/usr/bin/env python3
"""Verify the native SDK sample through a signed development System and Data."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import tempfile
from pathlib import Path

from main_image_evidence import evidence
from package_inventory_observation import SDK_SAMPLE_ID, read_installed_inventory
from run_main_image_flow import Flow, Guest

MARKER = "nagi-init: development SDK sample exact reap"
RECEIPT = re.compile(
    rf"{MARKER} generation=([1-9][0-9]{{0,19}}) executable_sha256=([0-9a-f]{{64}})"
    r" no_undeclared_grant=true retired=true"
)
SCOPE = "development_sdk_sample"


def checked_sample(lines, installed):
    markers = [line.strip() for line in lines if line.startswith(MARKER)]
    witness = RECEIPT.fullmatch(markers[0]) if len(markers) == 1 else None
    if (witness is None or int(witness[1]) != installed["generation"]
            or witness[2] != installed["executable_sha256"]):
        raise ValueError("SDK sample launch does not match its stopped Data generation")
    return {**installed, "no_undeclared_grant": True, "retired": True}


def run(bundle, scratch, source, public_key, receipt_tool):
    identity = evidence(bundle, source)
    build = json.loads((bundle / "build.json").read_text())
    if build.get("sdk_sample") is not True:
        raise ValueError("the pinned bundle does not contain the SDK sample")
    data = scratch / "data.raw"
    shutil.copyfile(bundle / "data-template.raw", data)
    with data.open("rb") as original:
        before = os.fstat(original.fileno())
        if hashlib.file_digest(original, "sha256").hexdigest() != identity["artifacts"]["data-template.raw"]:
            raise ValueError("SDK sample Data copy differs from the verified template")
        guest = Guest(bundle, scratch, 1)
        try:
            media = guest.boot_media(bundle)
            flow = Flow(bundle, scratch, "en")
            flow.register_and_unlock(guest)
            guest.wait_for(MARKER, 30)
        finally:
            guest.stop()
        if not os.path.samestat(before, data.lstat()):
            raise ValueError("SDK sample Data image was replaced")
        installed = read_installed_inventory(
            data, bundle / "system.raw", public_key, receipt_tool, include_sdk_sample=True,
        )[SDK_SAMPLE_ID]
        sample = checked_sample(guest.lines(), installed)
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
    with args.result.open("x", encoding="utf-8") as stream:
        json.dump(result, stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    main()
