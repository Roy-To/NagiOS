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
import hashlib
import json
import re
import shutil
import struct
import subprocess
import tempfile
from pathlib import Path

from main_image_data import DataError, calendar_titles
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
REVISION_SPLIT = re.compile(rb"---\nnagi-notes-version: ")
PROFILE_NOTES_MAGIC = b"NAGI-PROFILE-NOTES\0\x01"
SNAPSHOT_MAGIC = b"NAGSNP01"
MAX_PROFILE_NOTES_BYTES = 64 * 1024 * 1024
MAX_NOTE_BYTES = 16 * 1024 * 1024
MAX_NOTE_REVISIONS = 16_384
SNAPSHOT_HEADER = struct.Struct("<8sQQ")
INDEX_RECORD_HEADER = struct.Struct(">QQI")
NOTES_METADATA_FIELDS = {
    b"nagi-notes-version", b"object-id", b"title", b"created-at-ms",
    b"updated-at-ms", b"revision", b"workspace-id", b"workspace-ids", b"tags",
    b"deleted", b"body-byte-length", b"body-sha256", b"document-sha256",
}
NOTES_QUOTED_STRING = rb'"(?:[^"\\\x00]|\\["\\nrt])*"'
NOTES_TAG_LIST = rb"\[(?:" + NOTES_QUOTED_STRING + rb"(?:, " + NOTES_QUOTED_STRING + rb")*)?\]"
NOTES_WORKSPACE_LIST = rb'\[(?:"[0-9a-f]{16}"(?:, "[0-9a-f]{16}")*)?\]'



def newest_note_revision(store: bytes) -> bytes:
    """Return the newest revision record of a Notes object file.

    Each saved revision starts with a front matter block that opens with
    "---\\nnagi-notes-version: ". Records are appended, so the last one is the
    newest; its revision number is checked too.
    """
    parts = REVISION_SPLIT.split(store)
    if len(parts) < 2:
        raise FlowError("no Notes revision record found on the Data disk")
    numbers = [int(match) for match in re.findall(rb"\nrevision: (\d+)\n", store)]
    if not numbers or numbers != sorted(numbers):
        raise FlowError(f"Notes revisions are missing or out of order: {numbers}")
    return parts[-1]


