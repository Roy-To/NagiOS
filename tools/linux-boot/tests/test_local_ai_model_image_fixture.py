"""Exercise the synthetic local AI image with actual e2fsprogs tools."""

import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

TOOL = Path(__file__).resolve().parents[1] / "local_ai_model_image_fixture.py"
sys.path.insert(0, str(TOOL.parent))
import local_ai_model_image_fixture as fixture
MKE2FS = os.environ.get("NAGI_FIXTURE_MKE2FS") or shutil.which("mke2fs")
DEBUGFS = os.environ.get("NAGI_FIXTURE_DEBUGFS") or shutil.which("debugfs")


class DescriptorAdmissionTests(unittest.TestCase):
    def test_descriptor_requires_objects_before_allocating_a_staging_directory(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root)
            path = output / fixture.DESCRIPTOR
            for record in ([], {}, {"storage": []}):
                with self.subTest(record=record):
                    raw = fixture.system.encode_metadata(record)
                    path.write_bytes(raw)
                    with patch.object(fixture.tempfile, "TemporaryDirectory") as staging:
                        with self.assertRaisesRegex(ValueError, "descriptor and storage must be objects"):
                            fixture.verify(output, fixture.digest(raw), 1, "unused-debugfs")
                        staging.assert_not_called()


    def test_malformed_storage_sections_fail_before_opening_the_image(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root)
            for storage in ({}, {"system": {}, "verity": []}, {"system": [], "verity": {}}):
                with self.subTest(storage=storage):
                    raw = fixture.system.encode_metadata(fixture.descriptor(1, storage))
                    (output / fixture.DESCRIPTOR).write_bytes(raw)
                    with patch.object(fixture.tempfile, "TemporaryDirectory") as staging:
                        with self.assertRaisesRegex(ValueError, "system and verity must be objects"):
                            fixture.verify(output, fixture.digest(raw), 1, "unused-debugfs")
                        staging.assert_not_called()

    def test_declared_length_must_match_fixed_image_geometry_before_staging(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root)
            blocks = fixture.system.MIN_DATA_BLOCKS
            size = blocks * fixture.system.DATA_BLOCK_SIZE
            storage = {"system": {"size_bytes": size}, "verity": {"num_data_blocks": blocks}}
            raw = fixture.system.encode_metadata(fixture.descriptor(1, storage))
            (output / fixture.DESCRIPTOR).write_bytes(raw)
            with (output / fixture.system.IMAGE_NAME).open("wb") as image:
                image.truncate(size)
            with patch.object(fixture.tempfile, "TemporaryDirectory") as staging:
                with self.assertRaisesRegex(ValueError, "length does not match"):
                    fixture.verify(output, fixture.digest(raw), 1, "unused-debugfs")
                staging.assert_not_called()

    def test_missing_or_wrong_length_image_does_not_create_staging(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root)
            image = output / fixture.system.IMAGE_NAME
            system = fixture.system
            blocks = system.MIN_DATA_BLOCKS
            size = (
                blocks * system.DATA_BLOCK_SIZE
                + system._expected_tree_blocks(blocks) * system.HASH_BLOCK_SIZE
            )
            storage = {
                "system": {"size_bytes": size},
                "verity": {"num_data_blocks": blocks},
            }
            raw = fixture.system.encode_metadata(fixture.descriptor(1, storage))
            (output / fixture.DESCRIPTOR).write_bytes(raw)
            with patch.object(fixture.tempfile, "TemporaryDirectory") as staging:
                with self.assertRaises(FileNotFoundError):
                    fixture.verify(output, fixture.digest(raw), 1, "unused-debugfs")
                image.write_bytes(b"short")
                with self.assertRaisesRegex(ValueError, "expected size"):
                    fixture.verify(output, fixture.digest(raw), 1, "unused-debugfs")
                staging.assert_not_called()


