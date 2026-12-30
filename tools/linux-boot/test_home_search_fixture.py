import hashlib
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from home_search_fixture import (
    DIRECTORY, FILE_BODIES, NOTE_BODY, NOTE_TITLE, SECOND_PROFILE_NOTE_BODY, SECOND_PROFILE_NOTE_TITLE,
    require_profile_note_witnesses, seed_home_search_files,
)
from home_search_receipt import verify_stopped_profile_data
from main_image_data import DataError, PROFILE_NOTES_MAGIC, SNAPSHOT_HEADER, SNAPSHOT_MAGIC, read_data_tree
from run_main_image_scenarios import debugfs
from test_run_main_audit_checks import profile_record


def paragraph(text):
    return b"<!--nagi:block-id=0000000000000002-->\n" + text.encode("ascii") + b"\n"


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
        self.files_reservation = self.files.parent / "files-root.v2"
        self.files_reservation.write_text(
            "NAGI-FILES-PROFILE-2\n0000000000000001\nprofile_fixture\nprincipal_fixture\n"
            "000000000000000a\n" + "1" * 64 + "\n", encoding="ascii")
        self.files_reservation.chmod(0o600)
        self.notes = self.tree / "profile-notes-v1/profile_fixture/objects"
        self.notes.mkdir(parents=True)
        self.note_directories = (self.notes, self.notes.parent, self.notes.parent.parent)
        for directory in self.note_directories:
            directory.chmod(0o700)
        self.index_name = "0123456789abcdef"
        self.reservation = self.notes.parent / "reservation.v1"
        self.reservation.write_text(
            f"NAGI-NOTES-PROFILE-2\n0000000000000001\nprofile_fixture\n"
            f"principal_fixture\n{self.index_name}\n", encoding="ascii")
        self.reservation.chmod(0o600)
        self.marker = self.notes / ".notes-index-initialized-v1"
        self.marker.write_text(self.index_name, encoding="ascii")
        self.save_notes(profile_record(1, 1, NOTE_TITLE, paragraph("draft")),
                        profile_record(1, 2, NOTE_TITLE, paragraph(NOTE_BODY)))
        self.source = self.scratch / "original.raw"
        self.output = self.scratch / "seeded.raw"

    def save_notes(self, *records, directory=None):
        index = PROFILE_NOTES_MAGIC + struct.pack(">I", len(records)) + b"".join(records)
        wrapped = SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, 3, len(index)) + index
        ((self.notes if directory is None else directory) / self.index_name).write_bytes(wrapped)

    def image(self):
        subprocess.run(
            ["mke2fs", "-q", "-F", "-t", "ext4", "-d", str(self.tree), str(self.source), "8M"],
            check=True, capture_output=True,
        )
        folder = f"/{self.relative_root}/{DIRECTORY}"
        commands = [f"sif {folder} uid 1101", f"sif {folder} gid 1201"]
        for protected in (*self.note_directories, self.reservation, self.files_reservation):
            if protected.exists():
                commands.append(f"sif /{protected.relative_to(self.tree)} uid 0")
        debugfs(self.source, *commands, write=True)

    def digest(self):
        return hashlib.sha256(self.source.read_bytes()).digest()

    def test_readback_checks_the_current_note_in_each_distinct_profile(self):
        other = self.notes.parent.parent / "profile_second" / "objects"
        other.mkdir(parents=True)
        other.chmod(0o700)
        other.parent.chmod(0o700)
        reservation = other.parent / "reservation.v1"
        reservation.write_text(
            f"NAGI-NOTES-PROFILE-2\n0000000000000001\nprofile_second\n"
            f"principal_fixture\n{self.index_name}\n", encoding="ascii",
        )
        reservation.chmod(0o600)
        self.note_directories += (other.parent, other, reservation)
        (other / self.marker.name).write_text(self.index_name, encoding="ascii")
        first = profile_record(1, 1, SECOND_PROFILE_NOTE_TITLE, paragraph(SECOND_PROFILE_NOTE_BODY))
        self.save_notes(first, directory=other)
        self.image()
        before = self.digest()
        require_profile_note_witnesses(self.source, "profile_fixture", "profile_second")
        report = {"sha256": before.hex(), "profile_a": "profile_fixture", "profile_b": "profile_second"}
        self.assertEqual(verify_stopped_profile_data(self.source, report), before.hex())
        with self.assertRaisesRegex(ValueError, "digest differs"):
            verify_stopped_profile_data(self.source, {**report, "sha256": "0" * 64})
        with self.assertRaisesRegex(DataError, "distinct Home Search Profiles"):
            verify_stopped_profile_data(self.source, {**report, "profile_b": report["profile_a"]})
        with self.assertRaisesRegex(ValueError, "stopped Profile Data evidence"):
            verify_stopped_profile_data(self.source, {"sha256": before.hex()})
        self.assertEqual(self.digest(), before)

        with self.assertRaisesRegex(DataError, "distinct Home Search Profiles"):
            require_profile_note_witnesses(self.source, "profile_fixture", "profile_fixture")
        with self.assertRaisesRegex(DataError, "missing Files fixture directory"):
            require_profile_note_witnesses(self.source, "profile_second", "profile_fixture")

        reservation_a = self.files_reservation.read_text(encoding="ascii")
        for mismatched in (
            reservation_a.replace("principal_fixture", "principal_different"),
            reservation_a.replace("0000000000000001", "0000000000000002", 1),
        ):
            self.files_reservation.write_text(mismatched, encoding="ascii")
            self.image()
            before = self.digest()
            with self.assertRaisesRegex(DataError, "Files and Notes owner scope differs"):
                require_profile_note_witnesses(self.source, "profile_fixture", "profile_second")
            self.assertEqual(self.digest(), before)
        self.files_reservation.write_text(reservation_a, encoding="ascii")

        self.save_notes(
            first, profile_record(1, 2, SECOND_PROFILE_NOTE_TITLE, paragraph("changed")),
            directory=other,
        )
        self.image()
        before = self.digest()
        with self.assertRaisesRegex(DataError, "one live Notes fixture"):
            verify_stopped_profile_data(self.source, {**report, "sha256": before.hex()})
        self.assertEqual(self.digest(), before)

    def test_positive_index_matches_the_rust_notes_store_writer(self):
        # Real ProfileNotesObjectStore::commit created the two revisions.
        expected = "40367518b8b2baf94b7255ccf61a972dbeed2973892a1a80623c5a3e09e9d45e"
        snapshot = (self.notes / self.index_name).read_bytes()
        self.assertEqual(hashlib.sha256(snapshot[SNAPSHOT_HEADER.size:]).hexdigest(), expected)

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
            self.assertEqual((files.parent / "files-root.v2").read_bytes(),
                             self.files_reservation.read_bytes())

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
        self.save_notes(profile_record(1, 1, NOTE_TITLE, paragraph(NOTE_BODY)),
                        profile_record(1, 2, NOTE_TITLE, paragraph("changed")))
        self.image()
        with self.assertRaisesRegex(DataError, "one live Notes fixture"):
            seed_home_search_files(self.source, self.output)
        self.assertFalse(self.output.exists())

    def test_rejects_duplicate_live_witnesses(self):
        self.save_notes(profile_record(1, 1, NOTE_TITLE, paragraph(NOTE_BODY)),
                        profile_record(2, 1, NOTE_TITLE, paragraph(NOTE_BODY)))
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

    def test_rejects_notes_scope_that_differs_from_the_files_owner(self):
        exact = self.reservation.read_text()
        for original, foreign in (
            ("0000000000000001", "0000000000000002"),
            ("principal_fixture", "principal_other"),
        ):
            with self.subTest(field=original):
                self.reservation.write_text(exact.replace(original, foreign))
                self.image()
                with self.assertRaisesRegex(DataError, "Files and Notes owner scope"):
                    seed_home_search_files(self.source, self.output)
                self.assertFalse(self.output.exists())

    def test_rejects_a_notes_directory_with_public_permissions(self):
        self.notes.chmod(0o755)
        self.image()
        with self.assertRaisesRegex(DataError, "private Notes directory"):
            seed_home_search_files(self.source, self.output)
        self.assertFalse(self.output.exists())

    def test_rejects_a_hard_linked_notes_reservation(self):
        self.image()
        reservation = self.reservation.relative_to(self.tree)
        debugfs(self.source, f"ln /{reservation} /{reservation}.alias",
                f"sif /{reservation} links_count 2", write=True)
        with self.assertRaisesRegex(DataError, "single-link Notes owner reservation"):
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
