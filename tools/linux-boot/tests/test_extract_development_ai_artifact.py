"""Synthetic input checks for the E-4 artifact reader."""

import hashlib
import json
from pathlib import Path
import stat
import sys
import tempfile
import unittest
import warnings
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from extract_development_ai_artifact import extract
from pack_development_ai_artifact import pack


class ExtractTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.path = Path(temp.name)
        self.files = [
            ("readback.json", b"receipt"),
            ("geometry/system-boot-metadata.unsigned.json", b"geometry"),
            ("geometry/system.raw", b"model disk"),
        ]

    def check(self, files, *, archive_changed=False, receipt_changed=False):
        archive = self.path / "artifact.zip"
        with zipfile.ZipFile(archive, "w") as bundle:
            for name, payload in files:
                bundle.writestr(name, payload)
        archive_sha = hashlib.sha256(archive.read_bytes()).hexdigest()
        receipt_sha = hashlib.sha256(b"receipt").hexdigest()
        output = self.path / "out"
        extract(archive, output, "0" * 64 if archive_changed else archive_sha,
                "0" * 64 if receipt_changed else receipt_sha)
        return output

    def test_reads_only_reviewed_paths_in_a_new_directory(self):
        output = self.check(self.files)
        self.assertEqual({name: (output / name).read_bytes() for name, _ in self.files}, dict(self.files))
        with self.assertRaises(FileExistsError):
            self.check(self.files)

    def test_rejects_wrong_receipt_or_archive_before_extraction(self):
        with self.assertRaisesRegex(ValueError, "artifact differs"):
            self.check(self.files, archive_changed=True)
        with self.assertRaisesRegex(ValueError, "receipt differs"):
            self.check(self.files, receipt_changed=True)
        self.assertFalse((self.path / "out").exists())

    def test_rejects_unexpected_missing_and_duplicate_names(self):
        with warnings.catch_warnings():
            warnings.simplefilter("ignore", UserWarning)
            for files in (self.files[:-1], self.files + [("../extra", b"extra")],
                          self.files + self.files[:1]):
                with self.assertRaisesRegex(ValueError, "three fixed media"):
                    self.check(files)

    def test_rejects_a_symlink_in_an_expected_slot(self):
        entry = zipfile.ZipInfo(self.files[-1][0])
        entry.create_system = 3
        entry.external_attr = (stat.S_IFLNK | 0o777) << 16
        with self.assertRaisesRegex(ValueError, "file type or length"):
            self.check([*self.files[:-1], (entry, b"other.raw")])

    def test_pack_round_trip_and_same_length_disk_change(self):
        source = self.path / "media"
        (source / "geometry").mkdir(parents=True)
        disk = b"model disk"
        geometry = b"geometry"
        receipt = json.dumps({
            "scope": "unsigned_development_e4_media_candidate",
            "signed": False, "mounted": False, "activated": False,
            "image_sha256": hashlib.sha256(disk).hexdigest(), "image_size_bytes": len(disk),
            "geometry_metadata_sha256": hashlib.sha256(geometry).hexdigest(),
        }).encode()
        (source / "readback.json").write_bytes(receipt)
        (source / "geometry/system-boot-metadata.unsigned.json").write_bytes(geometry)
        disk_path = source / "geometry/system.raw"
        disk_path.write_bytes(disk)
        receipt_sha = hashlib.sha256(receipt).hexdigest()
        artifact = self.path / "local.zip"
        proof = pack(source, artifact, receipt_sha)
        output = self.path / "readback"
        extract(artifact, output, proof["archive_sha256"], receipt_sha)
        self.assertEqual((output / "geometry/system.raw").read_bytes(), disk)
        disk_path.write_bytes(disk[::-1])
        with self.assertRaisesRegex(ValueError, "pinned digest"):
            pack(source, self.path / "invalid.zip", receipt_sha)
        self.assertFalse((self.path / "invalid.zip").exists())
        with self.assertRaises(FileExistsError):
            pack(source, artifact, receipt_sha)


if __name__ == "__main__":
    unittest.main()
