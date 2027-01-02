import hashlib
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from build_development_servo_media import WORKER_NAME, build
from test_prepare import synthetic_static_elf
import prepare_development_servo_media as servo
from prepare_development_servo_media import make_preimage
import release_system_image as system


def digest(data):
    return hashlib.sha256(data).hexdigest()


def make_interop_preimage(medium):
    # Keep the geometry stable across e2fsprogs versions. The ext4 worker
    # readback itself is covered separately by the media builder tests.
    geometry = medium / "geometry"
    geometry.mkdir()
    blocks = 4096
    with (geometry / system.IMAGE_NAME).open("w+b") as image:
        image.truncate(blocks * system.DATA_BLOCK_SIZE)
        metadata = system.describe_image(image, blocks, bytes(32), generate=True)
    raw_metadata = system.encode_metadata(metadata)
    (geometry / system.METADATA_NAME).write_bytes(raw_metadata)
    worker = b"synthetic Servo worker for the shared fixture"
    receipt = system.encode_metadata({
        "scope": "unsigned_development_servo_media_candidate",
        "signed": False,
        "mounted": False,
        "activated": False,
        "image": "geometry/" + system.IMAGE_NAME,
        "image_sha256": metadata["system"]["sha256"],
        "image_size_bytes": metadata["system"]["size_bytes"],
        "geometry_metadata_sha256": digest(raw_metadata),
        "readback": {WORKER_NAME: {"sha256": digest(worker), "size_bytes": len(worker)}},
        "verity": metadata["verity"],
    })
    (medium / "readback.json").write_bytes(receipt)
    return make_preimage(medium, digest(receipt), "c" * 64, 7)


class ServoMediaInteropTest(unittest.TestCase):
    def test_exact_python_output_matches_the_rust_fixture(self):
        fixture = (Path(__file__).resolve().parents[3] / "crates/nagi-system-service-launch/src"
                   / "boot_catalog/testdata/development_servo_media.json")
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(
                make_interop_preimage(Path(directory)),
                b"nagi-development-servo-media-v1\0" + fixture.read_bytes(),
            )


@unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "requires e2fsprogs")
class PrepareDevelopmentServoMediaTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        directory = tempfile.TemporaryDirectory()
        cls.addClassCleanup(directory.cleanup)
        root = Path(directory.name)
        worker = root / WORKER_NAME
        payload = synthetic_static_elf()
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

    def test_stages_pinned_disk_and_signs_the_exact_descriptor_preimage(self):
        signed_inputs = []
        signature = bytes(range(64))

        def sign(message):
            signed_inputs.append(message)
            return signature

        with tempfile.TemporaryDirectory() as directory:
            destination = Path(directory)
            entries = servo.stage(self.medium, self.pin, self.system_digest, destination, sign)
            expected = make_preimage(self.medium, self.pin, self.system_digest, 1)
            self.assertEqual(signed_inputs, [expected])
            self.assertEqual(entries, [
                ("nagi-servo", 0o40755, b""),
                ("nagi-development-servo-media.signed", 0o100644,
                 expected[len(servo.DOMAIN):] + signature),
            ])
            source = self.medium / "geometry" / system.IMAGE_NAME
            disk = destination / "servo-development.raw"
            self.assertEqual(digest(disk.read_bytes()), digest(source.read_bytes()))
            self.assertEqual(disk.stat().st_mode & 0o777, 0o444)

    def test_signer_failure_leaves_no_published_disk(self):
        with tempfile.TemporaryDirectory() as directory:
            destination = Path(directory)
            with self.assertRaisesRegex(ValueError, "raw Ed25519 signature"):
                servo.stage(self.medium, self.pin, self.system_digest, destination, lambda _: b"")
            self.assertEqual(list(destination.iterdir()), [])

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
