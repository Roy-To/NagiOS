"""Exercise the unsigned Servo medium builder with fixed synthetic inputs."""

import hashlib
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import build_development_servo_media as media
from test_prepare import synthetic_static_elf


class ServoDevelopmentMediumTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.worker = root / "worker"
        self.output = root / "servo-media"
        self.data = synthetic_static_elf()
        self.worker.write_bytes(self.data)
        self.digest = hashlib.sha256(self.data).hexdigest()

    def build(self):
        return media.build(self.worker, self.digest, len(self.data), 4096, self.output)

    def test_rejects_different_bytes_of_the_same_length(self):
        self.worker.write_bytes(b"x" * len(self.data))
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            self.build()
        self.assertFalse(self.output.exists())

    def test_rejects_pinned_workers_that_need_an_unsupported_loader(self):
        pie = bytearray(self.data)
        pie[16:18] = (3).to_bytes(2, "little")
        for data, diagnostic in [
            (pie, "ET_EXEC"),
            (synthetic_static_elf(interp=True), "PT_INTERP"),
            (synthetic_static_elf(dynamic=True), "PT_DYNAMIC"),
            (synthetic_static_elf("aarch64"), "ELF machine"),
        ]:
            with self.subTest(diagnostic=diagnostic):
                self.worker.write_bytes(data)
                output = self.output.with_name(diagnostic.replace(" ", "-"))
                with self.assertRaisesRegex(ValueError, diagnostic):
                    media.build(self.worker, hashlib.sha256(data).hexdigest(),
                                len(data), 4096, output)
                self.assertFalse(output.exists())

    def test_rejects_symlink_input(self):
        original = self.worker.rename(self.worker.with_name("original"))
        self.worker.symlink_to(original)
        with self.assertRaises(OSError):
            self.build()
        self.assertFalse(self.output.exists())

    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "e2fsprogs required")
    def test_round_trips_the_pinned_worker_and_verifies_the_verity_geometry(self):
        digest = self.build()
        raw = (self.output / "readback.json").read_bytes()
        receipt = json.loads(raw)
        self.assertEqual(digest, hashlib.sha256(raw).hexdigest())
        self.assertEqual(receipt["scope"], "unsigned_development_servo_media_candidate")
        self.assertFalse(receipt["signed"])
        self.assertFalse(receipt["mounted"])
        self.assertFalse(receipt["activated"])
        self.assertEqual(receipt["readback"], {
            media.WORKER_NAME: {"sha256": self.digest, "size_bytes": len(self.data)},
        })
        image = self.output / receipt["image"]
        geometry = (image.parent / media.system.METADATA_NAME).read_bytes()
        media.system.verify_image(image, geometry)
        self.assertEqual(receipt["geometry_metadata_sha256"], hashlib.sha256(geometry).hexdigest())
        self.assertEqual(receipt["image_sha256"], hashlib.sha256(image.read_bytes()).hexdigest())

    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "e2fsprogs required")
    def test_preserves_existing_output(self):
        self.output.mkdir()
        previous = self.output / "readback.json"
        previous.write_bytes(b"previous receipt")
        with self.assertRaises(FileExistsError):
            self.build()
        self.assertEqual(previous.read_bytes(), b"previous receipt")
        self.assertEqual(list(self.output.iterdir()), [previous])
