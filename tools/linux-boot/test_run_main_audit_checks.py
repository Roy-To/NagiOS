#!/usr/bin/env python3
"""Host tests for the stored-text checks in run_main_audit_checks.py."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from run_main_audit_checks import (  # noqa: E402
    EDITED_BODY, check_stored_text, desktops_differ, newest_note_revision,
)
from run_main_image_flow import EVENT_TITLE, FOLDER, NOTE_BODY, NOTE_TITLE, FlowError  # noqa: E402


def revision(number: int, body: str, title: str = NOTE_TITLE) -> bytes:
    return (b"\x01\x02---\nnagi-notes-version: 3\nobject-id: 019d\n"
            + f'title: "{title}"\nrevision: {number}\n---\n'.encode()
            + b"<!--nagi:block-id=a44b-->\n" + body.encode() + b"\n")


class AuditChecksTest(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())

    def data(self, note: bytes, locale: bytes = b"NAGI-SYSLOCALE-1\nen-US\n",
             event: str = EVENT_TITLE, folder: str = FOLDER) -> Path:
        notes = self.root / "profile-notes-v1/profile_x/objects"
        notes.mkdir(parents=True)
        (notes / "7b40").write_bytes(b"NAGSNP01" + note)
        (notes / ".notes-index-initialized-v1").write_bytes(b"\0" * 16)
        calendar = self.root / "profile-calendar-v1/profile_x/objects"
        calendar.mkdir(parents=True)
        (calendar / "snapshot-1").write_bytes(b"NCS1\x0e\0\0\0" + event.encode())
        (self.root / "profile-files-v1/profile_x/root" / folder).mkdir(parents=True)
        (self.root / "accounts").mkdir()
        (self.root / "accounts/system-locale.v1").write_bytes(locale)
        return self.root

    def test_all_text_found_when_newest_revision_has_the_edit(self) -> None:
        root = self.data(revision(1, NOTE_BODY) + revision(2, EDITED_BODY))
        self.assertEqual(set(check_stored_text(root, "en").values()), {True})

    def test_edit_only_in_an_older_revision_does_not_count(self) -> None:
        root = self.data(revision(1, EDITED_BODY) + revision(2, NOTE_BODY))
        self.assertFalse(check_stored_text(root, "en")["note_body_edited"])

    def test_unedited_body_does_not_count_as_the_edit(self) -> None:
        root = self.data(revision(1, NOTE_BODY))
        stored = check_stored_text(root, "en")
        self.assertTrue(stored["note_title"])
        self.assertFalse(stored["note_body_edited"])

    def test_other_title_event_folder_or_locale_is_reported(self) -> None:
        root = self.data(revision(1, EDITED_BODY, title="other"),
                         locale=b"NAGI-SYSLOCALE-1\nja-JP\n",
                         event="other event", folder="other-folder")
        stored = check_stored_text(root, "en")
        self.assertEqual(stored, {"note_title": False, "note_body_edited": True,
                                  "event_title": False, "folder": False, "locale": False})
        self.assertTrue(check_stored_text(root, "ja")["locale"])

    def test_revisions_out_of_order_fail(self) -> None:
        with self.assertRaises(FlowError):
            newest_note_revision(revision(2, NOTE_BODY) + revision(1, EDITED_BODY))

    def test_store_without_revision_records_fails(self) -> None:
        with self.assertRaises(FlowError):
            newest_note_revision(b"NAGSNP01 nothing here")

    def test_desktops_must_differ_between_languages(self) -> None:
        def result(name: str, digest: str) -> Path:
            path = self.root / f"{name}.json"
            path.write_text(json.dumps({"steps": [
                {"step": "desktop after first sign-in", "sha256": digest}]}))
            return path

        self.assertTrue(desktops_differ(result("en", "a"), result("ja", "b")))
        self.assertFalse(desktops_differ(result("en2", "a"), result("ja2", "a")))
        missing = self.root / "missing.json"
        missing.write_text(json.dumps({"steps": []}))
        with self.assertRaises(FlowError):
            desktops_differ(missing, result("ja3", "b"))


if __name__ == "__main__":
    unittest.main()
