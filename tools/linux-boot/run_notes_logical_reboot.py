#!/usr/bin/env python3
"""Verify the persisted Notes logical session across two development boots."""

import argparse
import hashlib
import json
import shutil
import subprocess
import tempfile
from pathlib import Path

from logical_notes_readback import read_logical_notes
from main_image_data import DataError, read_data
from main_image_evidence import input_acceptance_preflight
from notification_snapshot_receipt import pin_notification_data
from run_main_image_flow import DISPLAY_READY, NOTE_BODY, NOTE_TITLE, Flow, Guest, item_kept


def run(bundle: Path, scratch: Path, source: str) -> dict:
    preflight = input_acceptance_preflight(bundle, source)
    image = scratch / "data.raw"
    shutil.copyfile(bundle / "data-template.raw", image)
    with image.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != preflight["artifacts"]["data-template.raw"]:
            raise DataError("Notes Data copy differs from the verified template")

    flow = Flow(bundle, scratch, "en", include_home=True)
    captures = []
    boot_media = {}
    with pin_notification_data(image) as pinned:
        for boot in (1, 2):
            pinned.verify()
            guest = Guest(bundle, scratch, boot)
            try:
                label = "initial_boot" if boot == 1 else "same_data_reboot"
                boot_media[label] = guest.boot_media(bundle)
                if boot == 1:
                    flow.register_and_unlock(guest)
                    before_input = flow.opened_app(guest, "notes", "notes-first", "Opened Notes")
                    flow.exercise_notes(guest)
                    flow.reopen(guest, "notes")
                else:
                    guest.wait_for(DISPLAY_READY, 120)
                    flow.unlock(guest, "after reboot")
                    reopened = flow.opened_app(guest, "notes", "notes-after-boot", "Reopened Notes")
                    if not item_kept(reopened, flow.reopened["notes"], before_input):
                        raise DataError("Notes did not reopen the saved document")
                    flow.close_to_desktop(guest, "notes")
            finally:
                guest.stop()
            if guest.process.returncode != 0:
                raise DataError("development QEMU did not exit successfully")
            pinned.verify()
            saved = read_data(image)
            note = saved.note(NOTE_TITLE)
            if saved.repairs or note is None or note.deleted or note.body != NOTE_BODY:
                raise DataError("the expected Notes document is missing from stopped Data")
            captures.append(read_logical_notes(image))
            pinned.verify()

    if captures[0] != captures[1]:
        raise DataError("Notes logical session or owner changed across boots")
    return {
        "scope": "development_notes_logical_reboot",
        "source": preflight["source"],
        "artifacts": preflight["artifacts"],
        "boot_media": boot_media,
        "release_accepted": False,
        "same_data": True,
        "saved_note_reopened": True,
        "same_owner_and_logical_id": True,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("result", type=Path)
    parser.add_argument("--source", required=True)
    args = parser.parse_args()
    try:
        with tempfile.TemporaryDirectory(prefix="nagi-notes-logical-") as directory:
            result = run(args.bundle.resolve(), Path(directory), args.source)
        with args.result.open("x", encoding="utf-8") as stream:
            json.dump(result, stream, indent=2)
            stream.write("\n")
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError):
        parser.exit(1, "Notes logical-session development verification failed.\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
