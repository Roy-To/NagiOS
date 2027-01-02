#!/usr/bin/env python3
"""Check selected 0.2 audit items on a main-branch Minagi bundle in QEMU.

This extends the everyday flow in run_main_image_flow.py (it is imported,
not changed) with the checks that docs/0.2/ACCEPTANCE_AUDIT_20261223.md needs:

1. Boot 1: register, use Notes, Calendar, Files and Settings, sign out.
2. Boot 2 (same Data): reopen each item, then sign out and back in, edit the
   note body, save and close it.
3. Boot 3 (same Data): reopen the edited note.

Screens alone do not count as a pass. After the last boot the Data disk is
read with debugfs and the typed text must be stored there: the note title,
the edited body in the newest note revision, the event title, the folder name
and the chosen system locale.

The password is random, kept only in memory and never written anywhere. Only
the app folders and the locale file are copied out of the Data disk, into a
private directory that is deleted before the script ends. This is a manual
check of main, not 0.2 release acceptance.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import tempfile
from pathlib import Path

from main_image_data import DataError, Note, calendar_titles, legacy_note_records, parse_notes
from run_main_image_flow import (
    DESKTOP_READY, DISPLAY_READY, EVENT_TITLE, FOLDER, NOTE_BODY, NOTE_TITLE,
    Flow, FlowError, Guest, scrub_secret,
)

EDIT_SUFFIX = " and call the team"
EDITED_BODY = NOTE_BODY + EDIT_SUFFIX
LOCALE_TAGS = {"en": b"en-US", "ja": b"ja-JP"}
# Only these paths leave the Data disk; account records stay inside it.
DATA_PATHS = ("profile-notes-v1", "profile-calendar-v1", "profile-files-v1",
              "accounts/system-locale.v1")


def newest_note_revision(store: bytes) -> bytes:
    """Return the newest revision record of a Notes object file.

    The shared reader uses the stored byte length, so front matter text inside
    a note body cannot add fake revisions or change the selected record.
    """
    try:
        records = legacy_note_records(store)
    except DataError as error:
        raise FlowError(str(error)) from error
    if not records:
        raise FlowError("no Notes revision record found on the Data disk")
    numbers = [note.revision for _, note, _ in records]
    if not numbers or numbers != sorted(numbers):
        raise FlowError(f"Notes revisions are missing or out of order: {numbers}")
    return records[-1][2]


def latest_live_notes(root: Path) -> list[Note]:
    """Select each note's newest revision across all files in its Profile."""
    notes_root = root / "profile-notes-v1"
    latest: dict[tuple[str, str], Note] = {}
    for path in sorted(path for path in notes_root.rglob("*") if path.is_file()):
        if path.name.startswith("."):
            continue
        store = path.read_bytes()
        is_snapshot = store.startswith(b"NAGSNP01")
        has_legacy_marker = b"nagi-notes-version: " in store
        if not is_snapshot and not has_legacy_marker:
            continue
        try:
            records = parse_notes(store)
        except DataError as error:
            raise FlowError(str(error)) from error
        if has_legacy_marker and not is_snapshot and not records:
            raise FlowError("no Notes revision record found on the Data disk")
        if has_legacy_marker and not is_snapshot:
            file_revisions: dict[str, int] = {}
            for object_id, note in records:
                previous_revision = file_revisions.get(object_id)
                if previous_revision is not None and note.revision <= previous_revision:
                    raise FlowError(
                        "Notes revisions are duplicated or out of order within a legacy file"
                    )
                file_revisions[object_id] = note.revision
        relative = path.relative_to(notes_root)
        profile = relative.parts[0] if relative.parts else ""
        for object_id, note in records:
            identity = (profile, object_id.lower())
            previous = latest.get(identity)
            if previous is None or note.revision > previous.revision:
                latest[identity] = note
            elif note.revision == previous.revision and note != previous:
                raise FlowError("conflicting Notes records have the same revision")
    return [note for note in latest.values() if not note.deleted]


def check_stored_text(root: Path, locale: str) -> dict[str, bool]:
    """Look for the typed text in the files copied out of the Data disk."""

    live_notes = latest_live_notes(root)
    note_title = any(note.title == NOTE_TITLE for note in live_notes)
    note_body_edited = any(note.title == NOTE_TITLE and EDITED_BODY in note.body
                           for note in live_notes)
    event_title = False
    for path in sorted(root.glob("profile-calendar-v1/*/objects/snapshot-*")):
        if not path.is_file():
            continue
        try:
            event_title |= EVENT_TITLE in calendar_titles(path.read_bytes())
        except DataError as error:
            raise FlowError(str(error)) from error
    locale_file = root / "accounts/system-locale.v1"
    return {
        "note_title": note_title,
        "note_body_edited": note_body_edited,
        "event_title": event_title,
        "folder": any(path.name == FOLDER for path in (root / "profile-files-v1").rglob("*")),
        "locale": locale_file.is_file()
        and LOCALE_TAGS[locale] in locale_file.read_bytes().splitlines(),
    }


