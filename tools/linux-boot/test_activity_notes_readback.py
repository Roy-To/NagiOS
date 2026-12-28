"""Host-only checks of the development Activity reader."""
import tempfile
import unittest
from pathlib import Path

from activity_notes_readback import ACTIVITY_MAGIC, ACTIVITY_ROW, latest_notes_target
from main_image_data import DataError, SNAPSHOT_HEADER, SNAPSHOT_MAGIC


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


if __name__ == "__main__":
    unittest.main()