class ReadbackStagingTests(unittest.TestCase):
    def test_payload_reader_is_reaped_when_it_exceeds_the_deadline(self):
        command = [sys.executable, "-c", "import time; time.sleep(30)"]
        children = []
        popen = subprocess.Popen

        def record_child(*args, **kwargs):
            child = popen(*args, **kwargs)
            children.append(child)
            return child

        with (
            patch.object(fixture, "DEBUGFS_READBACK_SECONDS", 0.2),
            patch.object(subprocess, "Popen", side_effect=record_child),
        ):
            with self.assertRaises(subprocess.TimeoutExpired):
                fixture.readback_payload(command, b"model", "model.gguf")
        self.assertEqual([child.poll() for child in children], [-signal.SIGKILL])

    def test_exact_payload_with_closed_stdout_still_requires_child_exit(self):
        command = [
            sys.executable, "-c",
            "import os, time; os.write(1, b'model'); os.close(1); time.sleep(30)",
        ]
        wait = subprocess.Popen.wait
        with (
            patch.object(fixture, "DEBUGFS_READBACK_SECONDS", 1),
            patch.object(subprocess.Popen, "wait", autospec=True, side_effect=wait) as waits,
        ):
            with self.assertRaises(subprocess.TimeoutExpired):
                fixture.readback_payload(command, b"model", "model.gguf")
        timed_waits = [
            call for call in waits.call_args_list if call.kwargs.get("timeout") is not None
        ]
        self.assertEqual(len(timed_waits), 1)
        self.assertEqual(timed_waits[0].args[0].poll(), -signal.SIGKILL)

    def test_payload_readback_requires_exact_bytes_and_a_successful_exit(self):
        def command(tail, status):
            return [
                sys.executable, "-c",
                f"import os; os.write(1, b'mo'); os.write(1, {tail!r}); raise SystemExit({status})",
            ]

        fixture.readback_payload(command(b"del", 0), b"model", "model.gguf")
        with self.assertRaisesRegex(ValueError, "synthetic payload mismatch: model.gguf"):
            fixture.readback_payload(command(b"delx", 0), b"model", "model.gguf")
        with self.assertRaises(subprocess.CalledProcessError) as error:
            fixture.readback_payload(command(b"del", 4), b"model", "model.gguf")
        self.assertEqual(error.exception.returncode, 4)

    def test_image_staging_is_chunked_and_requires_exactly_the_expected_bytes(self):
        class RecordingSource(io.BytesIO):
            def __init__(self, data):
                super().__init__(data)
                self.requests = []

            def read(self, size=-1):
                self.requests.append(size)
                return super().read(size)

        chunk = fixture.READBACK_CHUNK_BYTES
        contents = b"a" * chunk + b"tail"
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            source = RecordingSource(contents)
            staged = root / "valid"
            fixture.stage_image(source, staged, len(contents))
            self.assertEqual(source.requests, [chunk, 4, 1])
            self.assertEqual(staged.read_bytes(), contents)
            self.assertEqual(staged.stat().st_mode & 0o777, 0o400)
            for name, data in (("short", contents[:-1]), ("long", contents + b"x")):
                with self.subTest(name=name):
                    with self.assertRaisesRegex(ValueError, "length changed during staging"):
                        fixture.stage_image(RecordingSource(data), root / name, len(contents))


