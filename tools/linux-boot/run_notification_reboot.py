#!/usr/bin/env python3
"""Verify one original Identity notification across two boots of the same development Data."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import shutil
import tempfile
from pathlib import Path

from main_image_data import DataError
from main_image_evidence import input_acceptance_preflight
from notification_snapshot_receipt import (
    observe_development_boot, pin_notification_data, verify_development_reboot,
)
from run_main_image_flow import DISPLAY_READY, Flow, Guest


MARKER = "NAGI_DEV_NOTIFICATION_REBOOT"
WITNESS = re.compile(
    rf"{MARKER} phase=(marked-read|reopened-dismissed) id_sha256=([0-9a-f]{{64}})"
)


def witness(lines, phase: str) -> str:
    entries = [line.strip() for line in lines if MARKER in line]
    if len(entries) != 1:
        raise DataError("expected one notification phase witness")
    observed = WITNESS.fullmatch(entries[0])
    if observed is None or observed[1] != phase:
        raise DataError("unexpected notification phase witness")
    return observed[2]


def run(bundle: Path, scratch: Path, source: str) -> dict:
    preflight = input_acceptance_preflight(bundle, source)
    if json.loads((bundle / "build.json").read_text()).get("notification_reboot") is not True:
        raise DataError("the pinned bundle does not contain the notification reboot fixture")
    data_image = scratch / "data.raw"
    shutil.copyfile(bundle / "data-template.raw", data_image)
    with data_image.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != preflight["artifacts"]["data-template.raw"]:
            raise DataError("notification Data copy differs from the verified template")

    flow = Flow(bundle, scratch, "en", include_home=True)
    with pin_notification_data(data_image) as data:
        observations = []
        media = {}
        for boot, phase in enumerate(("marked-read", "reopened-dismissed"), start=1):
            data.verify()
            guest = Guest(bundle, scratch, boot)
            try:
                label = "initial_boot" if boot == 1 else "same_data_reboot"
                media[label] = guest.boot_media(bundle)
                if boot == 1:
                    flow.register_and_unlock(guest)
                else:
                    guest.wait_for(DISPLAY_READY, 120)
                    flow.unlock(guest, "after notification fixture reboot")
                guest.wait_for(MARKER, 30)
                digest = witness(guest.lines(), phase)
            finally:
                guest.stop()
            observations.append(observe_development_boot(data, digest, reboot=boot == 2))
        observed = verify_development_reboot(*observations)
    return {
        "scope": "development_notification_reboot",
        "passed": True,
        "release_accepted": False,
        "source": source,
        "artifacts": preflight["artifacts"],
        "boot_media": media,
        **observed,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("result", type=Path, help="new path for the redacted JSON receipt")
    parser.add_argument("--source", required=True)
    args = parser.parse_args()
    # Raw serial, original Data and masked screenshots are private scratch.
    with tempfile.TemporaryDirectory(prefix="nagi-notification-") as directory:
        result = run(args.bundle.resolve(), Path(directory), args.source)
    with args.result.open("x", encoding="utf-8") as stream:
        json.dump(result, stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    main()
