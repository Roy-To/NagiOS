from dataclasses import replace
import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from uuid import UUID

from boot_acceptance import _parse_newc_records
from build_main_image import Signer, SYSTEM_DOMAIN, newc
from system_ab_bundle import SYSTEM_ENTRY
from system_ab_selection import Bundle
from system_ab_trial_boot import TRIAL_ENTRY, build_trial_initramfs
from system_ab_update import BootPlan


class TrialInitramfsTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.signer = Signer()
        self.addCleanup(self.signer.close)
        self.id = UUID("d938c13a-620d-4bf3-9871-56c4c1fa377d")
        self.plan = BootPlan(self.root, self.root / "data.raw", Bundle("B", "5" * 64),
                             self.id, "", journal_attempt=self.id)
        self.image_sha256 = "a" * 64
        self.metadata = json.dumps({"system": {"sha256": self.image_sha256}}).encode()

    def archive(self, extra=(), *, metadata=None, pin=True):
        if metadata is None:
            metadata = self.metadata
        signed = metadata + self.signer.sign(SYSTEM_DOMAIN + metadata)
        archive = newc([
            ("init", 0o100755, b"development init"),
            ("tmp", 0o41777, b""),
            (SYSTEM_ENTRY, 0o100644, signed),
            *extra,
        ], {})
        (self.root / "initramfs.cpio").write_bytes(archive)
        if pin:
            self.plan = replace(self.plan, initramfs_sha256=hashlib.sha256(archive).hexdigest())
        return archive

    def test_trial_boot_carries_signed_system_digest_and_attempt_without_repacking(self):
        original = self.archive()
        updated = build_trial_initramfs(self.plan, self.signer.public)
        init, old_entries = _parse_newc_records(original)
        updated_init, new_entries = _parse_newc_records(updated)
        self.assertEqual(init, updated_init)
        self.assertEqual(new_entries[:-2], old_entries[:-1])
        name, fields, payload = new_entries[-2]
        self.assertEqual(name, TRIAL_ENTRY)
        self.assertEqual(fields[1], 0o100400)
        self.assertEqual(payload, (
            "nagi-development-ab 1\n"
            f"system-sha256={self.image_sha256}\n"
            f"journal-attempt={self.id}\n"
            "mode=trial\n"
        ).encode())
        confirmed = build_trial_initramfs(replace(self.plan, attempt=None), self.signer.public)
        self.assertEqual(_parse_newc_records(confirmed)[1][-2][2],
                         payload.replace(b"mode=trial", b"mode=confirmed"))

    def test_legacy_confirmed_system_needs_no_descriptor(self):
        original = self.archive()
        legacy = replace(self.plan, attempt=None, journal_attempt=None)
        self.assertEqual(build_trial_initramfs(legacy, self.signer.public), original)

    def test_rejects_a_bounded_archive_replacement_even_with_the_same_signed_metadata(self):
        self.archive()
        self.archive((("other", 0o100400, b"replacement"),), pin=False)
        with self.assertRaisesRegex(ValueError, "selected System receipt"):
            build_trial_initramfs(self.plan, self.signer.public)

    def test_rejects_stale_attempt_duplicate_and_bad_signed_metadata(self):
        self.archive()
        for plan in (replace(self.plan, journal_attempt=None),
                     replace(self.plan, journal_attempt=UUID(int=1))):
            with self.subTest(plan=plan), self.assertRaisesRegex(ValueError, "attempt"):
                build_trial_initramfs(plan, self.signer.public)
        self.archive(((TRIAL_ENTRY, 0o100400, b"old"),))
        with self.assertRaisesRegex(ValueError, "already"):
            build_trial_initramfs(self.plan, self.signer.public)
        self.archive()
        with self.assertRaisesRegex(ValueError, "signature"):
            build_trial_initramfs(self.plan, bytes(32))
        self.archive(metadata=b'{"system":{"sha256":"invalid"}}')
        with self.assertRaisesRegex(ValueError, "image digest"):
            build_trial_initramfs(self.plan, self.signer.public)
