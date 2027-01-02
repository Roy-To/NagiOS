#!/usr/bin/env python3
"""Host tests for the stored-text checks in run_main_audit_checks.py."""

from __future__ import annotations

import hashlib
import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_build_main_image as image_tests  # noqa: E402
from main_image_data import DataError, parse_notes, profile_note_records  # noqa: E402
from run_main_audit_checks import (  # noqa: E402
    EDITED_BODY, check_stored_text, desktops_differ, newest_note_revision,
)
from run_main_image_flow import EVENT_TITLE, FOLDER, NOTE_BODY, NOTE_TITLE, FlowError  # noqa: E402


def revision(number: int, body: str, title: str = NOTE_TITLE, object_id: int = 0x019d,
             deleted: bool = False) -> bytes:
    record_body = b"<!--nagi:block-id=a44b-->\n" + body.encode() + b"\n"
    metadata = (f"nagi-notes-version: 3\nobject-id: {object_id:016x}\n"
                f'title: "{title}"\ncreated-at-ms: 1\nupdated-at-ms: 1\n'
                f"revision: {number}\nworkspace-id: -\nworkspace-ids: []\ntags: []\n"
                f"deleted: {'true' if deleted else 'false'}\nbody-byte-length: {len(record_body)}\n"
                f"body-sha256: {hashlib.sha256(record_body).hexdigest()}").encode()
    document_sha = hashlib.sha256(b"---\n" + metadata + b"\n---\n" + record_body).hexdigest()
    return (b"\x01\x02---\n" + metadata + b"\ndocument-sha256: "
            + document_sha.encode() + b"\n---\n" + record_body)


def legacy_v1(number: int, body: str, title: str = NOTE_TITLE, object_id: int = 0x019d,
              deleted: bool = False) -> bytes:
    record_body = b"<!--nagi:block-id=a44b-->\n" + body.encode() + b"\n"
    metadata = (f"nagi-notes-version: 1\nobject-id: {object_id:016x}\n"
                f'title: "{title}"\ncreated-at-ms: 1\nupdated-at-ms: 1\n'
                f"revision: {number}\nworkspace-id: -\nworkspace-ids: []\ntags: []\n"
                f"deleted: {'true' if deleted else 'false'}").encode()
    return b"\x01\x02---\n" + metadata + b"\n---\n" + record_body


def legacy_v2(number: int, body: str, title: str = NOTE_TITLE, object_id: int = 0x019d,
              deleted: bool = False) -> bytes:
    record_body = b"<!--nagi:block-id=a44b-->\n" + body.encode() + b"\n"
    metadata = (f"nagi-notes-version: 2\nobject-id: {object_id:016x}\n"
                f'title: "{title}"\ncreated-at-ms: 1\nupdated-at-ms: 1\n'
                f"revision: {number}\nworkspace-id: -\nworkspace-ids: []\ntags: []\n"
                f"deleted: {'true' if deleted else 'false'}\nbody-byte-length: {len(record_body)}\n"
                f"body-sha256: {hashlib.sha256(record_body).hexdigest()}").encode()
    return b"\x01\x02---\n" + metadata + b"\n---\n" + record_body


def legacy_crlf_metadata(record: bytes) -> bytes:
    """Use CRLF between metadata fields while keeping LF front-matter framing."""
    prefix = b"\x01\x02---\n"
    if not record.startswith(prefix):
        raise AssertionError("legacy Notes record lacks its framing prefix")
    metadata, separator, body = record[len(prefix):].partition(b"\n---\n")
    if not separator:
        raise AssertionError("legacy Notes record lacks its closing front matter")
    lines = metadata.split(b"\n")
    crlf_metadata = lines[0] + b"\n" + b"\r\n".join(lines[1:-1]) + b"\n" + lines[-1]
    return prefix + crlf_metadata + separator + body


