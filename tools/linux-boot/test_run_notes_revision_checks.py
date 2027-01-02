#!/usr/bin/env python3
"""Host tests for the Data checks in run_notes_revision_checks.py."""

from __future__ import annotations

import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from main_image_data import PROFILE_NOTES_MAGIC, SNAPSHOT_HEADER, SNAPSHOT_MAGIC  # noqa: E402
from run_main_image_flow import FlowError, NOTE_BODY, NOTE_TITLE  # noqa: E402
from run_notes_revision_checks import (  # noqa: E402
    EDITED_BODY, check_restored, check_snapshots, find_notes_object, index_payload,
    restore_target,
)
from test_run_main_audit_checks import profile_record  # noqa: E402

NOTE = 0x19D
OTHER = 0x2A0


def body(text: str) -> bytes:
    return b"<!--nagi:block-id=a44b-->\n" + text.encode() + b"\n"


def index(*records: bytes, envelope: bool = True) -> bytes:
    payload = PROFILE_NOTES_MAGIC + struct.pack(">I", len(records)) + b"".join(records)
    if not envelope:
        return payload
    return SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, 7, len(payload)) + payload


def note(revision: int, text: str, title: str = NOTE_TITLE, object_id: int = NOTE) -> bytes:
    return profile_record(object_id, revision, title, body(text))


# What the three boots write: title, then body, then the edit after reboot.
BOOT1 = [note(1, ""), note(2, NOTE_BODY)]
BOOT2 = BOOT1 + [note(3, EDITED_BODY)]


class SnapshotChecksTest(unittest.TestCase):
    def checks(self, *boots: list[bytes]) -> dict[str, bool]:
        return check_snapshots([index(*records) for records in boots])

    def test_three_boots_that_keep_every_revision_pass(self) -> None:
        checks = self.checks(BOOT1, BOOT2, BOOT2)
        self.assertEqual(set(checks.values()), {True}, checks)

    def test_a_changed_earlier_revision_fails(self) -> None:
        changed = [note(1, ""), note(2, NOTE_BODY + "!"), note(3, EDITED_BODY)]
        checks = self.checks(BOOT1, changed, changed)
        self.assertFalse(checks["M24.03 boot 1 revisions unchanged after boot 2"])
        self.assertFalse(checks["M24.03 revision before the edit still has the typed body"])

    def test_a_revision_changed_by_the_third_boot_fails(self) -> None:
        later = [note(1, "x"), note(2, NOTE_BODY), note(3, EDITED_BODY)]
        checks = self.checks(BOOT1, BOOT2, later)
        self.assertTrue(checks["M24.03 boot 1 revisions unchanged after boot 2"])
        self.assertFalse(checks["M24.03 boot 2 revisions unchanged after boot 3"])

    def test_an_edit_that_replaced_the_newest_revision_fails(self) -> None:
        replaced = [note(1, ""), note(2, EDITED_BODY)]
        checks = self.checks(BOOT1, replaced, replaced)
        self.assertFalse(checks["M24.03 boot 2 saved the edit as a new revision"])
        self.assertFalse(checks["M24.03 boot 1 revisions unchanged after boot 2"])

    def test_another_note_losing_a_revision_fails(self) -> None:
        other = [note(1, "kept", title="Other", object_id=OTHER)]
        checks = self.checks(BOOT1 + other, BOOT2, BOOT2)
        self.assertFalse(checks["M24.03 boot 1 revisions unchanged after boot 2"])

    def test_no_note_after_the_first_boot_fails(self) -> None:
        checks = self.checks([note(1, "", title="Something else")], BOOT2, BOOT2)
        self.assertFalse(checks["M24.03 boot 1 saved the typed note"])

    def test_out_of_order_revisions_are_refused(self) -> None:
        with self.assertRaises(FlowError):
            self.checks(BOOT1, [note(1, ""), note(3, EDITED_BODY)], BOOT2)

    def test_the_restore_target_is_the_last_revision_before_the_edit(self) -> None:
        self.assertEqual(restore_target(index(*BOOT2)), ("000000000000019d", 2, 3))
        with self.assertRaises(FlowError):
            restore_target(index(*BOOT1))


class RestoreChecksTest(unittest.TestCase):
    def checks(self, restored: list[bytes]) -> dict[str, bool]:
        return check_restored(index(*BOOT2), index(*restored, envelope=False))

    def test_restore_then_return_passes(self) -> None:
        checks = self.checks(BOOT2 + [note(4, NOTE_BODY), note(5, EDITED_BODY)])
        self.assertEqual(set(checks.values()), {True}, checks)

    def test_a_restore_that_rewrote_an_old_revision_fails(self) -> None:
        checks = self.checks([note(1, ""), note(2, NOTE_BODY), note(3, EDITED_BODY + "."),
                              note(4, NOTE_BODY), note(5, EDITED_BODY)])
        self.assertFalse(checks["M24.04 guest revisions unchanged by the restores"])

    def test_wrong_restored_text_fails(self) -> None:
        checks = self.checks(BOOT2 + [note(4, EDITED_BODY), note(5, EDITED_BODY)])
        self.assertFalse(checks["M24.04 restored revision has the earlier body"])
        checks = self.checks(BOOT2 + [note(4, NOTE_BODY), note(5, NOTE_BODY)])
        self.assertFalse(checks["M24.04 returned revision has the edited body"])

    def test_missing_return_fails(self) -> None:
        checks = self.checks(BOOT2 + [note(4, NOTE_BODY)])
        self.assertFalse(checks["M24.04 returned revision has the edited body"])


class NotesObjectTest(unittest.TestCase):
    def test_finds_the_one_index_and_strips_its_envelope(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            objects = Path(scratch) / "profile-notes-v1/profile_x/objects"
            objects.mkdir(parents=True)
            (objects / ".notes-index-initialized-v1").write_bytes(b"\0" * 16)
            (objects / "7b40").write_bytes(index(*BOOT1))
            (objects / "7b3f").write_bytes(b"not a Notes index")
            found = find_notes_object(Path(scratch))
            self.assertEqual(found.name, "7b40")
            self.assertEqual(index_payload(found.read_bytes()), index(*BOOT1, envelope=False))
            (objects / "7b41").write_bytes(index(*BOOT1))
            with self.assertRaises(FlowError):
                find_notes_object(Path(scratch))

    def test_a_bad_envelope_is_refused(self) -> None:
        stored = bytearray(index(*BOOT1))
        stored[16] ^= 1  # the envelope's length no longer matches
        with self.assertRaises(FlowError):
            index_payload(bytes(stored))


if __name__ == "__main__":
    unittest.main()
