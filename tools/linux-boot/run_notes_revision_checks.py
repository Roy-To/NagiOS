#!/usr/bin/env python3
"""Check Notes revisions (0.2 M24.03, M24.04) on a main-branch Minagi bundle in QEMU.

1. Boot 1: register, create a note with a title and a body.
2. Boot 2 (same Data): reopen the note, add to its body and save.
3. Boot 3 (same Data): reopen the edited note.

After each boot the Notes object is copied out of the Data disk with debugfs.
M24.03 passes only when every revision record from an earlier boot is still
byte for byte the same after the later boots, the edit is a new revision, and
the revision from before the edit still holds the body that was typed.

Minagi's Notes has no screen for choosing an earlier revision, so M24.04 is
checked on the Notes object that the guest wrote: the ignored Rust test in
user/nagi-notes/tests/revision_restore_readback.rs restores the revision from
before the edit and then the edited one, with the store that Minagi uses, on
a copy in memory. It passes only when both restores hold the right text and
the guest's revision records are unchanged in the bytes it returns. This part
runs on the host, not inside Minagi, and result.json says so.

The password is random, kept only in memory and never written anywhere. Only
the Notes folder leaves the Data disk, into a private directory that is
deleted before the script ends. This is a manual check of main, not 0.2
release acceptance.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

from main_image_data import (
    PROFILE_NOTES_MAGIC, SNAPSHOT_HEADER, SNAPSHOT_MAGIC, DataError, Note, parse_notes,
)
from run_main_audit_checks import EDIT_SUFFIX, EDITED_BODY
from run_main_image_flow import (
    DISPLAY_READY, NOTE_BODY, NOTE_TITLE, Flow, FlowError, Guest, scrub_secret,
)

REPOSITORY = Path(__file__).resolve().parents[2]
RESTORE_TEST = "guest_written_notes_object_restores_and_returns"
NOTES_FOLDER = "profile-notes-v1"
PASSED_ONE = "test result: ok. 1 passed; 0 failed; 0 ignored;"


def history(stored: bytes) -> dict[str, list[Note]]:
    """Every revision of every note in a Notes object, oldest first."""
    try:
        records = parse_notes(stored)
    except (DataError, UnicodeDecodeError) as error:
        raise FlowError(f"unreadable Notes object: {error}") from error
    notes: dict[str, list[Note]] = {}
    for object_id, note in records:
        notes.setdefault(object_id, []).append(note)
    for object_id, revisions in notes.items():
        if ([note.revision for note in revisions] != list(range(1, len(revisions) + 1))
                or None in (note.stored_record_sha256 for note in revisions)):
            raise FlowError(f"note {object_id} revisions are not 1..n in order")
    return notes


def the_note(notes: dict[str, list[Note]]) -> tuple[str, list[Note]] | None:
    """The one note whose newest revision has the typed title."""
    found = [(key, revisions) for key, revisions in notes.items()
             if revisions[-1].title == NOTE_TITLE and not revisions[-1].deleted]
    return found[0] if len(found) == 1 else None


def digests(revisions: list[Note]) -> list[str | None]:
    return [note.stored_record_sha256 for note in revisions]


def kept(before: dict[str, list[Note]], after: dict[str, list[Note]]) -> bool:
    """Every record in before is in after, unchanged and in the same place."""
    return all(digests(after.get(key, []))[:len(revisions)] == digests(revisions)
               for key, revisions in before.items())


def check_snapshots(snapshots: list[bytes]) -> dict[str, bool]:
    """M24.03 checks on the Notes object copied out after each of three boots."""
    first, second, third = (history(stored) for stored in snapshots)
    before_edit, edited, reread = the_note(first), the_note(second), the_note(third)
    typed = before_edit is not None and before_edit[1][-1].body == NOTE_BODY
    new_revision = (typed and edited is not None and edited[0] == before_edit[0]
                    and edited[1][-1].body == EDITED_BODY
                    and edited[1][-1].revision > before_edit[1][-1].revision)
    original_kept = False
    if typed and reread is not None and reread[0] == before_edit[0]:
        number = before_edit[1][-1].revision
        earlier = reread[1][number - 1] if len(reread[1]) >= number else None
        original_kept = (earlier is not None and earlier.body == NOTE_BODY
                         and earlier.title == NOTE_TITLE
                         and earlier.stored_record_sha256
                         == before_edit[1][-1].stored_record_sha256)
    return {
        "M24.03 boot 1 saved the typed note": typed,
        "M24.03 boot 2 saved the edit as a new revision": new_revision,
        "M24.03 boot 1 revisions unchanged after boot 2": kept(first, second),
        "M24.03 boot 2 revisions unchanged after boot 3": kept(second, third),
        "M24.03 revision before the edit still has the typed body": original_kept,
    }


def restore_target(stored: bytes) -> tuple[str, int, int]:
    """Object id, the last revision before the edit, and the current revision."""
    found = the_note(history(stored))
    if found is None or found[1][-1].body != EDITED_BODY:
        raise FlowError("the edited note is not the newest revision of one note")
    key, revisions = found
    earlier = [note.revision for note in revisions if note.body == NOTE_BODY]
    if not earlier:
        raise FlowError("no revision from before the edit")
    return key, earlier[-1], revisions[-1].revision


def check_restored(guest_stored: bytes, restored: bytes) -> dict[str, bool]:
    """M24.04 checks on the bytes the Rust test returned after its restores."""
    before, after = history(guest_stored), history(restored)
    key, _, current = restore_target(guest_stored)
    revisions = after.get(key, [])
    restored_note = revisions[current] if len(revisions) > current else None
    returned = revisions[current + 1] if len(revisions) > current + 1 else None
    return {
        "M24.04 guest revisions unchanged by the restores": kept(before, after),
        "M24.04 restored revision has the earlier body": restored_note is not None
        and restored_note.body == NOTE_BODY and restored_note.title == NOTE_TITLE,
        "M24.04 returned revision has the edited body": returned is not None
        and returned.body == EDITED_BODY and len(revisions) == current + 2,
    }


def find_notes_object(root: Path) -> Path:
    """The one Notes object in the copied Notes folder."""
    files = [path for path in sorted((root / NOTES_FOLDER).rglob("*"))
             if path.is_file() and not path.name.startswith(".")]
    found = [path for path in files
             if path.read_bytes().startswith((SNAPSHOT_MAGIC, PROFILE_NOTES_MAGIC))]
    if len(found) != 1:
        names = [str(path.relative_to(root)) for path in files]
        raise FlowError(f"expected one Notes object on the Data disk, found {names}")
    return found[0]


def index_payload(stored: bytes) -> bytes:
    """The Notes index without the snapshot envelope that the Data disk adds."""
    history(stored)  # Refuses a damaged envelope or index.
    if stored.startswith(SNAPSHOT_MAGIC):
        return stored[SNAPSHOT_HEADER.size:]
    return stored


def copy_notes(data: Path, destination: Path) -> bytes:
    """Copy the Notes folder out of a copy of the ext4 Data image and read its object.

    QEMU is stopped without a shutdown, so the copy's journal is replayed
    first, as the next boot would. The Data image itself is not changed.
    """
    shutil.rmtree(destination, ignore_errors=True)
    destination.mkdir(mode=0o700)
    copy = destination / "data.raw"
    shutil.copyfile(data, copy)
    try:
        # 0: clean, 1: journal replayed or fixed. Anything higher is damage.
        fsck = subprocess.run(["e2fsck", "-fy", str(copy)], capture_output=True)
        if fsck.returncode > 1:
            raise FlowError(f"e2fsck found damage on the Data copy (exit {fsck.returncode})")
        subprocess.run(["debugfs", "-R", f"rdump /{NOTES_FOLDER} {destination}", str(copy)],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    finally:
        copy.unlink(missing_ok=True)
    return find_notes_object(destination).read_bytes()


def run_restore_test(guest_stored: bytes, private: Path) -> tuple[bytes, str]:
    """Run the ignored Rust restore test on the guest's index; return its output bytes."""
    key, earlier, _ = restore_target(guest_stored)
    guest_index, restored = private / "guest-index", private / "restored-index"
    guest_index.write_bytes(index_payload(guest_stored))
    env = dict(os.environ, NAGI_NOTES_GUEST_INDEX=str(guest_index),
               NAGI_NOTES_GUEST_OBJECT_ID=key,
               NAGI_NOTES_GUEST_EARLIER_REVISION=str(earlier),
               NAGI_NOTES_RESTORED_INDEX=str(restored))
    # rust-toolchain.toml at the repository root picks the pinned toolchain.
    command = ["cargo", "test", "--locked", "--manifest-path",
               str(REPOSITORY / "user/nagi-notes/Cargo.toml"),
               "--test", "revision_restore_readback", "--", "--ignored", "--exact", RESTORE_TEST]
    finished = subprocess.run(command, env=env, capture_output=True, text=True, timeout=1800)
    summary = [line for line in finished.stdout.splitlines() if line.startswith("test result:")]
    passed = (finished.returncode == 0 and len(summary) == 1
              and summary[0].startswith(PASSED_ONE)
              and f"test {RESTORE_TEST} ... ok" in finished.stdout)
    if not passed:
        raise FlowError(f"the Rust restore test did not pass: {summary or finished.returncode}")
    return restored.read_bytes(), summary[0]


