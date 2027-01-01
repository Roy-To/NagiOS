import hashlib
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from build_development_servo_media import WORKER_NAME, build
from prepare_development_servo_media import make_preimage
import release_system_image as system


def digest(data):
    return hashlib.sha256(data).hexdigest()


@unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "requires e2fsprogs")
class PrepareDevelopmentServoMediaTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        directory = tempfile.TemporaryDirectory()
        cls.addClassCleanup(directory.cleanup)
        root = Path(directory.name)
        worker = root / WORKER_NAME
        payload = b"synthetic Servo worker"
        worker.write_bytes(payload)
        cls.medium = root / "medium"
        cls.pin = build(worker, digest(payload), len(payload), 4096, cls.medium)
        cls.system_digest = digest(b"synthetic development System")
        cls.worker_digest = digest(payload)

    def test_binds_the_system_generation_media_and_worker(self):
        preimage = make_preimage(self.medium, self.pin, self.system_digest, 7)
        domain, payload = preimage.split(b"\0", 1)
        self.assertEqual(domain, b"nagi-development-servo-media-v1")
        record = json.loads(payload)
        receipt = json.loads((self.medium / "readback.json").read_bytes())
        self.assertEqual(payload, system.encode_metadata(record))
        self.assertEqual(record["system_image_sha256"], self.system_digest)
        self.assertEqual(record["generation"], 7)
        self.assertEqual(record["worker"]["sha256"], self.worker_digest)
        self.assertEqual(record["image"]["sha256"], receipt["image_sha256"])
        self.assertEqual(record["verity"], receipt["verity"])

    def test_rejects_an_ai_receipt_even_with_a_matching_pin(self):
        with tempfile.TemporaryDirectory() as directory:
            medium = Path(directory)
            receipt = json.loads((self.medium / "readback.json").read_bytes())
            receipt["scope"] = "unsigned_development_e4_media_candidate"
            raw = system.encode_metadata(receipt)
            (medium / "readback.json").write_bytes(raw)
            with self.assertRaisesRegex(ValueError, "unsigned Servo"):
                make_preimage(medium, digest(raw), self.system_digest, 7)

    def test_rejects_changed_image_even_with_unchanged_receipt_and_geometry(self):
        with tempfile.TemporaryDirectory() as directory:
            medium = Path(directory) / "copy"
            shutil.copytree(self.medium, medium)
            image = medium / "geometry" / system.IMAGE_NAME
            image.chmod(0o600)
            with image.open("r+b") as stream:
                stream.seek(4096)
                original = stream.read(1)
                stream.seek(4096)
                stream.write(bytes([original[0] ^ 1]))
            with self.assertRaises(system.VerityError):
                make_preimage(medium, self.pin, self.system_digest, 7)

    def test_rejects_unpinned_or_invalid_target(self):
        with self.assertRaisesRegex(ValueError, "receipt SHA-256"):
            make_preimage(self.medium, digest(b"other receipt"), self.system_digest, 7)
        for system_digest, generation in (("invalid", 7), (self.system_digest, 0), (self.system_digest, True)):
            with self.subTest(system_digest=system_digest, generation=generation):
                with self.assertRaises(ValueError):
                    make_preimage(self.medium, self.pin, system_digest, generation)


if __name__ == "__main__":
    unittest.main()