def replace_legacy_metadata(record: bytes, field: bytes, value: bytes) -> bytes:
    prefix = b"\x01\x02---\n"
    if not record.startswith(prefix):
        raise AssertionError("legacy Notes record lacks its framing prefix")
    header, separator, body = record[len(prefix):].partition(b"\n---\n")
    if not separator:
        raise AssertionError("legacy Notes record lacks its closing front matter")
    lines = []
    replaced = False
    for line in header.splitlines():
        if line.startswith(b"document-sha256: "):
            continue
        if line.startswith(field + b": "):
            line = field + b": " + value
            replaced = True
        lines.append(line)
    if not replaced:
        raise AssertionError(f"legacy Notes record lacks {field!r}")
    metadata = b"\n".join(lines)
    if b"nagi-notes-version: 3" in metadata.splitlines():
        digest = hashlib.sha256(b"---\n" + metadata + b"\n---\n" + body).hexdigest()
        metadata += b"\ndocument-sha256: " + digest.encode()
    return prefix + metadata + b"\n---\n" + body


def profile_record(object_id: int, number: int, title: str, body: bytes,
                   extra_metadata: bytes = b"", omit: bytes | None = None) -> bytes:
    # The v3 writer hashes the rendered body, then the document without its digest.
    metadata = (
        "---\nnagi-notes-version: 3\n"
        f"object-id: {object_id:016x}\ntitle: \"{title}\"\n"
        f"created-at-ms: 1\nupdated-at-ms: 1\nrevision: {number}\n"
        "workspace-id: -\nworkspace-ids: []\ntags: []\ndeleted: false\n"
        f"body-byte-length: {len(body)}\nbody-sha256: {hashlib.sha256(body).hexdigest()}\n"
    ).encode() + extra_metadata
    if omit is not None:
        metadata = b"".join(line for line in metadata.splitlines(keepends=True)
                            if not line.startswith(omit + b":"))
    digest = hashlib.sha256(metadata + b"---\n" + body).hexdigest().encode()
    text = metadata + b"document-sha256: " + digest + b"\n---\n" + body
    return struct.pack(">QQI", object_id, number, len(text)) + text


