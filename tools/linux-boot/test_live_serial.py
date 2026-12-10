"""Host regressions for the private QEMU serial reader."""

import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import live_serial


class LiveSerialReadTests(unittest.TestCase):
    def _read_with_interleaved_change(self, serial: Path, change) -> bytes:
        original_read = os.read
        changed = False

        def interleaved_read(fd: int, size: int) -> bytes:
            nonlocal changed
            chunk = original_read(fd, size)
            if chunk and not changed:
                changed = True
                change()
            return chunk

        with patch.object(live_serial.os, "read", side_effect=interleaved_read):
            return live_serial.read_live_serial(serial, 1024)

    def test_live_append_keeps_a_bounded_prefix_and_is_visible_on_next_poll(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            serial = Path(temporary) / "serial.raw.tmp"
            serial.write_bytes(b"kernel started\n")
            os.chmod(serial, 0o600)

            def append() -> None:
                with serial.open("ab") as output:
                    output.write(b"registration waiting\n")

            self.assertEqual(
                self._read_with_interleaved_change(serial, append),
                b"kernel started\n",
            )

            self.assertEqual(live_serial.read_live_serial(serial, 1024), b"kernel started\nregistration waiting\n")

    def test_same_inode_shrink_between_lstat_and_open_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            serial = Path(temporary) / "serial.raw.tmp"
            serial.write_bytes(b"kernel started\n")
            original_open = os.open

            def truncate_before_open(path, flags):
                serial.write_bytes(b"")
                return original_open(path, flags)

            with patch.object(live_serial.os, "open", side_effect=truncate_before_open):
                with self.assertRaisesRegex(live_serial.LiveSerialError, "changed while being read"):
                    live_serial.read_live_serial(serial, 1024)

    def test_repeated_append_does_not_restart_prefix_verification(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            serial = Path(temporary) / "serial.raw.tmp"
            serial.write_bytes(b"boot\n")
            original_read = os.read
            calls = 0

            def read_and_append(fd, size):
                nonlocal calls
                calls += 1
                data = original_read(fd, size)
                with serial.open("ab") as output:
                    output.write(b"+")
                return data

            with patch.object(live_serial.os, "read", side_effect=read_and_append):
                self.assertEqual(live_serial.read_live_serial(serial, 1024), b"boot\n")
            self.assertEqual(calls, 2)
            self.assertEqual(serial.read_bytes(), b"boot\n++")

    def test_serial_truncation_during_read_remains_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            serial = Path(temporary) / "serial.raw.tmp"
            serial.write_bytes(b"kernel started\n")
            os.chmod(serial, 0o600)

            def truncate() -> None:
                with serial.open("wb"):
                    pass

            with self.assertRaisesRegex(live_serial.LiveSerialError, "changed while being read"):
                self._read_with_interleaved_change(serial, truncate)

    def test_serial_path_replacement_during_read_remains_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            serial = root / "serial.raw.tmp"
            replacement = root / "replacement"
            serial.write_bytes(b"kernel started\n")
            replacement.write_bytes(b"replacement data\n")
            os.chmod(serial, 0o600)
            os.chmod(replacement, 0o600)

            def replace() -> None:
                os.replace(replacement, serial)

            with self.assertRaisesRegex(live_serial.LiveSerialError, "changed while being read"):
                self._read_with_interleaved_change(serial, replace)

    def test_serial_permission_change_during_read_remains_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            serial = Path(temporary) / "serial.raw.tmp"
            serial.write_bytes(b"kernel started\n")
            os.chmod(serial, 0o600)

            def change_permissions() -> None:
                os.chmod(serial, 0o400)

            with self.assertRaisesRegex(live_serial.LiveSerialError, "changed while being read"):
                self._read_with_interleaved_change(serial, change_permissions)

    def test_in_place_serial_rewrite_during_read_remains_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            serial = Path(temporary) / "serial.raw.tmp"
            serial.write_bytes(b"kernel started\n")
            os.chmod(serial, 0o600)

            def rewrite() -> None:
                fd = os.open(serial, os.O_WRONLY)
                try:
                    os.pwrite(fd, b"changed", 0)
                finally:
                    os.close(fd)

            with self.assertRaisesRegex(live_serial.LiveSerialError, "changed while being read"):
                self._read_with_interleaved_change(serial, rewrite)

    def test_stable_serial_identity_includes_uid_and_gid(self) -> None:
        metadata = SimpleNamespace(
            st_dev=1,
            st_ino=2,
            st_mode=0o100600,
            st_nlink=1,
            st_uid=100,
            st_gid=200,
        )
        for owner_field in ("st_uid", "st_gid"):
            fields = {
                name: getattr(metadata, name)
                for name in ("st_dev", "st_ino", "st_mode", "st_nlink", "st_uid", "st_gid")
            }
            fields[owner_field] += 1
            changed = SimpleNamespace(**fields)
            with self.subTest(owner_field=owner_field):
                self.assertNotEqual(live_serial._identity_stable(metadata), live_serial._identity_stable(changed))