@unittest.skipUnless(MKE2FS and DEBUGFS, "e2fsprogs tools are required")
class LocalAiImageTests(unittest.TestCase):
    def run_tool(self, *args):
        return subprocess.run([sys.executable, "-B", str(TOOL), *args],
                              text=True, capture_output=True)

    def test_pinned_image_and_generation_survive_reopen_but_mutation_is_rejected(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / "new"
            result = self.run_tool("create", str(output), "--generation", "7",
                                   "--mke2fs", MKE2FS)
            self.assertEqual(result.returncode, 0, result.stderr)
            descriptor = output / "model-image.fixture.json"
            pin = hashlib.sha256(descriptor.read_bytes()).hexdigest()

            def verify(expected_pin, generation):
                return self.run_tool("verify", str(output), "--descriptor-sha256", expected_pin,
                                     "--generation", generation, "--debugfs", DEBUGFS)

            result = verify(pin, "7")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertNotEqual(verify(pin, "8").returncode, 0)
            self.assertNotEqual(verify("0" * 64, "7").returncode, 0)
            image = output / "system.raw"
            image.chmod(0o600)
            with image.open("r+b") as stream:
                stream.seek(1024)
                original = stream.read(1)
                stream.seek(1024)
                stream.write(bytes([original[0] ^ 1]))
            self.assertNotEqual(verify(pin, "7").returncode, 0)

    def test_descriptor_is_read_only_as_a_regular_fixture_file(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / "image"
            pin = fixture.create(output, 7, MKE2FS)
            descriptor = output / fixture.DESCRIPTOR
            raw_descriptor = descriptor.read_bytes()
            descriptor.rename(output / "descriptor.saved")
            descriptor.symlink_to("descriptor.saved")
            with self.assertRaises((OSError, ValueError)):
                fixture.verify(output, pin, 7, DEBUGFS)
            self.assertEqual((output / "descriptor.saved").read_bytes(), raw_descriptor)

    def test_integrity_check_and_payload_readback_use_the_same_private_snapshot(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / "created"
            pin = fixture.create(output, 7, MKE2FS)
            actual_verify = fixture.system.verify_image
            actual_popen = subprocess.Popen
            actual_open = Path.open
            observed = []

            def verify(image, metadata):
                self.assertNotEqual(image.parent, output)
                self.assertEqual(image.stat().st_mode & 0o777, 0o400)
                observed.append(image)
                return actual_verify(image, metadata)

            def readback(args, **kwargs):
                self.assertEqual(Path(args[-1]), observed[0])
                self.assertEqual(list(observed[0].parent.iterdir()), observed)
                self.assertTrue(args[2].startswith("cat /"))
                return actual_popen(args, **kwargs)

            def reject_extracted_payload(path, *args, **kwargs):
                if observed and path.parent == observed[0].parent:
                    self.assertNotIn(path.name, fixture.PAYLOADS)
                return actual_open(path, *args, **kwargs)

            with (
                patch.object(Path, "open", reject_extracted_payload),
                patch.object(fixture.system, "verify_image", side_effect=verify),
                patch.object(fixture.subprocess, "Popen", side_effect=readback),
            ):
                fixture.verify(output, pin, 7, DEBUGFS)
            self.assertEqual(len(observed), 1)
            self.assertFalse(observed[0].exists())
            self.assertTrue((output / fixture.system.IMAGE_NAME).is_file())

    def test_verified_profile_requires_every_avx2_and_os_feature(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / "profiles"
            pin = fixture.create(output, 11, MKE2FS)
            required = fixture.PROFILES["avx2"]["features"]
            all_features = [arg for feature in required for arg in ("--cpu-feature", feature)]
            arguments = ("select-runtime", str(output), "--descriptor-sha256", pin,
                         "--generation", "11", "--debugfs", DEBUGFS)
            selected = self.run_tool(*arguments, *all_features)
            self.assertEqual(selected.returncode, 0, selected.stderr)
            record = json.loads(selected.stdout)
            self.assertEqual(record["generation"], 11)
            self.assertEqual(record["descriptor_sha256"], pin)
            self.assertEqual(record["profile"], "avx2")
            self.assertEqual(record["engine_sha256"], fixture.digest(fixture.PAYLOADS["engine-x86_64-avx2"]))
            verified = fixture.verify(output, pin, 11, DEBUGFS)
            for feature in required:
                with self.subTest(missing=feature):
                    features = set(required) - {feature}
                    fallback = verified.select_runtime(features)
                    self.assertEqual(fallback["profile"], "baseline")
                    self.assertEqual(fallback["engine_sha256"], fixture.digest(fixture.PAYLOADS["engine-x86_64"]))
                    self.assertEqual(fallback["model_sha256"], record["model_sha256"])

    def test_old_generation_remains_selectable_until_the_new_pair_is_complete(self):
        with tempfile.TemporaryDirectory() as root:
            old = Path(root) / "old"
            staged = Path(root) / "staged"
            old_pin = fixture.create(old, 12, MKE2FS)
            new_pin = fixture.create(staged, 13, MKE2FS)
            old_descriptor = (old / fixture.DESCRIPTOR).read_bytes()
            old_image_pin = fixture.digest((old / fixture.system.IMAGE_NAME).read_bytes())
            incomplete = staged / "staged.img"
            (staged / fixture.system.IMAGE_NAME).rename(incomplete)

            def select(path, pin, generation):
                return self.run_tool("select-runtime", str(path), "--descriptor-sha256", pin,
                                     "--generation", str(generation), "--debugfs", DEBUGFS)

            pending = select(staged, new_pin, 13)
            self.assertNotEqual(pending.returncode, 0)
            self.assertEqual(pending.stdout, "")
            before = select(old, old_pin, 12)
            self.assertEqual(before.returncode, 0, before.stderr)
            old_selection = json.loads(before.stdout)
            self.assertEqual(old_selection["generation"], 12)
            self.assertEqual(old_selection["profile"], "baseline")

            incomplete.rename(staged / fixture.system.IMAGE_NAME)
            promoted = select(staged, new_pin, 13)
            self.assertEqual(promoted.returncode, 0, promoted.stderr)
            new_selection = json.loads(promoted.stdout)
            self.assertEqual(new_selection["descriptor_sha256"], new_pin)
            self.assertEqual(new_selection["generation"], 13)
            wrong_pin = select(staged, old_pin, 13)
            self.assertNotEqual(wrong_pin.returncode, 0)
            self.assertEqual(wrong_pin.stdout, "")
            self.assertEqual((old / fixture.DESCRIPTOR).read_bytes(), old_descriptor)
            self.assertEqual(fixture.digest((old / fixture.system.IMAGE_NAME).read_bytes()), old_image_pin)

    def test_invalid_generation_cannot_create_or_select_a_fixture(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / "invalid"
            for generation in (True, 0, -1, 1.0, 1 << 64):
                with self.subTest(generation=generation):
                    with self.assertRaisesRegex(ValueError, "nonzero unsigned"):
                        fixture.create(output, generation, MKE2FS)
                    self.assertFalse(output.exists())
                    with self.assertRaisesRegex(ValueError, "nonzero unsigned"):
                        fixture.verify(output, "0" * 64, generation, DEBUGFS)

    def test_baseline_is_not_selected_from_an_image_missing_the_optimized_artifact(self):
        with tempfile.TemporaryDirectory() as root:
            staging = Path(root) / "sources"
            staging.mkdir()
            for name in ("model.gguf", "engine-x86_64"):
                (staging / name).write_bytes(fixture.PAYLOADS[name])
            output = Path(root) / "incomplete"
            fixture.system.create_image(staging, output, fixture.system.MIN_DATA_BLOCKS, MKE2FS)
            storage = json.loads((output / fixture.system.METADATA_NAME).read_bytes())
            descriptor = fixture.system.encode_metadata(fixture.descriptor(3, storage))
            (output / fixture.DESCRIPTOR).write_bytes(descriptor)

            result = self.run_tool(
                "select-runtime", str(output),
                "--descriptor-sha256", fixture.digest(descriptor),
                "--generation", "3", "--debugfs", DEBUGFS,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, "")

    def test_descriptor_failure_leaves_the_output_available_for_retry(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / "new"
            sibling = Path(root) / "keep"
            sibling.write_bytes(b"keep")
            with patch.object(fixture, "read_descriptor", side_effect=OSError("fixture read failed")):
                with self.assertRaisesRegex(OSError, "fixture read failed"):
                    fixture.create(output, 7, MKE2FS)
            self.assertFalse(output.exists())
            self.assertEqual(sibling.read_bytes(), b"keep")
            pin = fixture.create(output, 7, MKE2FS)
            self.assertEqual(fixture.verify(output, pin, 7, DEBUGFS).generation, 7)

    def test_descriptor_sync_failure_does_not_publish_a_generation(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / "new"
            actual_fsync = os.fsync

            def fail_descriptor(fd):
                path = output / fixture.DESCRIPTOR
                if path.exists() and os.path.samestat(os.fstat(fd), path.stat()):
                    raise OSError("fixture descriptor sync failed")
                return actual_fsync(fd)

            with patch.object(fixture.os, "fsync", side_effect=fail_descriptor):
                with self.assertRaisesRegex(OSError, "fixture descriptor sync failed"):
                    fixture.create(output, 7, MKE2FS)
            self.assertFalse(output.exists())

    def test_parent_sync_failure_does_not_publish_a_generation(self):
        with tempfile.TemporaryDirectory() as root:
            parent = Path(root)
            output = parent / "new"
            actual_fsync = os.fsync
            synced_directories = []

            def fail_parent(fd):
                metadata = os.fstat(fd)
                if os.path.samestat(metadata, output.stat()):
                    synced_directories.append(output)
                if os.path.samestat(metadata, parent.stat()):
                    synced_directories.append(parent)
                    raise OSError("fixture parent sync failed")
                return actual_fsync(fd)

            with patch.object(fixture.os, "fsync", side_effect=fail_parent):
                with self.assertRaisesRegex(OSError, "fixture parent sync failed"):
                    fixture.create(output, 7, MKE2FS)
            self.assertEqual(synced_directories, [output, parent])
            self.assertFalse(output.exists())

    def test_duplicate_create_preserves_existing_image_and_pin(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / "active"
            pin = fixture.create(output, 7, MKE2FS)
            recorded = {
                child.name: fixture.digest(child.read_bytes()) for child in output.iterdir()
            }

            duplicate = self.run_tool("create", str(output), "--generation", "8",
                                      "--mke2fs", MKE2FS)

            self.assertNotEqual(duplicate.returncode, 0)
            self.assertEqual(duplicate.stdout, "")
            self.assertEqual(
                {child.name: fixture.digest(child.read_bytes()) for child in output.iterdir()},
                recorded,
            )
            self.assertEqual(fixture.verify(output, pin, 7, DEBUGFS).generation, 7)

    def test_selection_rejects_a_complete_image_from_a_different_generation(self):
        with tempfile.TemporaryDirectory() as root:
            old = Path(root) / "active"
            staged = Path(root) / "staged"
            old_pin = fixture.create(old, 7, MKE2FS)
            new_pin = fixture.create(staged, 8, MKE2FS)
            mixed = Path(root) / "mixed"
            mixed.mkdir()
            shutil.copyfile(staged / fixture.DESCRIPTOR, mixed / fixture.DESCRIPTOR)
            shutil.copyfile(old / fixture.system.IMAGE_NAME, mixed / fixture.system.IMAGE_NAME)
            result = self.run_tool(
                "select-runtime", str(mixed), "--descriptor-sha256", new_pin,
                "--generation", "8", "--debugfs", DEBUGFS,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, "")
            self.assertEqual(fixture.verify(old, old_pin, 7, DEBUGFS).generation, 7)
            self.assertEqual(fixture.verify(staged, new_pin, 8, DEBUGFS).generation, 8)

    def test_verity_valid_image_with_wrong_engine_cannot_return_a_profile(self):
        with tempfile.TemporaryDirectory() as root:
            staging = Path(root) / "sources"
            staging.mkdir()
            optimized = fixture.PROFILES["avx2"]["path"]
            for name, payload in fixture.PAYLOADS.items():
                if name == optimized:
                    payload = bytes([payload[0] ^ 1]) + payload[1:]
                (staging / name).write_bytes(payload)
            output = Path(root) / "wrong-engine"
            fixture.system.create_image(staging, output, fixture.system.MIN_DATA_BLOCKS, MKE2FS)
            metadata = (output / fixture.system.METADATA_NAME).read_bytes()
            fixture.system.verify_image(output / fixture.system.IMAGE_NAME, metadata)
            raw = fixture.system.encode_metadata(fixture.descriptor(3, json.loads(metadata)))
            (output / fixture.DESCRIPTOR).write_bytes(raw)

            result = self.run_tool(
                "select-runtime", str(output), "--descriptor-sha256", fixture.digest(raw),
                "--generation", "3", "--debugfs", DEBUGFS,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, "")
            self.assertIn(f"synthetic payload mismatch: {optimized}", result.stderr)

    def test_missing_image_rejects_fixture_without_creating_output(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / "missing"
            result = self.run_tool("verify", str(output), "--descriptor-sha256", "0" * 64,
                                   "--generation", "1", "--debugfs", DEBUGFS)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
