#!/usr/bin/env python3
"""Test the runner-local unsigned E-4 medium with small fixed Host inputs."""

import hashlib
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import build_development_ai_media as media


class RunnerMediumTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.archive = self.root / "workers.zip"
        self.model = self.root / "model"
        self.model.write_bytes(b"synthetic model data")
        self.model_pin = media.identity(self.model)
        self.workers = {"engine-x86_64": b"baseline", "engine-x86_64-avx2": b"avx2"}
        self.pins = {
            name: {"sha256": hashlib.sha256(data).hexdigest(), "size_bytes": len(data)}
            for name, data in self.workers.items()
        }

    def write_zip(self, workers):
        with zipfile.ZipFile(self.archive, "w") as archive:
            for name, data in workers.items():
                archive.writestr(name, data)
            for name in ("SHA256SUMS", "pull-request-head.txt", "source-commit.txt"):
                archive.writestr(name, "synthetic archive metadata")
        pin = patch.object(media, "WORKER_CI", {
            **media.WORKER_CI, "archive_sha256": media.identity(self.archive)["sha256"],
        })
        self.addCleanup(pin.stop)
        pin.start()

    def test_wrong_archive_is_rejected(self):
        self.write_zip(self.workers)
        self.archive.write_bytes(b"not the fixed archive")
        with self.assertRaisesRegex(ValueError, "reviewed Ubuntu job"):
            media.stage_workers(self.archive, self.root)

    def test_different_worker_of_the_same_length_is_rejected(self):
        self.write_zip({**self.workers, "engine-x86_64": b"modified"})
        with patch.object(media, "WORKERS", self.pins):
            with self.assertRaisesRegex(ValueError, "differs from the executed ELF"):
                media.stage_workers(self.archive, self.root)

    def test_extra_zip_entry_is_rejected(self):
        self.write_zip({**self.workers, "other": b"extra"})
        with self.assertRaisesRegex(ValueError, "unexpected entries"):
            media.stage_workers(self.archive, self.root)

    def test_wrong_model_is_rejected_before_assembly(self):
        self.model.write_bytes(b"not the pinned model")
        with self.assertRaisesRegex(ValueError, "models.lock"):
            media.build(self.archive, self.model, self.model_pin, self.root / "media")

    def test_cli_reads_model_from_locked_models_table(self):
        lock = self.root / "models.lock"
        lock.write_text(
            f'[models.{media.MODEL_LOCK_KEY}]\n'
            f'sha256 = "{self.model_pin["sha256"]}"\n'
            f'size_bytes = {self.model_pin["size_bytes"]}\n'
        )
        output = self.root / "media"
        with patch.object(sys, "argv", ["builder", str(self.archive), str(lock), str(output),
                                       "--model", str(self.model)]):
            with patch.object(media, "build", return_value="receipt") as build, patch("builtins.print"):
                media.main()
        build.assert_called_once_with(self.archive, self.model, self.model_pin, output.resolve())

    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "e2fsprogs required")
    def test_verity_round_trip_checks_all_three_payloads(self):
        self.write_zip(self.workers)
        output = self.root / "output with spaces"
        with patch.object(media, "WORKERS", self.pins), patch.object(media, "DATA_BLOCKS", 4096):
            digest = media.build(self.archive, self.model, self.model_pin, output.resolve())
        raw = (output / "readback.json").read_bytes()
        receipt = json.loads(raw)
        self.assertEqual(digest, hashlib.sha256(raw).hexdigest())
        self.assertEqual(receipt["readback"], {**self.pins, "model.gguf": self.model_pin})
        self.assertFalse(receipt["signed"])
        self.assertEqual({p.name for p in output.iterdir()}, {"geometry", "readback.json"})
        media.system.verify_image(output / "geometry" / media.system.IMAGE_NAME,
                                  (output / "geometry" / media.system.METADATA_NAME).read_bytes())
        with tempfile.TemporaryDirectory(dir=self.root) as location:
            with self.assertRaisesRegex(ValueError, "readback differs"):
                media.readback(output / "geometry" / media.system.IMAGE_NAME, Path(location),
                               {"engine-x86_64": self.pins["engine-x86_64-avx2"]}, "debugfs")


if __name__ == "__main__":
    unittest.main()