class RevisionFlow(Flow):
    """Create a note, edit it after a reboot and reopen it after another."""

    def first_boot(self, guest: Guest) -> None:
        self.register_and_unlock(guest)
        self.opened_app(guest, "notes", "notes-empty", "Notes opened")
        self.exercise_notes(guest)
        guest.keys("esc")
        self.shot(guest, "notes-closed", "Notes closed after the first save")

    def edit_boot(self, guest: Guest) -> None:
        guest.wait_for(DISPLAY_READY, 120)
        self.unlock(guest, "after the first reboot")
        guest.keys("ret")  # Notes has the initial focus.
        self.shot(guest, "notes-before-edit", "note before editing the body")
        guest.keys("tab")
        guest.pause()
        guest.keys("end")
        guest.type(EDIT_SUFFIX)
        guest.keys("ret")
        self.opened["edited"] = self.shot(guest, "notes-edited", "note body edited and saved")
        guest.keys("esc")
        self.shot(guest, "notes-closed-after-edit", "Notes closed after the edit")

    def reread_boot(self, guest: Guest) -> bool:
        guest.wait_for(DISPLAY_READY, 120)
        self.unlock(guest, "after the second reboot")
        guest.keys("ret")
        image = self.shot(guest, "notes-after-second-reboot", "edited note after the second reboot")
        guest.keys("esc")
        guest.pause()
        return image == self.opened["edited"]

    def run(self) -> dict:
        run = self.output / "run"
        run.mkdir(mode=0o700, parents=True)
        shutil.copyfile(self.bundle / "data-template.raw", run / "data.raw")
        build = json.loads((self.bundle / "build.json").read_text())
        result: dict = {"locale": self.locale, "source": build.get("source"),
                        "steps": self.steps,
                        "restore_ran_on": "host, on the Notes object the guest wrote",
                        "note": "Manual check of main for M24.03 and M24.04. "
                                "Not 0.2 release acceptance."}
        private = Path(tempfile.mkdtemp(prefix="minagi-notes-revisions-"))
        try:
            snapshots, screen_kept = [], False
            for boot, phase in ((1, self.first_boot), (2, self.edit_boot),
                                (3, self.reread_boot)):
                guest = Guest(self.bundle, run, boot)
                try:
                    outcome = phase(guest)
                finally:
                    guest.stop()
                screen_kept = outcome if boot == 3 else screen_kept
                snapshots.append(copy_notes(run / "data.raw", private / f"boot{boot}"))
            checks = {"edited note shown the same after the second reboot": screen_kept}
            checks.update(check_snapshots(snapshots))
            restored, summary = run_restore_test(snapshots[-1], private)
            result["rust_restore_test"] = summary
            checks.update(check_restored(snapshots[-1], restored))
            result["checks"] = checks
            result["passed"] = all(checks.values())
        except (FlowError, OSError, RuntimeError, TimeoutError,
                subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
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
    parser.add_argument("bundle", type=Path)
    parser.add_argument("output", type=Path, help="new directory")
    parser.add_argument("--locale", choices=("en", "ja"), required=True)
    args = parser.parse_args()
    args.output.mkdir(mode=0o700)
    result = RevisionFlow(args.bundle.resolve(), args.output.resolve(), args.locale).run()
    print(json.dumps({key: result.get(key) for key in
                      ("locale", "source", "passed", "checks", "rust_restore_test",
                       "restore_ran_on", "error")}))
    raise SystemExit(0 if result["passed"] else 1)


if __name__ == "__main__":
    main()
