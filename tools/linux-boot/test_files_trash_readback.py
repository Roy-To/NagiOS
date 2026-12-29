from dataclasses import replace
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

from files_trash_readback import _read_fixture, compare_files_deletion, read_files_trash
from main_image_data import DataError, read_data_tree
from run_main_image_scenarios import FILES_DELETE_BODIES, debugfs, seed_files_deletion_bodies


class FilesTrashReadbackTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.tree = Path(scratch.name)
        profile = self.tree / "profile-files-v1" / "profile_fixture"
        self.internal = profile / "root" / ".nagi-files"
        self.trash = self.internal / "trash"
        self.rows = []
        for name, stored, rid in (("target", "1-100", 11), ("keep", "2-100", 12)):
            path = self.trash / stored / "nested"
            path.mkdir(parents=True)
            (path / "proof.txt").write_text(name)
            self.rows.append(
                f"{rid:032x}\t100\td\t-\t{name.encode().hex()}\t{stored.encode().hex()}\n"
            )
        self.reservation = profile / "files-root.v2"
        self.reservation.write_text(
            "NAGI-FILES-PROFILE-2\n0000000000000001\nprofile_fixture\nuser:1\n"
            "000000000000000a\n" + "1" * 64 + "\n"
        )
        self.index = self.internal / "trash-index-v1"
        self.index.write_text("".join(self.rows))

    def test_both_entries_are_preserved_until_only_target_is_deleted(self):
        before = _read_fixture(self.tree, b"volume")
        denied = _read_fixture(self.tree, b"volume")
        (self.trash / "1-100/nested/proof.txt").unlink()
        (self.trash / "1-100/nested").rmdir()
        (self.trash / "1-100").rmdir()
        self.index.write_text(self.rows[1])
        deleted = _read_fixture(self.tree, b"volume")

        self.assertTrue(all(compare_files_deletion(before, denied, deleted, "target", "keep").values()))
        foreign = replace(deleted, volume_id=b"other")
        self.assertFalse(any(compare_files_deletion(before, denied, foreign, "target", "keep").values()))
        restored = replace(deleted, root_names=deleted.root_names | {"target"})
        checks = compare_files_deletion(before, denied, restored, "target", "keep")
        self.assertEqual(list(checks.values()), [True, False])

    @unittest.skipUnless(
        all(shutil.which(tool) for tool in ("mke2fs", "e2fsck", "debugfs")),
        "requires ext4 host tools",
    )
    def test_stopped_ext4_readback_keeps_the_input_byte_identical(self):
        with tempfile.TemporaryDirectory() as scratch:
            image = Path(scratch) / "fixture.raw"
            subprocess.run(
                ["mke2fs", "-q", "-F", "-t", "ext4", "-d", str(self.tree), str(image), "8M"],
                check=True, capture_output=True,
            )
            digest = sha256(image.read_bytes()).digest()
            captured = read_files_trash(image)
            self.assertEqual(captured, _read_fixture(self.tree, captured.volume_id))
            self.assertEqual(len(captured.volume_id), 16)
            self.assertEqual(sha256(image.read_bytes()).digest(), digest)

    @unittest.skipUnless(
        all(shutil.which(tool) for tool in ("mke2fs", "e2fsck", "debugfs")),
        "requires ext4 host tools",
    )
    def test_seeds_only_empty_live_folders_on_the_stopped_fixture(self):
        root = self.internal.parent
        for name in FILES_DELETE_BODIES:
            (root / name).mkdir()
        reservation = self.reservation.read_bytes()
        trash_index = self.index.read_bytes()
        with tempfile.TemporaryDirectory() as scratch:
            image = Path(scratch) / "fixture.raw"
            subprocess.run(
                ["mke2fs", "-q", "-F", "-t", "ext4", "-d", str(self.tree), str(image), "8M"],
                check=True, capture_output=True,
            )
            fixture_root = "/" + root.relative_to(self.tree).as_posix()
            owners = {"target": (1101, 1201), "keep": (1102, 1202)}
            for name, (uid, gid) in owners.items():
                folder = f"{fixture_root}/{name}"
                debugfs(image, f"sif {folder} uid {uid}", f"sif {folder} gid {gid}", write=True)
            seed_files_deletion_bodies(image)
            for name, (uid, gid) in owners.items():
                for child in ("nested", "nested/proof.txt"):
                    fields = debugfs(image, f"stat {fixture_root}/{name}/{child}")
                    self.assertRegex(fields, rf"User:\s+{uid}\s+Group:\s+{gid}\b")
            with read_data_tree(image) as (tree, _, fixed):
                self.assertEqual(fixed, [])
                extracted_root = tree / root.relative_to(self.tree)
                for name, body in FILES_DELETE_BODIES.items():
                    witness = extracted_root / name / "nested" / "proof.txt"
                    self.assertEqual(witness.read_bytes(), body)
                    self.assertEqual(witness.stat().st_mode & 0o777, 0o600)
                self.assertEqual((extracted_root.parent / "files-root.v2").read_bytes(), reservation)
                self.assertEqual((extracted_root / ".nagi-files/trash-index-v1").read_bytes(), trash_index)
            digest = sha256(image.read_bytes()).digest()
            with self.assertRaisesRegex(DataError, "two empty directories"):
                seed_files_deletion_bodies(image)
            self.assertEqual(sha256(image.read_bytes()).digest(), digest)

    @unittest.skipUnless(
        all(shutil.which(tool) for tool in ("mke2fs", "e2fsck", "debugfs")),
        "requires ext4 host tools",
    )
    def test_cli_emits_only_checks_and_needs_distinct_captures(self):
        with tempfile.TemporaryDirectory() as scratch:
            images = [Path(scratch) / name for name in ("before.raw", "denied.raw", "deleted.raw")]
            for index, image in enumerate(images):
                if index == 2:
                    shutil.rmtree(self.trash / "1-100")
                    self.index.write_text(self.rows[1])
                subprocess.run(
                    ["mke2fs", "-q", "-F", "-t", "ext4", "-U",
                     "00000000-0000-4000-8000-000000000001",
                     "-d", str(self.tree), str(image), "8M"],
                    check=True, capture_output=True,
                )
            script = Path(__file__).with_name("files_trash_readback.py")
            command = [sys.executable, "-B", str(script), "--target", "target", "--sibling", "keep"]
            passed = subprocess.run(command + images, capture_output=True, text=True)
            self.assertEqual(passed.returncode, 0, passed.stderr)
            self.assertEqual(list(json.loads(passed.stdout).values()), [True, True])
            not_deleted = subprocess.run(
                command + [images[0], images[2], images[1]], capture_output=True, text=True
            )
            self.assertEqual(not_deleted.returncode, 1)
            self.assertEqual(list(json.loads(not_deleted.stdout).values()), [False, False])
            alias = Path(scratch) / "alias.raw"
            alias.hardlink_to(images[0])
            rejected = subprocess.run(command + [images[0], alias, images[2]],
                                      capture_output=True, text=True)
            self.assertEqual(rejected.returncode, 2)
            self.assertEqual(rejected.stdout, "")
            self.assertNotIn(scratch, rejected.stderr)

    def test_reservation_accepts_owner_labels_and_rejects_invalid_principals(self):
        original = self.reservation.read_text()
        for valid in ("user:1", "user:profile.fixture"):
            with self.subTest(valid=valid):
                self.reservation.write_text(original.replace("user:1", valid))
                self.assertEqual(len(_read_fixture(self.tree, b"volume").entries), 2)
        for invalid in ("user:/fixture", "user:bad name", "user:" + "a" * 124, ""):
            with self.subTest(invalid=invalid):
                self.reservation.write_text(original.replace("user:1", invalid))
                with self.assertRaises(DataError):
                    _read_fixture(self.tree, b"volume")

    def test_profile_labels_match_owner_prefix_and_suffix_length(self):
        profile = self.reservation.parent
        original_name = profile.name
        original = self.reservation.read_text()
        for name, accepted in (
            ("profile_" + "a" * 128, True),
            ("fixture", False),
            ("profile_", False),
            ("profile_" + "a" * 129, False),
        ):
            with self.subTest(name=name):
                renamed = profile.with_name(name)
                profile.rename(renamed)
                try:
                    (renamed / self.reservation.name).write_text(
                        original.replace(original_name, name)
                    )
                    if accepted:
                        self.assertEqual(len(_read_fixture(self.tree, b"volume").entries), 2)
                    else:
                        with self.assertRaises(DataError):
                            _read_fixture(self.tree, b"volume")
                finally:
                    renamed.rename(profile)

    def test_index_removal_without_directory_removal_is_rejected(self):
        self.index.write_text(self.rows[1])
        with self.assertRaises(DataError):
            _read_fixture(self.tree, b"volume")

    def test_denial_requires_payload_readback(self):
        before = _read_fixture(self.tree, b"volume")
        (self.trash / "1-100/nested/proof.txt").write_text("different")
        denied = _read_fixture(self.tree, b"volume")
        self.assertFalse(any(compare_files_deletion(before, denied, denied, "target", "keep").values()))


if __name__ == "__main__":
    unittest.main()
