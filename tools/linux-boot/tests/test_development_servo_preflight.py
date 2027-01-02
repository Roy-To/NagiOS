import hashlib
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from build_development_servo_media import WORKER_NAME, build
from test_prepare import synthetic_static_elf
from build_main_image import SERVO_MEDIA_MARKERS, newc
from development_servo_preflight import SERVO_DESKTOP_MARKERS, plan
from prepare_development_servo_media import BOOT_DESCRIPTOR, BOOT_IMAGE, BOOT_MOUNT, stage


def digest(data):
    return hashlib.sha256(data).hexdigest()


@unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "requires e2fsprogs")
class ServoPreflightTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temporary = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temporary.cleanup)
        cls.root = Path(temporary.name).resolve()
        worker = cls.root / WORKER_NAME
        worker.write_bytes(synthetic_static_elf())
        cls.medium = cls.root / "medium"
        cls.pin = build(worker, digest(worker.read_bytes()), worker.stat().st_size, 4096, cls.medium)
        cls.source = "b" * 40
        cls.bundle = cls.root / "bundle"
        cls.bundle.mkdir()
        for name in ("kernel.bzImage", "system.raw", "data-template.raw"):
            (cls.bundle / name).write_bytes(name.encode())
        cls.entries = [
            ("init", 0o100755, b" ".join((*SERVO_MEDIA_MARKERS, *SERVO_DESKTOP_MARKERS))),
            *stage(cls.medium, cls.pin, digest(b"system.raw"), cls.bundle, lambda _: bytes(64)),
        ]
        (cls.bundle / "initramfs.cpio").write_bytes(newc(cls.entries, {}))
        cls.receipt = {
            **{path.name: digest(path.read_bytes()) for path in cls.bundle.iterdir()},
            "source": cls.source,
            "init": digest(cls.entries[0][2]),
            "servo_receipt_sha256": cls.pin,
        }
        (cls.bundle / "build.json").write_text(json.dumps(cls.receipt))

    def edit_bundle(self):
        work = tempfile.TemporaryDirectory(dir=self.root)
        self.addCleanup(work.cleanup)
        path = Path(work.name) / "bundle"
        shutil.copytree(self.bundle, path)
        return path

    def rewrite_cpio(self, bundle, entries):
        raw = newc(entries, {})
        (bundle / "initramfs.cpio").write_bytes(raw)
        (bundle / "build.json").write_text(json.dumps({
            **self.receipt, "initramfs.cpio": digest(raw), "init": digest(entries[0][2]),
        }))

    def test_plan_keeps_system_and_data_and_attaches_read_only_servo_third(self):
        receipt, argv = plan(self.bundle, self.source, self.medium, self.pin)
        drives = [argv[index + 1] for index, val in enumerate(argv) if val == "-drive"]
        devices = [argv[index + 1] for index, val in enumerate(argv) if val == "-device"]
        self.assertEqual(drives, [
            f"if=none,file={self.bundle / 'system.raw'},format=raw,readonly=on,id=systemdisk",
            "if=none,file=data.raw,format=raw,id=datadisk",
            f"if=none,file={self.bundle / BOOT_IMAGE},format=raw,readonly=on,id=servodisk",
        ])
        self.assertEqual([dev for dev in devices if dev.startswith("virtio-blk-pci,")], [
            "virtio-blk-pci,drive=systemdisk",
            "virtio-blk-pci,drive=datadisk",
            "virtio-blk-pci,drive=servodisk",
        ])
        self.assertEqual(receipt["artifacts"][BOOT_IMAGE], self.receipt[BOOT_IMAGE])
        self.assertIs(receipt["guest_started"], False)

    def test_bundle_receipt_alone_cannot_authorize_a_replacement_disk(self):
        bundle = self.edit_bundle()
        disk = bundle / BOOT_IMAGE
        disk.chmod(0o600)
        with disk.open("r+b") as image:
            image.write(b"changed")
        (bundle / "build.json").write_text(json.dumps({
            **self.receipt, BOOT_IMAGE: digest(disk.read_bytes()),
        }))
        with self.assertRaisesRegex(ValueError, "Servo disk digest"):
            plan(bundle, self.source, self.medium, self.pin)

    def test_descriptor_and_mount_must_match_the_pinned_inputs(self):
        bundle = self.edit_bundle()
        for target in (BOOT_MOUNT, BOOT_DESCRIPTOR, "init"):
            entries = [
                (name, mode, data) if name != target else
                (name, 0o40777, data) if name == BOOT_MOUNT else
                (name, mode, bytes([data[0] ^ 1]) + data[1:])
                for name, mode, data in self.entries
            ]
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "Servo initramfs"):
                self.rewrite_cpio(bundle, entries)
                plan(bundle, self.source, self.medium, self.pin)

    def test_bundle_requires_both_servo_desktop_lifecycle_markers(self):
        bundle = self.edit_bundle()
        for missing in SERVO_DESKTOP_MARKERS:
            desktop = tuple(marker for marker in SERVO_DESKTOP_MARKERS if marker != missing)
            init = b" ".join((*SERVO_MEDIA_MARKERS, *desktop))
            entries = [("init", 0o100755, init), *self.entries[1:]]
            with self.subTest(missing=missing), self.assertRaisesRegex(ValueError, "Servo Desktop"):
                self.rewrite_cpio(bundle, entries)
                plan(bundle, self.source, self.medium, self.pin)

    def test_descriptor_cannot_move_to_another_system_with_rewritten_bundle_hashes(self):
        bundle = self.edit_bundle()
        other = b"another synthetic System"
        (bundle / "system.raw").write_bytes(other)
        (bundle / "build.json").write_text(json.dumps({
            **self.receipt, "system.raw": digest(other),
        }))
        with self.assertRaisesRegex(ValueError, "descriptor differs"):
            plan(bundle, self.source, self.medium, self.pin)

    def test_incompatible_slot_and_invalid_qemu_path_are_rejected(self):
        bundle = self.edit_bundle()
        (bundle / "local-ai-model.raw").write_bytes(b"E-4")
        with self.assertRaisesRegex(ValueError, "separate disk slot"):
            plan(bundle, self.source, self.medium, self.pin)
        with self.assertRaisesRegex(ValueError, "option separators"):
            plan(self.root / "bundle,extra", self.source, self.medium, self.pin)
