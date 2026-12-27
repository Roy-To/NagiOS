import hashlib
import json
import shutil
import subprocess
import tempfile
import unittest
import uuid
from pathlib import Path

from main_image_data import DataError, SNAPSHOT_HEADER, SNAPSHOT_MAGIC
from notification_snapshot_receipt import NotificationScope, observe, verify_reboot


SCOPE = NotificationScope(1, "profile_fixture", "user:fixture", 10)
OTHER_SCOPE = NotificationScope(1, "profile_other", "user:fixture", 10)
NOTICE_ID = bytes([1] * 16)


class NotificationReceiptTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.uuids = {}

    def write_image(self, image, scope, generation, lifecycle, *, duplicate=False, new_uuid=False):
        tree = self.work / "tree"
        if tree.exists():
            shutil.rmtree(tree)
        owner = tree / "profile-notifications-v1" / scope.profile
        objects = owner / "objects"
        objects.mkdir(parents=True)
        (owner / "reservation.v1").write_bytes(scope.reservation())
        row = {
            "id": list(NOTICE_ID), "source_identity": "app.notes", "source_kind": "application",
            "source_reference": "app.notes", "attribution": {"kind": "redacted"},
            "title": {"kind": "public_text", "text": "Fixture"}, "body": {"kind": "redacted"},
            "priority": "normal", "severity": "informational", "created_at": 100, "expires_at": 200,
            "read_state": "read", "lifecycle": lifecycle, "grouping_key": None, "actions": [],
            "delivery": "immediate",
        }
        body = json.dumps({
            "schema_version": 1, "generation": generation,
            "records": [row, row] if duplicate else [row],
        }).encode()
        record = SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, generation, len(body)) + body
        (objects / f"snapshot-{scope.object_id:016x}").write_bytes(record)
        with image.open("wb") as stream:
            stream.truncate(8 * 1024 * 1024)
        if new_uuid or image not in self.uuids:
            self.uuids[image] = str(uuid.uuid4())
        subprocess.run(
            ["mke2fs", "-q", "-t", "ext4", "-F", "-U", self.uuids[image], "-d", str(tree), str(image)],
            check=True, capture_output=True,
        )

    def digest(self, image):
        return hashlib.sha256(image.read_bytes()).digest()

    @unittest.skipUnless(
        all(shutil.which(name) for name in ("mke2fs", "e2fsck", "debugfs")), "requires ext4 tools"
    )
    def test_same_image_profile_object_and_notification_have_boolean_evidence(self):
        image = self.work / "same.raw"
        self.write_image(image, SCOPE, 2, "active")
        source_digest = self.digest(image)
        before = observe(image, SCOPE, NOTICE_ID)
        original_uuid = self.uuids[image]
        reopened = observe(image, SCOPE, NOTICE_ID)
        self.assertEqual(self.digest(image), source_digest)
        self.write_image(image, SCOPE, 3, "dismissed")
        dismissed = observe(image, SCOPE, NOTICE_ID)

        self.assertEqual(verify_reboot(before, reopened, dismissed), {
            "same_owner": True,
            "read_after_reboot": True,
            "dismissal_saved": True,
        })

        different_image = self.work / "different.raw"
        self.write_image(different_image, SCOPE, 2, "active")
        with self.assertRaisesRegex(DataError, "same Data"):
            verify_reboot(before, observe(different_image, SCOPE, NOTICE_ID), dismissed)

        self.write_image(image, SCOPE, 2, "active", new_uuid=True)
        with self.assertRaisesRegex(DataError, "same Data"):
            verify_reboot(before, observe(image, SCOPE, NOTICE_ID), dismissed)

        # Restore the original filesystem identity to isolate Profile and object checks.
        self.uuids[image] = original_uuid
        self.write_image(image, OTHER_SCOPE, 2, "active")
        with self.assertRaisesRegex(DataError, "same Data"):
            verify_reboot(before, observe(image, OTHER_SCOPE, NOTICE_ID), dismissed)

        other_object = NotificationScope(1, SCOPE.profile, SCOPE.principal, 11)
        self.write_image(image, other_object, 2, "active")
        with self.assertRaisesRegex(DataError, "reservation differs"):
            observe(image, SCOPE, NOTICE_ID)
        with self.assertRaisesRegex(DataError, "same Data"):
            verify_reboot(before, observe(image, other_object, NOTICE_ID), dismissed)

    @unittest.skipUnless(
        all(shutil.which(name) for name in ("mke2fs", "e2fsck", "debugfs")), "requires ext4 tools"
    )
    def test_duplicate_id_or_dismissal_without_a_new_revision_is_rejected(self):
        image = self.work / "same.raw"
        self.write_image(image, SCOPE, 2, "active", duplicate=True)
        with self.assertRaisesRegex(DataError, "exactly one"):
            observe(image, SCOPE, NOTICE_ID)
        self.write_image(image, SCOPE, 2, "active")
        before = observe(image, SCOPE, NOTICE_ID)
        self.write_image(image, SCOPE, 2, "dismissed")
        with self.assertRaisesRegex(DataError, "dismissal state"):
            verify_reboot(before, before, observe(image, SCOPE, NOTICE_ID))