def copy_out(data: Path, destination: Path) -> None:
    """Copy the app folders and the locale file out of the ext4 Data image."""
    for name in DATA_PATHS:
        target = destination / Path(name).parent
        target.mkdir(mode=0o700, parents=True, exist_ok=True)
        subprocess.run(["debugfs", "-R", f"rdump /{name} {target}", str(data)],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if not (destination / name).exists():
            raise FlowError(f"{name} was not found on the Data disk")


def desktops_differ(english: Path, japanese: Path) -> bool:
    """The first desktop screens of the two runs differ, so the language took effect.

    Both runs are from the same bundle; only the language chosen at
    registration differs, so identical desktops mean the choice was ignored.
    """
    step = "desktop after first sign-in"

    def digest(result: Path) -> str:
        steps = json.loads(result.read_text())["steps"]
        found = [entry["sha256"] for entry in steps if entry["step"] == step]
        if len(found) != 1:
            raise FlowError(f"{result} has no single {step!r} screen")
        return found[0]

    return digest(english) != digest(japanese)


class AuditFlow(Flow):
    """The everyday flow plus an edit after reboot and a third boot."""

    def edit_note(self, guest: Guest) -> None:
        guest.pause()  # second_boot ends by closing Settings.
        guest.keys("tab")  # Settings -> Sign out
        self.shot(guest, "audit-sign-out-focused", "Sign out focused after reopening")
        guest.keys("ret")
        guest.pause()
        self.unlock(guest, "after signing out on boot 2")
        guest.keys("ret")  # Notes has the initial focus.
        self.shot(guest, "audit-notes-before-edit", "Notes before editing the body")
        guest.keys("tab")
        guest.pause()
        guest.keys("end")
        guest.type(EDIT_SUFFIX)
        guest.keys("ret")
        self.opened["edited"] = self.shot(guest, "audit-notes-edited", "note body edited and saved")
        guest.keys("esc")
        guest.pause()

    def third_boot(self, guest: Guest) -> bool:
        guest.wait_for(DISPLAY_READY, 120)
        self.unlock(guest, "after the second reboot")
        guest.keys("ret")
        image = self.shot(guest, "audit-notes-after-second-reboot",
                          "edited note after the second reboot")
        guest.keys("esc")
        guest.pause()
        return image == self.opened["edited"]

    def run(self) -> dict:
        run = self.output / "run"
        run.mkdir(mode=0o700, parents=True)
        shutil.copyfile(self.bundle / "data-template.raw", run / "data.raw")
        build = json.loads((self.bundle / "build.json").read_text())
        result: dict = {"locale": self.locale, "source": build.get("source"),
                        "bundle": {key: value for key, value in build.items()
                                   if key not in ("source", "signing")},
                        "steps": self.steps,
                        "note": "Manual check of main for the 0.2 audit. "
                                "Not 0.2 release acceptance."}
        private = Path(tempfile.mkdtemp(prefix="minagi-audit-data-"))
        try:
            phases = ((1, self.first_boot),
                      (2, lambda guest: (self.second_boot(guest), self.edit_note(guest))[0]),
                      (3, self.third_boot))
            outcomes = {}
            for boot, phase in phases:
                guest = Guest(self.bundle, run, boot)
                try:
                    outcomes[boot] = phase(guest)
                finally:
                    guest.stop()
            copy_out(run / "data.raw", private)
            stored = check_stored_text(private, self.locale)
            result["screens_kept_after_reboot"] = outcomes[2]
            result["edited_note_kept_after_second_reboot"] = outcomes[3]
            result["stored_text"] = stored
            result["passed"] = (all(outcomes[2].values()) and outcomes[3]
                                and all(stored.values()))
        except (FlowError, OSError, RuntimeError, TimeoutError,
                subprocess.CalledProcessError) as error:
            result["passed"] = False
            result["error"] = str(error)
        finally:
            shutil.rmtree(private, ignore_errors=True)
            for name in ("data.raw", "pending.png", "serial.log", "qmp.sock"):
                (run / name).unlink(missing_ok=True)
            for boot in (1, 2, 3):
                name = f"serial-boot{boot}.log"
                if (run / name).exists():
                    shutil.move(run / name, self.output / name)
            leaked = scrub_secret(self.output, self.password)
            if leaked:
                result["passed"] = False
                result["error"] = "the test password appeared in: " + ", ".join(sorted(leaked))
            (self.output / "result.json").write_text(json.dumps(result, indent=2) + "\n")
        return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--compare-desktops", nargs=2, type=Path, metavar=("EN", "JA"),
                        help="compare the result.json files of an English and a Japanese run")
    known, _ = parser.parse_known_args()
    if known.compare_desktops:
        differ = desktops_differ(*known.compare_desktops)
        print(json.dumps({"desktops_differ_between_en_and_ja": differ}))
        raise SystemExit(0 if differ else 1)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("output", type=Path, help="new directory")
    parser.add_argument("--locale", choices=("en", "ja"), required=True)
    args = parser.parse_args()
    args.output.mkdir(mode=0o700)
    result = AuditFlow(args.bundle.resolve(), args.output.resolve(), args.locale).run()
    print(json.dumps({key: result.get(key) for key in
                      ("locale", "source", "passed", "screens_kept_after_reboot",
                       "edited_note_kept_after_second_reboot", "stored_text", "error")}))
    raise SystemExit(0 if result["passed"] else 1)


if __name__ == "__main__":
    main()
