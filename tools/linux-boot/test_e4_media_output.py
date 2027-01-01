#!/usr/bin/env python3
"""Regression tests for failure cleanup in the E-4 media helpers."""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import tempfile
import unittest
import zipfile
from pathlib import Path
import sys
from unittest import mock

import build_development_ai_media as builder
import extract_development_ai_artifact as extractor


class E4MediaOutputTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory(prefix="e4-media-output-test-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.model = self.root / "model.gguf"
        self.model.write_bytes(b"synthetic model")
        self.model_pin = {
            "sha256": hashlib.sha256(self.model.read_bytes()).hexdigest(),
            "size_bytes": self.model.stat().st_size,
        }
        self.models_lock = self.root / "models.lock"
        self.models_lock.write_text(
            "[models.granite_4_2_3b]\n"
            f'sha256 = "{self.model_pin["sha256"]}"\n'
            f'size_bytes = {self.model_pin["size_bytes"]}\n',
            encoding="utf-8",
        )
        self.archive = self.root / "workers.zip"
        self.archive.write_bytes(b"not the reviewed worker archive")

    def _invoke_builder(self, output: Path) -> None:
        argv = [
            "build_development_ai_media.py",
            str(self.archive),
            str(self.models_lock),
            str(output),
            "--model",
            str(self.model),
        ]
        with mock.patch.object(sys, "argv", argv), contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit) as result:
                builder.main()
        self.assertEqual(result.exception.code, 2)

    def _write_artifact(self) -> tuple[Path, str, str]:
        archive = self.root / "artifact.zip"
        receipt = b'{"synthetic":true}\n'
        entries = {
            "readback.json": receipt,
            "geometry/system-boot-metadata.unsigned.json": b'{"system":{}}\n',
            "geometry/system.raw": b"synthetic image bytes",
        }
        with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_STORED) as package:
            for name, content in entries.items():
                package.writestr(name, content)
        archive_sha = hashlib.sha256(archive.read_bytes()).hexdigest()
        receipt_sha = hashlib.sha256(receipt).hexdigest()
        return archive, archive_sha, receipt_sha

    def test_builder_removes_its_partial_output_after_failure(self) -> None:
        output = self.root / "builder-output"
        with self.assertRaisesRegex(ValueError, "archive differs"):
            builder.build(self.archive, self.model, self.model_pin, output)
        self.assertFalse(output.exists())
        self.assertFalse(output.is_symlink())

    def test_builder_keeps_a_complete_output(self) -> None:
        output = self.root / "complete-builder-output"

        def create_synthetic_image(staging, geometry, _data_blocks, _mke2fs):
            geometry.mkdir()
            image = geometry / builder.system.IMAGE_NAME
            image.write_bytes(b"synthetic image bytes")
            description = {
                "system": {
                    "sha256": hashlib.sha256(image.read_bytes()).hexdigest(),
                    "size_bytes": image.stat().st_size,
                },
                "verity": {"synthetic": True},
            }
            (geometry / builder.system.METADATA_NAME).write_text(json.dumps(description), encoding="utf-8")

        with (
            mock.patch.object(builder, "stage_workers"),
            mock.patch.object(builder.system, "create_image", side_effect=create_synthetic_image),
            mock.patch.object(builder, "readback", return_value={"model.gguf": self.model_pin}),
        ):
            builder.build(self.archive, self.model, self.model_pin, output)

        self.assertTrue((output / "geometry" / builder.system.IMAGE_NAME).is_file())
        self.assertTrue((output / "readback.json").is_file())

    def test_builder_cli_does_not_follow_a_dangling_output_symlink(self) -> None:
        output = self.root / "builder-output-link"
        target = self.root / "missing-target"
        output.symlink_to(target, target_is_directory=True)

        self._invoke_builder(output)

        self.assertTrue(output.is_symlink())
        self.assertFalse(target.exists())

    def test_extractor_removes_partial_destination_after_copy_failure(self) -> None:
        archive, archive_sha, receipt_sha = self._write_artifact()
        destination = self.root / "extract-output"

        def fail_after_partial_copy(source, output, length):
            output.write(source.read(1))
            raise OSError("synthetic copy failure")

        with mock.patch.object(extractor.shutil, "copyfileobj", side_effect=fail_after_partial_copy):
            with self.assertRaisesRegex(OSError, "synthetic copy failure"):
                extractor.extract(archive, destination, archive_sha, receipt_sha)

        self.assertFalse(destination.exists())
        self.assertFalse(destination.is_symlink())

    def test_extractor_keeps_a_complete_destination(self) -> None:
        archive, archive_sha, receipt_sha = self._write_artifact()
        destination = self.root / "complete-output"

        extractor.extract(archive, destination, archive_sha, receipt_sha)

        self.assertEqual((destination / "readback.json").read_bytes(), b'{"synthetic":true}\n')
        self.assertEqual(
            (destination / "geometry" / "system-boot-metadata.unsigned.json").read_bytes(),
            b'{"system":{}}\n',
        )
        self.assertEqual((destination / "geometry" / "system.raw").read_bytes(), b"synthetic image bytes")

    def test_extractor_rejects_a_dangling_destination_symlink(self) -> None:
        archive, archive_sha, receipt_sha = self._write_artifact()
        destination = self.root / "extract-output-link"
        target = self.root / "missing-extract-target"
        destination.symlink_to(target, target_is_directory=True)

        with self.assertRaises(FileExistsError):
            extractor.extract(archive, destination, archive_sha, receipt_sha)

        self.assertTrue(destination.is_symlink())
        self.assertFalse(target.exists())


if __name__ == "__main__":
    unittest.main()
