#!/usr/bin/env python3
"""Host regression for stable System bytes from equivalent staged inputs."""

import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time
import unittest

import release_system_image as system


BLOCKS = 4096
FIXED_TIME = 1_700_000_000
FILESYSTEM_UUID = "b31f0417-8624-4768-a80d-c9d555bc060a"
HASH_SEED = "c11970ee-60e2-4a06-81fb-eb50572333c9"
VERITY_SALT = bytes(range(32))
ENTRIES = ("bin/entry", "etc/receipt", "usr/share/one", "usr/share/two")


def digest(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


class SystemImageReproducibilityTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mke2fs = shutil.which("mke2fs")
        cls.debugfs = shutil.which("debugfs")
        cls.e2fsck = shutil.which("e2fsck")
        if not all((cls.mke2fs, cls.debugfs, cls.e2fsck)):
            raise unittest.SkipTest("e2fsprogs mke2fs, debugfs, and e2fsck are required")
        cls.environment = dict(
            os.environ,
            E2FSPROGS_FAKE_TIME=str(FIXED_TIME),
            LC_ALL="C",
        )

    def run_tool(self, *args):
        result = subprocess.run(
            args,
            check=True,
            env=self.environment,
            capture_output=True,
            text=True,
        )
        return result.stdout

    def make_stage(self, path: Path, order, changed_mode: bool) -> Path:
        path.mkdir()
        for name in order:
            entry = path / name
            entry.parent.mkdir(parents=True, exist_ok=True)
            entry.write_text(f"fixture {name}\n", encoding="utf-8")
            entry.chmod(0o755 if name == "bin/entry" else 0o644)
        os.link(path / "usr/share/one", path / "usr/share/alias")
        (path / "bin/active").symlink_to("entry")
        if changed_mode:
            (path / "etc/receipt").chmod(0o600)
        for entry in (*path.rglob("*"), path):
            os.utime(entry, (FIXED_TIME, FIXED_TIME), follow_symlinks=False)
        return path

    def stat(self, image: Path, name: str) -> str:
        return self.run_tool(self.debugfs, "-R", f"stat /{name}", str(image))

    def record_case(self, output: Path, staging: Path, changed_mode: bool) -> dict:
        image = output / "stage.ext4"
        with image.open("wb") as stream:
            stream.truncate(BLOCKS * system.DATA_BLOCK_SIZE)
        self.run_tool(
            self.mke2fs,
            "-q",
            "-t",
            "ext4",
            "-b",
            "4096",
            "-m",
            "0",
            "-U",
            FILESYSTEM_UUID,
            "-E",
            f"lazy_itable_init=0,lazy_journal_init=0,hash_seed={HASH_SEED}",
            "-d",
            str(staging),
            str(image),
            str(BLOCKS),
        )
        before_normalization = digest(image)

        inode_pattern = re.compile(r"Inode:\s+([0-9]+)")
        paths = sorted(path.relative_to(staging).as_posix() for path in staging.rglob("*"))
        inodes = set()
        for name in paths:
            match = inode_pattern.search(self.stat(image, name))
            self.assertIsNotNone(match, name)
            inodes.add(int(match[1]))

        commands = output / "normalize-ctime.debugfs"
        commands.write_text(
            "".join(
                f"set_inode_field <{inode}> ctime @{FIXED_TIME}\n"
                for inode in sorted(inodes)
            ),
            encoding="utf-8",
        )
        self.run_tool(self.debugfs, "-w", "-f", str(commands), str(image))
        self.run_tool(self.e2fsck, "-fn", str(image))

        alias_inode = inode_pattern.search(self.stat(image, "usr/share/alias"))
        target_inode = inode_pattern.search(self.stat(image, "usr/share/one"))
        self.assertIsNotNone(alias_inode)
        self.assertIsNotNone(target_inode)
        self.assertEqual(alias_inode[1], target_inode[1])
        self.assertIn('Fast link dest: "entry"', self.stat(image, "bin/active"))
        self.assertIn("Mode:  0755", self.stat(image, "bin/entry"))
        self.assertEqual(
            self.run_tool(self.debugfs, "-R", "cat /etc/receipt", str(image)),
            "fixture etc/receipt\n",
        )
        receipt_mode = "0600" if changed_mode else "0644"
        self.assertIn(f"Mode:  {receipt_mode}", self.stat(image, "etc/receipt"))

        raw = output / "system.raw"
        shutil.copyfile(image, raw)
        with raw.open("r+b") as stream:
            metadata = system.encode_metadata(
                system.describe_image(stream, BLOCKS, VERITY_SALT, generate=True)
            )
        system.verify_image(raw, metadata)
        return {
            "before": before_normalization,
            "ext4": digest(image),
            "raw": digest(raw),
            "metadata": hashlib.sha256(metadata).hexdigest(),
        }

    def test_creation_order_is_normalized_but_mode_changes_remain_visible(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            scenarios = (
                ("forward", ENTRIES, False),
                ("reverse", tuple(reversed(ENTRIES)), False),
                ("changed-mode", ENTRIES, True),
            )
            records = {}
            for name, order, changed_mode in scenarios:
                output = root / name
                output.mkdir()
                staging = self.make_stage(root / f"stage-{name}", order, changed_mode)
                records[name] = self.record_case(output, staging, changed_mode)
                time.sleep(1.1)

            self.assertNotEqual(records["forward"]["before"], records["reverse"]["before"])
            for field in ("ext4", "raw", "metadata"):
                with self.subTest(field=field):
                    self.assertEqual(records["forward"][field], records["reverse"][field])
                    self.assertNotEqual(records["forward"][field], records["changed-mode"][field])


if __name__ == "__main__":
    unittest.main()