class AuditChecksTest(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())

    def data(self, note: bytes, locale: bytes = b"NAGI-SYSLOCALE-1\nen-US\n",
             event: str = EVENT_TITLE, folder: str = FOLDER) -> Path:
        notes = self.root / "profile-notes-v1/profile_x/objects"
        notes.mkdir(parents=True)
        (notes / "7b40").write_bytes(note)
        (notes / ".notes-index-initialized-v1").write_bytes(b"\0" * 16)
        calendar = self.root / "profile-calendar-v1/profile_x/objects"
        calendar.mkdir(parents=True)
        (calendar / "snapshot-1").write_bytes(image_tests.DataTests.calendar_snapshot(
            title=event.encode(), description=EVENT_TITLE.encode()))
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

    def test_reversed_legacy_revisions_fail_at_audit_entry(self) -> None:
        root = self.data(b"")
        objects = root / "profile-notes-v1/profile_x/objects"
        builders = (("v2", legacy_v2), ("v3", revision))
        for version, build in builders:
            with self.subTest(version=version):
                (objects / "same-object").write_bytes(
                    build(2, EDITED_BODY) + build(1, NOTE_BODY))
                with self.assertRaisesRegex(FlowError, "out of order"):
                    check_stored_text(root, "en")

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
        self.assertEqual(stored, {"note_title": False, "note_body_edited": False,
                                  "event_title": False, "folder": False, "locale": False})
        self.assertTrue(check_stored_text(root, "ja")["locale"])

    def test_legacy_notes_do_not_combine_title_and_edit_across_objects(self) -> None:
        root = self.data(b"")
        objects = root / "profile-notes-v1/profile_x/objects"
        builders = (("v1", legacy_v1), ("v2", legacy_v2), ("v3", revision))
        for version, build in builders:
            with self.subTest(version=version):
                (objects / "target").write_bytes(
                    build(1, NOTE_BODY, NOTE_TITLE, object_id=0x019d))
                (objects / "other").write_bytes(
                    build(1, EDITED_BODY, "another note", object_id=0x019e))
                stored = check_stored_text(root, "en")
                self.assertTrue(stored["note_title"])
                self.assertFalse(stored["note_body_edited"])

    def test_deleted_latest_legacy_note_revision_cannot_count_as_saved(self) -> None:
        root = self.data(b"")
        objects = root / "profile-notes-v1/profile_x/objects"
        builders = (("v1", legacy_v1), ("v2", legacy_v2), ("v3", revision))
        for version, build in builders:
            with self.subTest(version=version):
                (objects / "live").write_bytes(
                    build(1, EDITED_BODY, object_id=0x019d))
                (objects / "deleted").write_bytes(
                    build(2, EDITED_BODY, object_id=0x019d, deleted=True))
                stored = check_stored_text(root, "en")
                self.assertFalse(stored["note_title"])
                self.assertFalse(stored["note_body_edited"])

    def test_profile_index_uses_record_boundaries_and_note_identity(self) -> None:
        body = EDITED_BODY + "\nrevision: 0\n---\nnagi-notes-version: 3\n"
        index = (b"NAGI-PROFILE-NOTES\0\x01" + struct.pack(">I", 3)
                 + profile_record(1, 1, NOTE_TITLE, NOTE_BODY.encode())
                 + profile_record(1, 2, NOTE_TITLE, body.encode())
                 + profile_record(2, 1, "another note", b"different text"))
        snapshot = b"NAGSNP01" + struct.pack("<QQ", 4, len(index)) + index
        root = self.data(b"")
        (root / "profile-notes-v1/profile_x/objects/7b40").write_bytes(snapshot)
        stored = check_stored_text(root, "en")
        self.assertTrue(stored["note_title"])
        self.assertTrue(stored["note_body_edited"])

        file = root / "profile-notes-v1/profile_x/objects/7b40"
        file.write_bytes(snapshot[:-1])
        with self.assertRaisesRegex(FlowError, "invalid Notes snapshot envelope"):
            check_stored_text(root, "en")

        index = (b"NAGI-PROFILE-NOTES\0\x01" + struct.pack(">I", 2)
                 + profile_record(1, 1, NOTE_TITLE, NOTE_BODY.encode())
                 + profile_record(2, 1, "another note", EDITED_BODY.encode()))
        file.write_bytes(b"NAGSNP01" + struct.pack("<QQ", 2, len(index)) + index)
        stored = check_stored_text(root, "en")
        self.assertTrue(stored["note_title"])
        self.assertFalse(stored["note_body_edited"])

    def test_current_notes_writer_document_is_accepted(self) -> None:
        # Captured from the actual encode_stored integrity fixture.
        note = b"""---
nagi-notes-version: 3
object-id: 0000000000001234
title: "integrity title"
created-at-ms: 1
updated-at-ms: 1
revision: 1
workspace-id: -
workspace-ids: []
tags: []
deleted: false
body-byte-length: 53
body-sha256: a4f7e9967a9c2a8ddab652e5af66006f1af7ab5301c7171f4d5cc9080dd36336
document-sha256: a2b855e7cbfa6e0d88fab816e5dd8561e10d4456ba507e312d0cf97fc8b2645f
---
<!--nagi:block-id=0000000000001235-->
integrity body
"""
        record = struct.pack(">QQI", 0x1234, 1, len(note)) + note
        index = b"NAGI-PROFILE-NOTES\0\x01" + struct.pack(">I", 1) + record
        self.assertEqual(
            profile_note_records(index),
            [(b'"integrity title"', b"<!--nagi:block-id=0000000000001235-->\nintegrity body\n")],
        )

    def test_shared_data_reader_respects_notes_record_lengths_and_title_escapes(self) -> None:
        body = b"revision: 0\n---\nnagi-notes-version: 3\n"
        stored = profile_record(1, 1, r'quote \"here\"', body)
        index = b"NAGI-PROFILE-NOTES\0\x01" + struct.pack(">I", 1) + stored
        notes = parse_notes(b"NAGSNP01" + struct.pack("<QQ", 1, len(index)) + index)
        self.assertEqual(len(notes), 1)
        self.assertEqual(notes[0][1].title, 'quote "here"')
        self.assertEqual(notes[0][1].body, body.decode().rstrip("\n"))

    def test_legacy_notes_use_record_lengths_and_decode_title_escapes(self) -> None:
        body = ("first line\n---\nnagi-notes-version: 3\nobject-id: 019e\n"
                'title: "fake record"\nrevision: 0\ndeleted: false\n'
                "body-byte-length: 0\n---\nlast line")
        stored = revision(1, body, title=r'quote \"here\" \\ path')
        notes = parse_notes(stored)
        self.assertEqual(len(notes), 1)
        self.assertEqual(notes[0][1].title, 'quote "here" \\ path')
        self.assertEqual(notes[0][1].body, body)

    def test_legacy_notes_preserve_unicode_line_separator_in_quoted_metadata(self) -> None:
        title = "first\u2028second"
        tag = "tag\u2028value"
        records = (
            ("v1", legacy_v1(1, EDITED_BODY, title=title)),
            ("v2", legacy_v2(1, EDITED_BODY, title=title)),
            ("v3", revision(1, EDITED_BODY, title=title)),
        )
        for version, original in records:
            stored = replace_legacy_metadata(
                original, b"tags", f'["{tag}"]'.encode("utf-8"),
            )
            with self.subTest(version=version):
                notes = parse_notes(stored)
                self.assertEqual(len(notes), 1)
                self.assertEqual(notes[0][1].title, title)
                self.assertEqual(notes[0][1].body, EDITED_BODY)

    def test_legacy_v1_v2_notes_accept_crlf_metadata_lines(self) -> None:
        records = (
            ("v1", legacy_crlf_metadata(legacy_v1(1, EDITED_BODY))),
            ("v2", legacy_crlf_metadata(legacy_v2(1, EDITED_BODY))),
        )
        for version, stored in records:
            with self.subTest(version=version):
                notes = parse_notes(stored)
                self.assertEqual(len(notes), 1)
                self.assertEqual(notes[0][1].body, EDITED_BODY)
                self.assertEqual(notes[0][1].revision, 1)

    def test_legacy_v3_notes_reject_crlf_metadata_lines(self) -> None:
        stored = legacy_crlf_metadata(revision(1, EDITED_BODY))
        with self.assertRaisesRegex(DataError, "v3 metadata contains CR"):
            parse_notes(stored)

    def test_legacy_notes_reject_a_truncated_declared_body(self) -> None:
        with self.assertRaisesRegex(DataError, "truncated legacy Notes body"):
            parse_notes(revision(1, NOTE_BODY)[:-2])

    def test_v2_and_v3_stale_body_digests_cannot_count_as_saved(self) -> None:
        for stored in (legacy_v2(1, EDITED_BODY), revision(1, EDITED_BODY)):
            body_start = stored.rfind(b"---\n") + len(b"---\n")
            changed = stored[:body_start] + b"X" + stored[body_start + 1:]
            with self.subTest(version=stored.split(b"nagi-notes-version: ", 1)[1][:1]), \
                    self.assertRaisesRegex(FlowError, "body digest mismatch"):
                newest_note_revision(changed)

    def test_v3_stale_document_digest_cannot_count_as_saved(self) -> None:
        stored = revision(1, EDITED_BODY)
        changed = stored.replace(b"revision: 1\n", b"revision: 2\n", 1)
        with self.assertRaisesRegex(FlowError, "document digest mismatch"):
            newest_note_revision(changed)

    def test_version_specific_integrity_fields_are_required(self) -> None:
        v2_without_body_digest = legacy_v2(1, EDITED_BODY).replace(
            b"body-sha256: ", b"body-digest-removed: ", 1,
        )
        v3_without_document_digest = revision(1, EDITED_BODY).replace(
            b"document-sha256: ", b"document-digest-removed: ", 1,
        )
        for stored in (v2_without_body_digest, v3_without_document_digest):
            with self.subTest(version=stored.split(b"nagi-notes-version: ", 1)[1][:1]), \
                    self.assertRaises(FlowError):
                newest_note_revision(stored)

    def test_malformed_legacy_metadata_line_is_not_ignored(self) -> None:
        stored = revision(1, EDITED_BODY).replace(
            b"tags: []\n", b"tags: []\nmalformed metadata\n", 1,
        )
        with self.assertRaisesRegex(FlowError, "invalid UTF-8|metadata"):
            newest_note_revision(stored)

    def test_legacy_metadata_values_match_notes_decoder(self) -> None:
        malformed = (
            (b"object-id", b"019d"),
            (b"created-at-ms", b"-1"),
            (b"created-at-ms", b"9" * 5000),
            (b"updated-at-ms", b"18446744073709551616"),
            (b"revision", b"0"),
            (b"title", b'"bad\\q"'),
            (b"workspace-id", b"workspace"),
            (b"workspace-ids", b'["000000000000019g"]'),
            (b"tags", b"[unquoted]"),
        )
        records = (
            ("v1", legacy_v1(1, EDITED_BODY)),
            ("v2", legacy_v2(1, EDITED_BODY)),
            ("v3", revision(1, EDITED_BODY)),
        )
        for version, record in records:
            for field, value in malformed:
                bad = replace_legacy_metadata(record, field, value)
                with self.subTest(version=version, field=field.decode()):
                    with self.assertRaises(FlowError):
                        newest_note_revision(bad)

    def test_front_matter_like_note_body_does_not_change_revision_order(self) -> None:
        body = (EDITED_BODY + "\nrevision: 0\n---\nnagi-notes-version: 3\n"
                'object-id: 019e\ntitle: "fake record"\nrevision: 0\n'
                "deleted: false\nbody-byte-length: 0\n---\n")
        stored = revision(1, body)
        newest = newest_note_revision(stored)
        self.assertEqual(newest, stored[2:])
        self.assertIn(EDITED_BODY.encode(), newest)

    def test_legacy_v1_body_keeps_front_matter_like_text_through_end_of_file(self) -> None:
        body = (b"before\n---\nnagi-notes-version: 3\nobject-id: 019e\n"
                b'title: "fake record"\nrevision: 0\ndeleted: false\n'
                b"body-byte-length: 0\n---\nafter")
        stored = (b"---\nnagi-notes-version: 1\nobject-id: 000000000000019d\n"
                  b'title: "legacy note"\ncreated-at-ms: 1\nupdated-at-ms: 1\n'
                  b"revision: 1\nworkspace-id: -\nworkspace-ids: []\n"
                  b"tags: []\ndeleted: false\n---\n" + body)
        notes = parse_notes(stored)
        self.assertEqual(len(notes), 1)
        self.assertEqual(notes[0][1].body, body.decode())
        self.assertEqual(newest_note_revision(stored), stored)

    def test_invalid_profile_metadata_or_encoding_cannot_count_as_saved(self) -> None:
        prefix = b"NAGI-PROFILE-NOTES\0\x01" + struct.pack(">I", 1)
        body = EDITED_BODY.encode() + b"\n"
        good = profile_record(1, 1, NOTE_TITLE, body)
        self.assertEqual(profile_note_records(prefix + good), [(f'"{NOTE_TITLE}"'.encode(), body)])
        for index, bad in enumerate((
            profile_record(1, 1, NOTE_TITLE, body + b"\xff"),
            profile_record(1, 1, NOTE_TITLE, body, b"revision : 1\n"),
            good[:-1] + b"!",
            good.replace(b"updated-at-ms: 1", b"updated-at-ms: 2"),
            *(profile_record(1, 1, NOTE_TITLE, body, omit=field) for field in (
                b"created-at-ms", b"updated-at-ms", b"workspace-id", b"workspace-ids", b"tags",
            )),
        )):
            with self.subTest(case=index), self.assertRaises(DataError):
                profile_note_records(prefix + bad)

    def test_revisions_out_of_order_fail(self) -> None:
        with self.assertRaises(FlowError):
            newest_note_revision(revision(2, NOTE_BODY) + revision(1, EDITED_BODY))

    def test_store_without_revision_records_fails(self) -> None:
        with self.assertRaises(FlowError):
            newest_note_revision(b"NAGSNP01 nothing here")

    def test_corrupt_calendar_snapshot_does_not_count_as_saved(self) -> None:
        root = self.data(revision(1, EDITED_BODY))
        snapshot = root / "profile-calendar-v1/profile_x/objects/snapshot-1"
        snapshot.write_bytes(snapshot.read_bytes()[:-1])
        with self.assertRaisesRegex(FlowError, "invalid Calendar snapshot"):
            check_stored_text(root, "en")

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
