#!/usr/bin/env python3
"""Regression tests for failure cleanup in the E-4 media helpers."""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
import shutil
import stat
import tempfile
import unittest
import zipfile
from pathlib import Path
import sys
from types import SimpleNamespace
from unittest import mock

import build_development_ai_media as builder
import extract_development_ai_artifact as extractor
import fresh_output_directory as output_directory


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

    def test_sticky_parent_owned_by_another_uid_is_not_safe_for_cleanup(self) -> None:
        parent = SimpleNamespace(
            st_mode=stat.S_IFDIR | stat.S_ISVTX | 0o777,
            st_uid=1000,
        )
        with (
            mock.patch.object(output_directory.os, "fstat", return_value=parent),
            mock.patch.object(output_directory.os, "geteuid", return_value=2000, create=True),
        ):
            self.assertFalse(output_directory._parent_namespace_is_protected(123))

        with (
            mock.patch.object(output_directory.os, "fstat", return_value=parent),
            mock.patch.object(output_directory.os, "geteuid", return_value=1000, create=True),
        ):
            self.assertTrue(output_directory._parent_namespace_is_protected(123))

    def _invoke_builder(self, output: Path) -> str:
        argv = [
            "build_development_ai_media.py",
            str(self.archive),
            str(self.models_lock),
            str(output),
            "--model",
            str(self.model),
        ]
        stderr = io.StringIO()
        with mock.patch.object(sys, "argv", argv), contextlib.redirect_stderr(stderr):
            with self.assertRaises(SystemExit) as result:
                builder.main()
        self.assertEqual(result.exception.code, 2)
        return stderr.getvalue()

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

    @unittest.skipUnless(
        shutil.rmtree.avoids_symlink_attacks
        and all(function in os.supports_dir_fd for function in (os.open, os.rename, os.stat, os.rmdir)),
        "requires fd-relative tree cleanup",
    )
    def test_failed_output_cleanup_preserves_path_replaced_after_identity_check(self) -> None:
        output = self.root / "replaced-output"
        real_rename = output_directory._rename_entry_noreplace
        swapped = False

        def replace_then_rename(source, target, *, src_dir_fd=None, dst_dir_fd=None):
            nonlocal swapped
            if source == output.name and target.startswith(".nagi-output-cleanup-") and not swapped:
                shutil.rmtree(output)
                output.mkdir()
                (output / "replacement-marker").write_text("keep me", encoding="utf-8")
                swapped = True
            return real_rename(source, target, src_dir_fd=src_dir_fd, dst_dir_fd=dst_dir_fd)

        with mock.patch.object(output_directory, "_rename_entry_noreplace", side_effect=replace_then_rename):
            with self.assertRaisesRegex(RuntimeError, "synthetic operation failure"):
                with builder.fresh_output_directory(output):
                    (output / "owned-output").write_text("temporary", encoding="utf-8")
                    raise RuntimeError("synthetic operation failure")

        self.assertTrue(swapped)
        self.assertEqual((output / "replacement-marker").read_text(encoding="utf-8"), "keep me")
        self.assertFalse((output / "owned-output").exists())

    @unittest.skipUnless(
        output_directory._supports_noreplace_rename(),
        "requires an atomic no-replace rename primitive",
    )
    def test_failed_output_cleanup_does_not_replace_existing_quarantine_entry(self) -> None:
        output = self.root / "collision-output"
        quarantine = self.root / f".nagi-output-cleanup-{'a' * 32}"
        quarantine.mkdir()
        quarantine_inode = quarantine.stat().st_ino

        with mock.patch.object(output_directory.secrets, "token_hex", return_value="a" * 32):
            with self.assertRaisesRegex(RuntimeError, "synthetic operation failure"):
                with builder.fresh_output_directory(output):
                    (output / "partial-marker").write_text("preserve", encoding="utf-8")
                    raise RuntimeError("synthetic operation failure")

        self.assertEqual(quarantine.stat().st_ino, quarantine_inode)
        self.assertEqual(list(quarantine.iterdir()), [])
        self.assertEqual((output / "partial-marker").read_text(encoding="utf-8"), "preserve")

    @unittest.skipUnless(
        output_directory._supports_fd_relative_paths()
        and shutil.rmtree.avoids_symlink_attacks,
        "requires fd-relative tree cleanup",
    )
    def test_failed_cleanup_preserves_partial_output_in_shared_parent(self) -> None:
        output = self.root / "shared-parent-output"
        os.chmod(self.root, 0o777)
        try:
            with self.assertRaisesRegex(RuntimeError, "synthetic operation failure") as raised:
                with builder.fresh_output_directory(output):
                    (output / "partial-marker").write_text("preserve", encoding="utf-8")
                    raise RuntimeError("synthetic operation failure")
        finally:
            os.chmod(self.root, 0o700)

        self.assertTrue(output.is_dir())
        self.assertEqual((output / "partial-marker").read_text(encoding="utf-8"), "preserve")
        self.assertFalse(list(self.root.glob(".nagi-output-cleanup-*")))
        self.assertIn("parent directory is shared", "\n".join(raised.exception.__notes__))

    @unittest.skipUnless(
        output_directory._supports_noreplace_rename()
        and output_directory._supports_fd_relative_paths()
        and shutil.rmtree.avoids_symlink_attacks,
        "requires atomic no-replace rename and fd-relative tree cleanup",
    )
    def test_failed_cleanup_does_not_replace_entry_created_before_restore(self) -> None:
        output = self.root / "restore-collision-output"
        real_rename = output_directory._rename_entry_noreplace
        replacement_inode = None

        def race_restore(source, destination, *, src_dir_fd=None, dst_dir_fd=None):
            nonlocal replacement_inode
            if source.startswith(".nagi-output-cleanup-") and destination == output.name:
                output.mkdir()
                replacement_inode = output.stat().st_ino
            return real_rename(source, destination, src_dir_fd=src_dir_fd, dst_dir_fd=dst_dir_fd)

        def fail_cleanup(_directory_fd):
            raise OSError("synthetic cleanup failure")

        with mock.patch.object(output_directory, "_rename_entry_noreplace", side_effect=race_restore):
            with mock.patch.object(output_directory, "_remove_open_directory_contents", side_effect=fail_cleanup):
                with self.assertRaisesRegex(RuntimeError, "synthetic operation failure"):
                    with builder.fresh_output_directory(output):
                        (output / "partial-marker").write_text("preserve", encoding="utf-8")
                        raise RuntimeError("synthetic operation failure")

        self.assertIsNotNone(replacement_inode)
        self.assertEqual(output.stat().st_ino, replacement_inode)
        quarantines = list(self.root.glob(".nagi-output-cleanup-*"))
        self.assertEqual(len(quarantines), 1)
        self.assertEqual((quarantines[0] / "partial-marker").read_text(encoding="utf-8"), "preserve")

    @unittest.skipUnless(
        shutil.rmtree.avoids_symlink_attacks
        and all(function in os.supports_dir_fd for function in (os.open, os.rename, os.stat, os.rmdir)),
        "requires fd-relative tree cleanup",
    )
    def test_cleanup_is_bound_to_open_directory_after_quarantine(self) -> None:
        output = self.root / "bound-output"
        real_rmtree = shutil.rmtree
        real_rename = os.rename
        replaced = False

        def replace_quarantine_then_rmtree(path, *args, **kwargs):
            nonlocal replaced
            if path == "." and kwargs.get("dir_fd") is not None and not replaced:
                quarantine = next(self.root.glob(".nagi-output-cleanup-*"))
                displaced = self.root / "displaced-original"
                real_rename(quarantine, displaced)
                quarantine.mkdir()
                (quarantine / "replacement-marker").write_text("keep me", encoding="utf-8")
                replaced = True
            return real_rmtree(path, *args, **kwargs)

        with mock.patch.object(shutil, "rmtree", side_effect=replace_quarantine_then_rmtree):
            with self.assertRaisesRegex(RuntimeError, "synthetic operation failure"):
                with builder.fresh_output_directory(output):
                    (output / "owned-output").write_text("temporary", encoding="utf-8")
                    raise RuntimeError("synthetic operation failure")

        self.assertTrue(replaced)
        self.assertEqual((output / "replacement-marker").read_text(encoding="utf-8"), "keep me")
        self.assertFalse((output / "owned-output").exists())

    def test_failed_output_cleanup_preserves_partial_directory_without_fd_support(self) -> None:
        output = self.root / "unsupported-output"

        with mock.patch.object(output_directory, "_supports_fd_relative_paths", return_value=False):
            with self.assertRaisesRegex(RuntimeError, "synthetic operation failure") as raised:
                with builder.fresh_output_directory(output):
                    (output / "partial-marker").write_text("keep for safe recovery", encoding="utf-8")
                    raise RuntimeError("synthetic operation failure")

        self.assertTrue(output.is_dir())
        self.assertEqual(
            (output / "partial-marker").read_text(encoding="utf-8"),
            "keep for safe recovery",
        )
        self.assertFalse(list(self.root.glob(".nagi-output-cleanup-*")))
        self.assertIn("directory identity could not be pinned", "\n".join(raised.exception.__notes__))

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

    def test_builder_cli_reports_when_failed_output_is_preserved(self) -> None:
        output = self.root / "builder-output-private-path"

        with mock.patch.object(output_directory, "_supports_fd_relative_paths", return_value=False):
            message = self._invoke_builder(output)

        self.assertIn("archive differs", message)
        self.assertIn("partial output remains at the requested destination", message)
        self.assertNotIn(str(self.root), message)
        self.assertTrue(output.is_dir())

    def test_extractor_cli_reports_when_failed_output_is_preserved(self) -> None:
        archive, archive_sha, receipt_sha = self._write_artifact()
        destination = self.root / "extract-output-private-path"
        argv = [
            "extract_development_ai_artifact.py",
            str(archive),
            str(destination),
            "--archive-sha256",
            archive_sha,
            "--receipt-sha256",
            receipt_sha,
        ]

        def fail_after_partial_copy(source, output, length):
            output.write(source.read(1))
            raise OSError("synthetic copy failure")

        stderr = io.StringIO()
        with (
            mock.patch.object(output_directory, "_supports_fd_relative_paths", return_value=False),
            mock.patch.object(extractor.shutil, "copyfileobj", side_effect=fail_after_partial_copy),
            mock.patch.object(sys, "argv", argv),
            contextlib.redirect_stderr(stderr),
        ):
            with self.assertRaises(SystemExit) as result:
                extractor.main()

        self.assertEqual(result.exception.code, 2)
        message = stderr.getvalue()
        self.assertIn("synthetic copy failure", message)
        self.assertIn("partial output remains at the requested destination", message)
        self.assertNotIn(str(self.root), message)
        self.assertTrue(destination.is_dir())

    def test_both_clis_report_the_destination_after_cleanup_restore(self) -> None:
        def fail_cleanup(_directory_fd):
            raise OSError("synthetic cleanup failure")

        builder_output = self.root / "builder-restored-output"
        with mock.patch.object(output_directory, "_remove_open_directory_contents", side_effect=fail_cleanup):
            builder_message = self._invoke_builder(builder_output)
        self.assertIn("archive differs", builder_message)
        self.assertIn("partial output remains at the requested destination", builder_message)
        self.assertNotIn(".nagi-output-cleanup-", builder_message)
        self.assertTrue(builder_output.is_dir())

        archive, archive_sha, receipt_sha = self._write_artifact()
        extract_output = self.root / "extract-restored-output"
        argv = [
            "extract_development_ai_artifact.py",
            str(archive),
            str(extract_output),
            "--archive-sha256",
            archive_sha,
            "--receipt-sha256",
            receipt_sha,
        ]

        def fail_after_partial_copy(source, output, length):
            output.write(source.read(1))
            raise OSError("synthetic copy failure")

        stderr = io.StringIO()
        with (
            mock.patch.object(output_directory, "_remove_open_directory_contents", side_effect=fail_cleanup),
            mock.patch.object(extractor.shutil, "copyfileobj", side_effect=fail_after_partial_copy),
            mock.patch.object(sys, "argv", argv),
            contextlib.redirect_stderr(stderr),
        ):
            with self.assertRaises(SystemExit) as result:
                extractor.main()

        extract_message = stderr.getvalue()
        self.assertEqual(result.exception.code, 2)
        self.assertIn("synthetic copy failure", extract_message)
        self.assertIn("partial output remains at the requested destination", extract_message)
        self.assertNotIn(".nagi-output-cleanup-", extract_message)
        self.assertNotIn(str(self.root), extract_message)
        self.assertTrue(extract_output.is_dir())

    def test_output_error_diagnostic_omits_os_path(self) -> None:
        error = PermissionError(13, "permission denied", str(self.root / "private-output"))
        output_directory._record_cleanup_diagnostic(
            error,
            "partial output preserved as .nagi-output-cleanup-0123456789abcdef0123456789abcdef",
        )

        message = output_directory.format_output_error(error)

        self.assertIn("permission denied", message)
        self.assertIn("partial output preserved as .nagi-output-cleanup-", message)
        self.assertNotIn(str(self.root), message)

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
