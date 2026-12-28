"""Host-only checks of the development Activity reader."""
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

from activity_notes_readback import (
    ACTIVITY_MAGIC, ACTIVITY_ROW, activity_matches_notes, latest_notes_target,
)
from main_image_data import DataError, DataView, Note, SNAPSHOT_HEADER, SNAPSHOT_MAGIC


class ActivityReadbackTests(unittest.TestCase):
    def test_reads_only_the_owner_reserved_snapshot_in_journal_order(self):
        with tempfile.TemporaryDirectory() as scratch:
            profile = Path(scratch) / "profile_fixture"
            objects = profile / "objects"
            objects.mkdir(parents=True)
            marker = profile / "reservation.v1"
            marker.write_bytes(
                b"NAGI-ACTIVITY-PROFILE-1\n0000000000000001\nprofile_fixture\n"
                b"principal\n0000000000000002\n"
            )
            first = ACTIVITY_ROW.pack(1, 5, 1, 11, 20, 0)
            latest = ACTIVITY_ROW.pack(1, 6, 1, 12, 10, 0)

            def store(payload, revision=1):
                return SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, revision, len(payload)) + payload

            snapshot = objects / "snapshot-0000000000000002"
            snapshot.write_bytes(store(ACTIVITY_MAGIC + first + latest))
            (objects / "snapshot-0000000000000003").write_bytes(store(ACTIVITY_MAGIC + first))
            self.assertEqual(latest_notes_target(profile), (2, "000000000000000c"))

            for malformed in (
                store(ACTIVITY_MAGIC + first, 0),
                store(b"UNKNOWN1" + first),
                store(ACTIVITY_MAGIC + first[:-1]),
                store(ACTIVITY_MAGIC + ACTIVITY_ROW.pack(1, 6, 1, 0, 10, 0)),
                store(ACTIVITY_MAGIC + ACTIVITY_ROW.pack(1, 6, 1, 12, 10, 1_000_000_000)),
                store(ACTIVITY_MAGIC + first * 129),
            ):
                snapshot.write_bytes(malformed)
                with self.assertRaises(DataError):
                    latest_notes_target(profile)
            snapshot.rename(objects / "retained-reserved-snapshot")
            with self.assertRaises(DataError):
                latest_notes_target(profile)

    def test_reference_requires_the_edited_live_note_and_an_independent_comparison_note(self):
        with tempfile.TemporaryDirectory() as scratch:
            tree = Path(scratch)
            (tree / "profile-activity-v1/profile_fixture").mkdir(parents=True)
            notes = tree / "profile-notes-v1/profile_fixture"
            notes.mkdir(parents=True)
            target = "000000000000000c"
            wrong = "000000000000000d"
            current = DataView(notes={
                target: Note("Edited note", "edited body", False, 2),
                wrong: Note("Other note", "other body", False, 1),
            })
            with (patch("activity_notes_readback.latest_notes_target", return_value=(1, target)),
                  patch("activity_notes_readback.read_tree", return_value=current)):
                check = lambda: activity_matches_notes(tree, 0, "Edited note", "edited body")
                self.assertTrue(check())
                current.notes[target].deleted = True
                self.assertFalse(check())
                current.notes[target].deleted = False
                current.notes[target].revision = 1
                self.assertFalse(check())
                current.notes[target].revision = 2
                current.notes[wrong].deleted = True
                self.assertFalse(check())
                current.notes[wrong].deleted = False
                notes.rename(notes.with_name("profile_other"))
                with self.assertRaises(DataError):
                    check()


if __name__ == "__main__":
    unittest.main()