def profile_note_records(store: bytes) -> list[tuple[bytes, bytes]] | None:
    """Return the newest title/body pair per note from the real profile index."""
    payload = memoryview(store)
    if store.startswith(SNAPSHOT_MAGIC):
        if len(store) < SNAPSHOT_HEADER.size:
            raise FlowError("truncated Notes snapshot envelope")
        _, revision, length = SNAPSHOT_HEADER.unpack_from(store)
        payload = payload[SNAPSHOT_HEADER.size:]
        if revision == 0 or length != len(payload):
            raise FlowError("invalid Notes snapshot envelope")
        if bytes(payload[:len(PROFILE_NOTES_MAGIC)]) != PROFILE_NOTES_MAGIC:
            raise FlowError("invalid profile Notes index header")
    elif not store.startswith(PROFILE_NOTES_MAGIC):
        return None
    offset = len(PROFILE_NOTES_MAGIC)
    if len(payload) < offset + 4 or len(payload) > MAX_PROFILE_NOTES_BYTES:
        raise FlowError("invalid profile Notes index size")
    count = struct.unpack_from(">I", payload, offset)[0]
    if count > MAX_NOTE_REVISIONS:
        raise FlowError("invalid profile Notes record count")
    offset += 4
    latest = {}
    previous_id, previous_revision = -1, 0
    for _ in range(count):
        if len(payload) - offset < INDEX_RECORD_HEADER.size:
            raise FlowError("truncated profile Notes record")
        object_id, revision, size = INDEX_RECORD_HEADER.unpack_from(payload, offset)
        offset += INDEX_RECORD_HEADER.size
        if object_id < previous_id or revision != (previous_revision + 1 if object_id == previous_id else 1):
            raise FlowError("invalid profile Notes record order")
        if size > MAX_NOTE_BYTES or size > len(payload) - offset:
            raise FlowError("invalid profile Notes record size")
        record = bytes(payload[offset:offset + size])
        offset += size
        try:
            record.decode("utf-8")
        except UnicodeDecodeError as error:
            raise FlowError("invalid UTF-8 in profile Notes record") from error
        header, separator, body = record.partition(b"\n---\n")
        if not separator or not header.startswith(b"---\n"):
            raise FlowError("invalid profile Notes record header")
        lines = header.removeprefix(b"---\n").split(b"\n")
        fields = {}
        for line in lines:
            key, colon, value = line.partition(b":")
            key = key.strip()
            if not colon or not key or key in fields:
                raise FlowError("invalid or duplicate profile Notes metadata")
            fields[key] = value.strip()
        # ProfileNotesIndex only accepts documents that round-trip through its
        # current writer. The raw legacy index may still hold current v3 records.
        if fields.get(b"nagi-notes-version") != b"3" or b"\r" in header:
            raise FlowError("unsupported profile Notes record version")
        if fields.keys() != NOTES_METADATA_FIELDS:
            raise FlowError("missing or unknown profile Notes metadata")
        timestamps = (fields[b"created-at-ms"], fields[b"updated-at-ms"])
        if any(not re.fullmatch(rb"(?:0|[1-9][0-9]{0,19})", value)
               or int(value) >= 1 << 64 for value in timestamps):
            raise FlowError("invalid profile Notes timestamp")
        if (not re.fullmatch(NOTES_QUOTED_STRING, fields[b"title"])
                or not re.fullmatch(rb"-|[0-9a-f]{16}", fields[b"workspace-id"])
                or not re.fullmatch(NOTES_WORKSPACE_LIST, fields[b"workspace-ids"])
                or not re.fullmatch(NOTES_TAG_LIST, fields[b"tags"])):
            raise FlowError("invalid profile Notes title, workspace, or tags")
        body_digest = hashlib.sha256(body).hexdigest().encode()
        metadata = b"\n".join(line for line in lines
                              if not line.startswith(b"document-sha256:"))
        document = b"---\n" + metadata + b"\n---\n" + body
        document_digest = hashlib.sha256(document).hexdigest().encode()
        if fields.get(b"body-sha256") != body_digest or fields.get(b"document-sha256") != document_digest:
            raise FlowError("invalid profile Notes record digest")
        expected = (f"{object_id:016x}".encode(), str(revision).encode(), str(len(body)).encode())
        actual = tuple(fields.get(field) for field in (b"object-id", b"revision", b"body-byte-length"))
        if actual != expected or b"title" not in fields or fields.get(b"deleted") not in (b"true", b"false"):
            raise FlowError("profile Notes record metadata disagrees with its payload")
        latest[object_id] = None if fields[b"deleted"] == b"true" else (fields[b"title"], body)
        previous_id, previous_revision = object_id, revision
    if offset != len(payload):
        raise FlowError("profile Notes index has trailing bytes")
    return [entry for entry in latest.values() if entry is not None]


def check_stored_text(root: Path, locale: str) -> dict[str, bool]:
    """Look for the typed text in the files copied out of the Data disk."""

    def files(name: str) -> list[Path]:
        return sorted(path for path in (root / name).rglob("*") if path.is_file())

    title = f'"{NOTE_TITLE}"'.encode()
    note_title = note_body_edited = False
    for path in files("profile-notes-v1"):
        if path.name.startswith("."):
            continue
        store = path.read_bytes()
        notes = profile_note_records(store)
        if notes is not None:
            note_title |= any(name == title for name, _ in notes)
            note_body_edited |= any(name == title and EDITED_BODY.encode() in body
                                    for name, body in notes)
        elif b"nagi-notes-version: " in store:
            newest = newest_note_revision(store)
            note_title |= b"title: " + title in newest
            note_body_edited |= EDITED_BODY.encode() in newest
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
