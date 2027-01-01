#!/usr/bin/env python3
"""Verify one original Identity notification across successive boots of the same development Data."""

from __future__ import annotations

import argparse
import json
import re
import shutil
import tempfile
import time
from pathlib import Path

from main_image_data import DataError
from main_image_evidence import input_acceptance_preflight
from notification_snapshot_receipt import (
    observe_development_boot, pin_notification_data, verify_development_reboot, verify_dismissal_reboot,
)
from run_main_image_flow import DISPLAY_READY, FAILURE_MARKERS, REGISTRATION_READY, Flow, Guest


MARKER = "NAGI_DEV_NOTIFICATION_REBOOT"
OOM = re.compile(r"out of memory|oom-kill|oom_reaper", re.IGNORECASE)
WITNESS = re.compile(
    rf"{MARKER} phase=(marked-read|reopened-dismissed|verified-dismissed) id_sha256=([0-9a-f]{{64}})"
)


def witness(lines, phase: str) -> str:
    entries = [line.strip() for line in lines if MARKER in line]
    if len(entries) != 1:
        raise DataError("expected one notification phase witness")
    observed = WITNESS.fullmatch(entries[0])
    if observed is None or observed[1] != phase:
        raise DataError("unexpected notification phase witness")
    return observed[2]


def require_healthy_serial(serial: str, context: str) -> None:
    if any(marker in serial for marker in FAILURE_MARKERS):
        raise DataError(f"guest reported a boot failure {context}")
    if OOM.search(serial):
        raise DataError(f"guest reported an OOM {context}")


def wait_for_witness(guest: Guest, phase: str, timeout: float) -> tuple[str, bytes]:
    context = f"while waiting for notification phase {phase}"
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if guest.process.poll() is not None:
            raise DataError(f"guest exited {context}")
        try:
            raw_serial = guest.serial.read_bytes()
        except FileNotFoundError:
            raw_serial = b""
        serial = raw_serial.decode(errors="replace")
        require_healthy_serial(serial, context)
        complete = serial.split("\n")[:-1]
        if any(MARKER in line for line in complete):
            digest = witness(complete, phase)
            if guest.process.poll() is not None:
                raise DataError(f"guest exited {context}")
            if time.monotonic() >= deadline:
                break
            return digest, raw_serial
        time.sleep(0.2)
    raise DataError(f"timed out {context}")


def run(bundle: Path, scratch: Path, source: str, *, verify_dismissal: bool = False) -> dict:
    preflight = input_acceptance_preflight(bundle, source)
    if json.loads((bundle / "build.json").read_text()).get("notification_reboot") is not True:
        raise DataError("the pinned bundle does not contain the notification reboot fixture")
    data_image = scratch / "data.raw"
    shutil.copyfile(bundle / "data-template.raw", data_image)

    flow = Flow(bundle, scratch, "en", include_home=True)
    phases = {"initial_boot": "marked-read", "same_data_reboot": "reopened-dismissed"}
    if verify_dismissal:
        phases["dismissal_reboot"] = "verified-dismissed"
    with pin_notification_data(
        data_image, expected_template_sha256=preflight["artifacts"]["data-template.raw"],
    ) as data:
        observations = []
        media = {}
        for boot, (label, phase) in enumerate(phases.items(), start=1):
            data.verify()
            guest = Guest(bundle, scratch, boot, before_key=data.verify)
            try:
                media[label] = guest.boot_media(bundle)
                data.verify()
                ready = REGISTRATION_READY if boot == 1 else DISPLAY_READY
                context = "before registration" if boot == 1 else "before reboot unlock"
                guest.wait_for(ready, 120)
                require_healthy_serial("\n".join(guest.lines()), context)
                data.verify()
                if boot == 1:
                    flow.register_and_unlock(guest)
                else:
                    flow.unlock(guest, "after notification fixture reboot")
                live_digest, live_serial = wait_for_witness(guest, phase, 30)
            except BaseException as operation_error:
                try:
                    guest.stop()
                except Exception as cleanup_error:
                    operation_error.add_note(f"{label}: guest cleanup also failed: {cleanup_error}")
                raise
            else:
                clean_stop = guest.stop()
            if guest.process.returncode != 0:
                raise DataError(f"{label} did not stop cleanly (exit {guest.process.returncode})")
            if not clean_stop:
                raise DataError(f"{label} exited without an acknowledged QMP quit")
            final_serial = guest.serial.read_bytes()
            serial = final_serial.decode(errors="replace")
            require_healthy_serial(serial, f"in final serial for {label}")
            lines = serial.split("\n")
            if MARKER in lines[-1]:
                raise DataError(f"{label} has an incomplete notification phase witness")
            digest = witness(lines[:-1], phase)
            if digest != live_digest:
                raise DataError(f"{label} notification phase witness changed after shutdown")
            if not final_serial.startswith(live_serial):
                raise DataError(f"{label} notification serial changed after shutdown")
            observations.append(observe_development_boot(data, digest, boot=boot))
            if boot == 2:
                observed = verify_development_reboot(*observations)
        if verify_dismissal:
            observed = verify_dismissal_reboot(*observations)
    return {
        "scope": ("development_notification_dismissal_reboot" if verify_dismissal
                  else "development_notification_reboot"),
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
    parser.add_argument("--verify-dismissal", action="store_true",
                        help="boot the same Data a third time to verify the saved dismissal")
    args = parser.parse_args()
    # Raw serial, original Data and masked screenshots are private scratch.
    with tempfile.TemporaryDirectory(prefix="nagi-notification-") as directory:
        result = run(args.bundle.resolve(), Path(directory), args.source,
                     verify_dismissal=args.verify_dismissal)
    with args.result.open("x", encoding="utf-8") as stream:
        json.dump(result, stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    main()
