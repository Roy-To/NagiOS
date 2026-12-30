import hashlib
import json
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory
import unittest

from build_main_image import SELECTION_DOMAIN, SYSTEM_DOMAIN, Signer, newc
from data_boot_config import CONFIG_ENTRY
from main_image_evidence import BUNDLE_FILES, evidence
from release_system_image import DATA_BLOCK_SIZE, MIN_DATA_BLOCKS, describe_image, encode_metadata
from system_ab_bundle import SYSTEM_ENTRY, verify_bundle
from system_verity import VerityError


@unittest.skipUnless(shutil.which("openssl"), "OpenSSL is required for the development test key")
class SystemABBundleTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.signer = Signer()
        self.addCleanup(self.signer.close)
        self.source = "1" * 40
        self.selection = (
            b"nagi-data-selection 1\nmode=identity\n"
            b"filesystem-uuid=12345678-9abc-4def-8012-abcdef123456\n"
            b"accounts=accounts\nsnapshots=snapshots\n"
        )

    def bundle(self, name, *, wrong_image=False):
        path = self.root / name
        path.mkdir()
        with (path / "system.raw").open("w+b") as image:
            image.write(name.encode())
            image.truncate(MIN_DATA_BLOCKS * DATA_BLOCK_SIZE)
            metadata = describe_image(image, MIN_DATA_BLOCKS, bytes(32), generate=True)
            if wrong_image:
                image.seek(0)
                image.write(b"x")
        metadata_bytes = encode_metadata(metadata)
        signed_system = metadata_bytes + self.signer.sign(SYSTEM_DOMAIN + metadata_bytes)
        signed_selection = self.selection + self.signer.sign(SELECTION_DOMAIN + self.selection)
        initial = b"synthetic init"
        archive = newc([
            ("init", 0o100755, initial),
            (SYSTEM_ENTRY, 0o100644, signed_system),
            (CONFIG_ENTRY, 0o100644, signed_selection),
        ], {})
        (path / "initramfs.cpio").write_bytes(archive)
        (path / "kernel.bzImage").write_bytes(b"synthetic kernel")
        (path / "data-template.raw").write_bytes(b"synthetic template")
        record = {name: hashlib.sha256((path / name).read_bytes()).hexdigest() for name in BUNDLE_FILES}
        record["init"] = hashlib.sha256(initial).hexdigest()
        record["source"] = self.source
        (path / "build.json").write_text(json.dumps(record), encoding="utf-8")
        return path, evidence(path, self.source)

    def test_two_signed_candidates_can_share_data_and_have_distinct_digests(self):
        a, pin_a = self.bundle("A")
        b, pin_b = self.bundle("B")
        actual_a = verify_bundle(a, pin_a, self.signer.public, self.selection)
        actual_b = verify_bundle(b, pin_b, self.signer.public, self.selection)
        self.assertNotEqual(actual_a, actual_b)

    def test_rejects_wrong_pin_key_data_and_system_bytes(self):
        bundle, pinned = self.bundle("A")
        _, other = self.bundle("B")
        with self.assertRaisesRegex(ValueError, "fixed System identity"):
            verify_bundle(bundle, other, self.signer.public, self.selection)
        with self.assertRaisesRegex(ValueError, "development trust anchor"):
            verify_bundle(bundle, pinned, bytes(32), self.selection)
        with self.assertRaisesRegex(ValueError, "same Data"):
            verify_bundle(bundle, pinned, self.signer.public, self.selection + b"another selection")
        wrong, pin_wrong = self.bundle("C", wrong_image=True)
        with self.assertRaisesRegex(VerityError, "tree mismatch"):
            verify_bundle(wrong, pin_wrong, self.signer.public, self.selection)


if __name__ == "__main__":
    unittest.main()
