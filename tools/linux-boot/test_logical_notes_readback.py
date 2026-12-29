"""Host checks for the development logical Notes readback."""
import struct
import tempfile
import unittest
from pathlib import Path

from logical_notes_readback import MAGIC, ROW, logical_notes_from_tree
from main_image_data import DataError, SNAPSHOT_HEADER, SNAPSHOT_MAGIC


# AppId::from_identifier(b"org.nagi.notes") in the Rust package model.
NOTES_APP_ID = 0xD0E2CC249739606B


class LogicalNotesReadbackTests(unittest.TestCase):
    def test_reads_same_exact_owner_and_logical_id_without_execution_data(self):
        with tempfile.TemporaryDirectory() as scratch:
            tree = Path(scratch)
            profile = tree / "profile-logical-sessions-v1/profile_fixture"
            objects = profile / "objects"
            objects.mkdir(parents=True)
            marker = profile / "reservation.v1"
            marker.write_bytes(
                b"NAGI-LOGICAL-SESSIONS-PROFILE-1\n0000000000000001\nprofile_fixture\n"
                b"principal\n0000000000000002\n"
            )
            snapshot = objects / "snapshot-0000000000000002"

            def store(*, owner=2, records=None, revision=1, magic=MAGIC):
                if records is None:
                    records = ROW.pack(NOTES_APP_ID, 5)
                data = magic + struct.pack("<Q", owner) + records
                return SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, revision, len(data)) + data

            snapshot.write_bytes(store())
            first = logical_notes_from_tree(tree)
            self.assertEqual(first.logical_id, 5)
            snapshot.write_bytes(store(revision=2))
            self.assertEqual(first, logical_notes_from_tree(tree))
            marker.write_bytes(marker.read_bytes().replace(b"principal", b"other-principal"))
            self.assertNotEqual(first, logical_notes_from_tree(tree))

            valid_marker = marker.read_bytes()
            for invalid_marker in (
                valid_marker.replace(b"\n", b"\r\n"),
                valid_marker.replace(b"other-principal", b"invalid principal"),
            ):
                marker.write_bytes(invalid_marker)
                with self.assertRaises(DataError):
                    logical_notes_from_tree(tree)
            marker.write_bytes(valid_marker)

            for invalid in (
                store(owner=3),
                store(revision=0),
                store(magic=b"BAD-VERS"),
                store(records=ROW.pack(1, 5)),
                store(records=ROW.pack(NOTES_APP_ID, 0)),
                store(records=ROW.pack(NOTES_APP_ID, 5) * 2),
                store(records=ROW.pack(NOTES_APP_ID, 5) + b"execution"),
            ):
                snapshot.write_bytes(invalid)
                with self.assertRaises(DataError):
                    logical_notes_from_tree(tree)
            (objects / "snapshot-0000000000000003").write_bytes(store(owner=3))
            snapshot.rename(objects / ".retained-snapshot")
            with self.assertRaises(DataError):
                logical_notes_from_tree(tree)


if __name__ == "__main__":
    unittest.main()
