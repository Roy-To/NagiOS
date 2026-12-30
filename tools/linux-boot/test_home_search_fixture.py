import hashlib
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from home_search_fixture import DIRECTORY, FILE_BODIES, NOTE_BODY, NOTE_TITLE, seed_home_search_files
from main_image_data import DataError, PROFILE_NOTES_MAGIC, SNAPSHOT_HEADER, SNAPSHOT_MAGIC, read_data_tree
from run_main_image_scenarios import debugfs
from test_run_main_audit_checks import profile_record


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
        self.notes = self.tree / "profile-notes-v1/profile_fixture/objects"
        self.notes.mkdir(parents=True)
        self.index_name = "0123456789abcdef"
        self.reservation = self.notes.parent / "reservation.v1"
        self.reservation.write_text(
            f"NAGI-NOTES-PROFILE-2\n0000000000000001\nprofile_fixture\n"
            f"principal_fixture\n{self.index_name}\n", encoding="ascii")
        self.reservation.chmod(0o600)
        self.marker = self.notes / ".notes-index-initialized-v1"
        self.marker.write_text(self.index_name, encoding="ascii")
        self.save_notes(profile_record(1, 1, NOTE_TITLE, b"draft"),
                        profile_record(1, 2, NOTE_TITLE, NOTE_BODY.encode()))
        self.source = self.scratch / "original.raw"
        self.output = self.scratch / "seeded.raw"

    def save_notes(self, *records):
        index = PROFILE_NOTES_MAGIC + struct.pack(">I", len(records)) + b"".join(records)
        wrapped = SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, 3, len(index)) + index
        (self.notes / self.index_name).write_bytes(wrapped)

    def image(self):
        subprocess.run(
            ["mke2fs", "-q", "-F", "-t", "ext4", "-d", str(self.tree), str(self.source), "8M"],
            check=True, capture_output=True,
        )
        folder = f"/{self.relative_root}/{DIRECTORY}"
        commands = [f"sif {folder} uid 1101", f"sif {folder} gid 1201"]
        if self.reservation.exists():
            reservation = self.reservation.relative_to(self.tree)
            commands.append(f"sif /{reservation} uid 0")
        debugfs(self.source, *commands, write=True)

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
            for note_file in (*self.notes.iterdir(), self.reservation):
                self.assertEqual(
                    (tree / note_file.relative_to(self.tree)).read_bytes(), note_file.read_bytes())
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

    def test_rejects_note_found_only_in_an_older_revision(self):
        self.save_notes(profile_record(1, 1, NOTE_TITLE, NOTE_BODY.encode()),
                        profile_record(1, 2, NOTE_TITLE, b"changed"))
        self.image()
        with self.assertRaisesRegex(DataError, "one live Notes fixture"):
            seed_home_search_files(self.source, self.output)
        self.assertFalse(self.output.exists())

    def test_rejects_duplicate_live_witnesses(self):
        self.save_notes(profile_record(1, 1, NOTE_TITLE, NOTE_BODY.encode()),
                        profile_record(2, 1, NOTE_TITLE, NOTE_BODY.encode()))
        self.image()
        with self.assertRaisesRegex(DataError, "one live Notes fixture"):
            seed_home_search_files(self.source, self.output)
        self.assertFalse(self.output.exists())

    def test_rejects_the_witness_on_a_different_profile(self):
        self.notes.parent.rename(self.notes.parent.with_name("profile_other"))
        self.image()
        before = self.digest()
        with self.assertRaisesRegex(DataError, "same-profile Notes"):
            seed_home_search_files(self.source, self.output)
        self.assertEqual(self.digest(), before)
        self.assertFalse(self.output.exists())

    def test_rejects_a_snapshot_the_current_store_does_not_point_to(self):
        self.marker.write_text("0123456789abcdee", encoding="ascii")
        self.image()
        with self.assertRaisesRegex(DataError, "same-profile Notes"):
            seed_home_search_files(self.source, self.output)
        self.assertFalse(self.output.exists())

    def test_rejects_mismatched_reservation_profile_even_when_the_note_is_present(self):
        reservation = self.reservation.read_text()
        self.reservation.write_text(reservation.replace("profile_fixture", "profile_other"))
        self.image()
        with self.assertRaisesRegex(DataError, "same-profile Notes owner reservation"):
            seed_home_search_files(self.source, self.output)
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
