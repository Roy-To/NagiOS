import hashlib
import json
import shutil
import subprocess
import tempfile
import unittest
import uuid
from pathlib import Path

from main_image_data import DataError, SNAPSHOT_HEADER, SNAPSHOT_MAGIC
from notification_snapshot_receipt import (
    NotificationScope, observe, observe_development_boot, pin_notification_data,
    verify_development_reboot, verify_reboot,
)


SCOPE = NotificationScope(1, "profile_fixture", "user:fixture", 10)
OTHER_SCOPE = NotificationScope(1, "profile_other", "user:fixture", 10)
NOTICE_ID = bytes([1] * 16)


class NotificationReceiptTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.uuids = {}

    def write_image(
        self, image, scope, generation, lifecycle, *, duplicate=False, new_uuid=False,
        revision=None, identity_probe=False, second_publication=False, focus_probe=False,
        additional_focus_owner=None,
    ):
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
        if identity_probe:
            row.update(source_identity="nagi.identity", source_reference="nagi.identity",
                       source_kind="system_service")
        if focus_probe:
            row.update(source_identity="nagi.identity", source_reference="nagi.identity",
                       source_kind="system_service", expires_at=None, read_state="unread")
        records = [row, row] if duplicate else [row]
        if second_publication:
            records.append(dict(row, id=[2] * 16, lifecycle="active", read_state="unread"))
        body = json.dumps({
            "schema_version": 1, "generation": generation, "records": records,
        }).encode()
        if revision is None:
            revision = generation
        record = SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, revision, len(body)) + body
        (objects / f"snapshot-{scope.object_id:016x}").write_bytes(record)
        if additional_focus_owner is not None:
            other_scope, other_notice = additional_focus_owner
            other_owner = owner.with_name(other_scope.profile)
            other_objects = other_owner / "objects"
            other_objects.mkdir(parents=True)
            (other_owner / "reservation.v1").write_bytes(other_scope.reservation())
            other_body = json.dumps({
                "schema_version": 1, "generation": generation,
                "records": [dict(row, id=list(other_notice))],
            }).encode()
            (other_objects / f"snapshot-{other_scope.object_id:016x}").write_bytes(
                SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, revision, len(other_body)) + other_body,
            )
        with image.open("wb") as stream:
            stream.truncate(8 * 1024 * 1024)
        if new_uuid or image not in self.uuids:
            self.uuids[image] = str(uuid.uuid4())
        subprocess.run(
            ["mke2fs", "-q", "-t", "ext4", "-F", "-U", self.uuids[image], "-d", str(tree), str(image)],
            check=True, capture_output=True,
        )

    @unittest.skipUnless(
        all(shutil.which(name) for name in ("mke2fs", "e2fsck", "debugfs")), "requires ext4 tools"
    )
    def test_focus_witness_matches_the_unread_record_in_the_same_owner(self):
        from notification_snapshot_receipt import require_focus_notices

        image = self.work / "focus.raw"
        digest = hashlib.sha256(NOTICE_ID).hexdigest()
        identity = (b"0000000000000001", b"profile_fixture", b"user:fixture")
        self.write_image(image, SCOPE, 1, "active", focus_probe=True)
        with pin_notification_data(image) as data:
            require_focus_notices(data, {identity: digest})
            with self.assertRaises(DataError):
                require_focus_notices(data, {identity: "a" * 64})
            for wrong in (
                (b"0000000000000002", *identity[1:]),
                (identity[0], b"profile_other", identity[2]),
                (*identity[:2], b"user:other"),
            ):
                with self.subTest(wrong=wrong), self.assertRaises(DataError):
                    require_focus_notices(data, {wrong: digest})
            self.write_image(image, SCOPE, 2, "active", focus_probe=True, second_publication=True)
            with self.assertRaises(DataError):
                require_focus_notices(data, {identity: digest})
            self.write_image(image, SCOPE, 3, "dismissed", focus_probe=True)
            with self.assertRaises(DataError):
                require_focus_notices(data, {identity: digest})

    @unittest.skipUnless(
        all(shutil.which(name) for name in ("mke2fs", "e2fsck", "debugfs")), "requires ext4 tools"
    )
    def test_focus_profile_pair_rejects_swapped_owners_and_shared_notice_ids(self):
        from notification_snapshot_receipt import require_focus_notices

        image = self.work / "focus-pair.raw"
        other_scope = NotificationScope(2, "profile_other", "user:other", 11)
        other_notice = bytes([2]) * 16
        owner_a = (b"0000000000000001", b"profile_fixture", b"user:fixture")
        owner_b = (b"0000000000000002", b"profile_other", b"user:other")
        digest_a = hashlib.sha256(NOTICE_ID).hexdigest()
        digest_b = hashlib.sha256(other_notice).hexdigest()
        ordered = {owner_a: digest_a, owner_b: digest_b}

        self.write_image(image, SCOPE, 1, "active", focus_probe=True,
                         additional_focus_owner=(other_scope, other_notice))
        with pin_notification_data(image) as data:
            source_digest = self.digest(image)
            require_focus_notices(data, ordered)
            require_focus_notices(data, {owner_b: digest_b, owner_a: digest_a})
            self.assertEqual(self.digest(image), source_digest)
            with self.assertRaisesRegex(DataError, "expected one"):
                require_focus_notices(data, {owner_a: digest_a})
            with self.assertRaisesRegex(DataError, "differs from the committed notice"):
                require_focus_notices(data, {owner_a: digest_b, owner_b: digest_a})
            with self.assertRaisesRegex(DataError, "owners differ"):
                require_focus_notices(data, {
                    owner_a: digest_a, (*owner_b[:2], b"user:fixture"): digest_b,
                })
            with self.assertRaisesRegex(DataError, "distinct"):
                require_focus_notices(data, {owner_a: digest_a, owner_b: digest_a})

            self.write_image(image, SCOPE, 1, "active", focus_probe=True)
            with self.assertRaisesRegex(DataError, "expected two"):
                require_focus_notices(data, ordered)
            self.write_image(image, SCOPE, 1, "active", focus_probe=True,
                             additional_focus_owner=(other_scope, NOTICE_ID))
            with self.assertRaisesRegex(DataError, "differs from the committed notice"):
                require_focus_notices(data, ordered)

    def digest(self, image):
        return hashlib.sha256(image.read_bytes()).digest()

    @unittest.skipUnless(
        all(shutil.which(name) for name in ("mke2fs", "e2fsck", "debugfs")), "requires ext4 tools"
    )
    def test_same_image_profile_object_and_notification_have_boolean_evidence(self):
        image = self.work / "same.raw"
        self.write_image(image, SCOPE, 2, "active")
        source_digest = self.digest(image)
        with pin_notification_data(image) as data:
            before = observe(data, SCOPE, NOTICE_ID)
            reopened = observe(data, SCOPE, NOTICE_ID)
            self.assertEqual(self.digest(image), source_digest)
            self.write_image(image, SCOPE, 3, "dismissed")
            dismissed = observe(data, SCOPE, NOTICE_ID)

            self.assertEqual(verify_reboot(before, reopened, dismissed), {
                "same_owner": True,
                "read_after_reboot": True,
                "dismissal_saved": True,
            })

            different_image = self.work / "different.raw"
            shutil.copyfile(image, different_image)
            with pin_notification_data(different_image) as other:
                with self.assertRaisesRegex(DataError, "same Data"):
                    verify_reboot(before, reopened, observe(other, SCOPE, NOTICE_ID))

            self.write_image(image, OTHER_SCOPE, 2, "active")
            with self.assertRaisesRegex(DataError, "same Data"):
                verify_reboot(before, observe(data, OTHER_SCOPE, NOTICE_ID), dismissed)

            other_object = NotificationScope(1, SCOPE.profile, SCOPE.principal, 11)
            self.write_image(image, other_object, 2, "active")
            with self.assertRaisesRegex(DataError, "reservation differs"):
                observe(data, SCOPE, NOTICE_ID)
            with self.assertRaisesRegex(DataError, "same Data"):
                verify_reboot(before, observe(data, other_object, NOTICE_ID), dismissed)

    @unittest.skipUnless(
        all(shutil.which(name) for name in ("mke2fs", "e2fsck", "debugfs")), "requires ext4 tools"
    )
    def test_development_reboot_distinguishes_the_new_ready_notice_from_the_original(self):
        image = self.work / "same.raw"
        witness = hashlib.sha256(NOTICE_ID).hexdigest()
        self.write_image(image, SCOPE, 2, "active", identity_probe=True)
        with pin_notification_data(image) as data:
            before = observe_development_boot(data, witness, reboot=False)
            self.write_image(image, SCOPE, 4, "dismissed", identity_probe=True,
                             second_publication=True)
            after = observe_development_boot(data, witness, reboot=True)
            self.assertEqual(verify_development_reboot(before, after), {
                "same_owner": True, "read_after_reboot": True, "dismissal_saved": True,
            })
            with self.assertRaisesRegex(DataError, "witness"):
                observe_development_boot(data, "a" * 64, reboot=True)

            self.write_image(image, SCOPE, 4, "dismissed", identity_probe=True)
            with self.assertRaisesRegex(DataError, "number"):
                observe_development_boot(data, witness, reboot=True)

            self.write_image(image, SCOPE, 5, "dismissed", identity_probe=True,
                             second_publication=True, revision=4)
            with self.assertRaisesRegex(DataError, "unexpected readiness"):
                verify_development_reboot(before, observe_development_boot(data, witness, reboot=True))

    @unittest.skipUnless(
        all(shutil.which(name) for name in ("mke2fs", "e2fsck", "debugfs")), "requires ext4 tools"
    )
    def test_pin_rejects_path_replacement_and_in_place_filesystem_replacement(self):
        for replace_path in (False, True):
            with self.subTest(replace_path=replace_path):
                image = self.work / "before.raw"
                self.write_image(image, SCOPE, 2, "active", new_uuid=True)
                with self.assertRaisesRegex(DataError, "Data image identity changed"):
                    with pin_notification_data(image) as data:
                        observe(data, SCOPE, NOTICE_ID)
                        if replace_path:
                            replacement = self.work / "clone.raw"
                            shutil.copyfile(image, replacement)
                            replacement.replace(image)
                        else:
                            self.write_image(image, SCOPE, 2, "active", new_uuid=True)
                        observe(data, SCOPE, NOTICE_ID)

    @unittest.skipUnless(
        all(shutil.which(name) for name in ("mke2fs", "e2fsck", "debugfs")), "requires ext4 tools"
    )
    def test_duplicate_id_or_dismissal_without_exact_revision_and_generation_is_rejected(self):
        image = self.work / "same.raw"
        self.write_image(image, SCOPE, 2, "active", duplicate=True)
        with pin_notification_data(image) as data:
            with self.assertRaisesRegex(DataError, "exactly one"):
                observe(data, SCOPE, NOTICE_ID)
            self.write_image(image, SCOPE, 2, "active")
            before = observe(data, SCOPE, NOTICE_ID)
            for generation, revision in ((3, 4), (3, 2), (4, 3)):
                with self.subTest(generation=generation, revision=revision):
                    self.write_image(image, SCOPE, generation, "dismissed", revision=revision)
                    with self.assertRaisesRegex(DataError, "dismissal state"):
                        verify_reboot(before, before, observe(data, SCOPE, NOTICE_ID))
