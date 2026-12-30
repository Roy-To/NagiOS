import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from home_search_fixture import DIRECTORY, FILE_BODIES, seed_home_search_files
from main_image_data import DataError, read_data_tree
from run_main_image_scenarios import debugfs


@unittest.skipUnless(
    all(shutil.which(tool) for tool in ("mke2fs", "e2fsck", "debugfs")),
    "requires ext4 host tools",
)
class HomeSearchFixtureTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        self.tree = self.scratch / "tree"
        self.relative_root = Path("profile-files-v1/profile_fixture/root")
        self.files = self.tree / self.relative_root
        self.files.mkdir(parents=True)
        (self.files / DIRECTORY).mkdir()
        (self.files.parent / "files-root.v2").write_bytes(b"fixture reservation")
        self.source = self.scratch / "original.raw"
        self.output = self.scratch / "seeded.raw"

    def image(self):
        subprocess.run(
            ["mke2fs", "-q", "-F", "-t", "ext4", "-d", str(self.tree), str(self.source), "8M"],
            check=True, capture_output=True,
        )
        folder = f"/{self.relative_root}/{DIRECTORY}"
        debugfs(self.source, f"sif {folder} uid 1101", f"sif {folder} gid 1201", write=True)

    def digest(self):
        return hashlib.sha256(self.source.read_bytes()).digest()

    def test_adds_both_witnesses_without_changing_input_or_owner_record(self):
        self.image()
        before = self.digest()
        seed_home_search_files(self.source, self.output)
        self.assertEqual(self.digest(), before)
        self.assertEqual(self.output.stat().st_mode & 0o777, 0o600)
        with read_data_tree(self.output) as (tree, _, repairs):
            self.assertFalse(repairs)
            files = tree / self.relative_root
            for path, body in FILE_BODIES.items():
                witness = files / path
                self.assertEqual(witness.read_bytes(), body)
                self.assertEqual(witness.stat().st_mode & 0o777, 0o600)
                stat = debugfs(self.output, f"stat /{self.relative_root}/{path}")
                self.assertRegex(stat, r"User:\s+1101\s+Group:\s+1201\b")
                attributes = debugfs(self.output, f"ea_list /{self.relative_root}/{path}")
                self.assertNotIn("trusted.nagi.files.identity", attributes)
            self.assertEqual((files.parent / "files-root.v2").read_bytes(), b"fixture reservation")

    def test_rejects_a_nonempty_folder_before_writing_a_seeded_copy(self):
        (self.files / DIRECTORY / "existing.txt").write_bytes(b"preserve")
        self.image()
        before = self.digest()
        with self.assertRaisesRegex(DataError, "empty Files folder"):
            seed_home_search_files(self.source, self.output)
        self.assertEqual(self.digest(), before)
        self.assertFalse(self.output.exists())

    def test_rejects_a_preexisting_preview_file(self):
        preview = next(path for path in FILE_BODIES if "/" not in path)
        (self.files / preview).write_bytes(b"original file")
        self.image()
        before = self.digest()
        with self.assertRaisesRegex(DataError, "preview fixture already exists"):
            seed_home_search_files(self.source, self.output)
        self.assertEqual(self.digest(), before)
        self.assertFalse(self.output.exists())

    def test_a_failed_second_write_leaves_input_and_output_untouched(self):
        self.image()
        before = self.digest()
        writes = []

        def fail_second_write(image, *commands, write=False):
            if write:
                writes.append(commands[0])
                if len(writes) == 2:
                    preview = next(path for path in FILE_BODIES if "/" not in path)
                    contents = debugfs(image, f"cat /{self.relative_root}/{preview}")
                    self.assertIn(FILE_BODIES[preview].decode("ascii"), contents)
                    raise DataError("second fixture write failed")
            return debugfs(image, *commands, write=write)

        with patch("home_search_fixture.debugfs", side_effect=fail_second_write):
            with self.assertRaisesRegex(DataError, "second fixture write failed"):
                seed_home_search_files(self.source, self.output)
        self.assertEqual(len(writes), 2)
        self.assertEqual(self.digest(), before)
        self.assertFalse(self.output.exists())

    def test_rejects_another_profile_root_and_existing_output(self):
        (self.files.parent.parent / "profile_other" / "root").mkdir(parents=True)
        self.image()
        before = self.digest()
        with self.assertRaisesRegex(DataError, "one Files profile"):
            seed_home_search_files(self.source, self.output)
        self.assertEqual(self.digest(), before)
        self.assertFalse(self.output.exists())
        self.output.write_bytes(b"existing output")
        with self.assertRaises(FileExistsError):
            seed_home_search_files(self.source, self.output)
        self.assertEqual(self.output.read_bytes(), b"existing output")
