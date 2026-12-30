"""Host tests for E-4 preflight and its own development QEMU inputs."""

import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import development_local_ai_run as local_ai
from build_main_image import newc
from development_local_ai_bundle import CPIO_DESCRIPTOR, CPIO_MOUNT, DOMAIN, IMAGE_NAME
from main_image_evidence import BUNDLE_FILES
from run_main_image_flow import qemu_argv


class LocalAiRunTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.bundle = Path(temp.name)
        self.source = "1" * 40
        self.receipt_sha = "2" * 64
        self.media = b"model media"
        self.media_sha = hashlib.sha256(self.media).hexdigest()
        self.model = {"sha256": "3" * 64, "size_bytes": 100}
        for filename in ("kernel.bzImage", "system.raw", "data-template.raw"):
            (self.bundle / filename).write_bytes(filename.encode())
        self.system_sha = hashlib.sha256((self.bundle / "system.raw").read_bytes()).hexdigest()
        self.descriptor = {
            "generation": 1,
            "image": {"sha256": self.media_sha, "size_bytes": len(self.media)},
            "system_image_sha256": self.system_sha,
            "model": {"id": "granite_4_2_3b", "file": self.model},
            "workers": {"baseline": {"sha256": "5" * 64}, "avx2": {"sha256": "6" * 64}},
        }
        self.manifest = {
            IMAGE_NAME: self.media_sha,
            "local_ai_receipt_sha256": self.receipt_sha,
        }
        (self.bundle / IMAGE_NAME).write_bytes(self.media)
        self.write_cpio(self.descriptor)

    def write_cpio(self, descriptor):
        payload = json.dumps(descriptor).encode()
        (self.bundle / "initramfs.cpio").write_bytes(newc([
            ("init", 0o100755, b"init"),
            (CPIO_MOUNT, 0o40755, b""),
            (CPIO_DESCRIPTOR, 0o100644, payload + b"s" * 64),
        ], {}))
        self.preimage = DOMAIN + payload

    def check(self, *, pinned_preimage=None):
        self.manifest.update({
            filename: hashlib.sha256((self.bundle / filename).read_bytes()).hexdigest()
            for filename in BUNDLE_FILES
        })
        self.manifest.update(source=self.source, init=hashlib.sha256(b"init").hexdigest())
        (self.bundle / "build.json").write_text(json.dumps(self.manifest))
        return local_ai.preflight(self.bundle, self.source, self.receipt_sha,
                                  pinned_preimage or self.preimage)

    def test_preflight_binds_media_to_reviewed_receipt_and_running_system(self):
        result = self.check()
        self.assertEqual(result["artifacts"][IMAGE_NAME], self.media_sha)
        self.assertEqual(result["generation"], 1)
        self.assertEqual(result["model_sha256"], self.model["sha256"])
        self.assertEqual(result["worker_sha256"], {"baseline": "5" * 64, "avx2": "6" * 64})
        self.assertFalse(result["guest_started"])

    def test_manifest_and_descriptor_substitution_are_rejected(self):
        self.manifest["local_ai_receipt_sha256"] = "f" * 64
        with self.assertRaisesRegex(ValueError, "receipt"):
            self.check()
        self.manifest["local_ai_receipt_sha256"] = self.receipt_sha
        pinned = self.preimage
        self.write_cpio({**self.descriptor, "generation": 2})
        with self.assertRaisesRegex(ValueError, "descriptor"):
            self.check(pinned_preimage=pinned)
        self.write_cpio({**self.descriptor, "system_image_sha256": "e" * 64})
        with self.assertRaisesRegex(ValueError, "System"):
            self.check()

    def test_media_tamper_and_symlink_are_rejected(self):
        (self.bundle / IMAGE_NAME).write_bytes(self.media[::-1])
        with self.assertRaisesRegex(ValueError, "media digest"):
            self.check()
        (self.bundle / IMAGE_NAME).rename(self.bundle / "other.raw")
        (self.bundle / IMAGE_NAME).symlink_to(self.bundle / "other.raw")
        with self.assertRaises(OSError):
            self.check()

    def test_only_development_launch_args_add_a_third_readonly_disk(self):
        normal = qemu_argv(self.bundle)
        configured = local_ai.development_argv(self.bundle)
        self.assertEqual(configured[:-4], normal)
        self.assertEqual(configured[-4:], [
            "-drive", f"if=none,file={self.bundle / IMAGE_NAME},format=raw,readonly=on,id=modeldisk",
            "-device", "virtio-blk-pci,drive=modeldisk",
        ])

    def test_disk_model_cli_rejects_qemu_parameter_separator_in_bundle_path(self):
        with self.assertRaisesRegex(ValueError, "bundle path"):
            local_ai.development_argv(self.bundle / "has,comma")


if __name__ == "__main__":
    unittest.main()
