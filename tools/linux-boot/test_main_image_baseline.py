"""Tests for M28 baseline evidence classified without starting a guest."""
import hashlib
import json
import tempfile
import unittest
from pathlib import Path

from boot_acceptance import _parse_newc_records
from build_main_image import newc
from run_main_image_baseline import assess, load_window, run, verify_bundle, with_workload

START = "nagi-m28: workload=started memory_mib=512 cpu_workers=1 io=initramfs"
STOP = "nagi-m28: workload=stopped signal=15"
APPS = dict.fromkeys(("notes", "calendar", "files", "settings"), 0.1)


class BaselineTest(unittest.TestCase):
    def test_missing_or_repeated_markers_cannot_pass(self):
        for lines in ([STOP], [START], [STOP, START], [START, START, STOP]):
            with self.subTest(lines=lines), self.assertRaises(ValueError):
                load_window(lines)

    def test_oom_and_missing_disk_readback_fail(self):
        result = assess([START, "Out of memory: Killed process 42", STOP],
                        APPS, {"notes": False, "calendar": True, "files": True}, True)
        self.assertFalse(result["no_guest_oom_seen"])
        self.assertFalse(result["passed"])

    def test_all_four_samples_and_a_post_stop_effect_are_required(self):
        saved = dict.fromkeys(("notes", "calendar", "files"), True)
        self.assertTrue(assess([START, STOP], APPS, saved, True)["passed"])
        self.assertFalse(assess([START, STOP], APPS, saved, False)["passed"])
        self.assertFalse(assess([START, STOP], {"notes": 0.1}, saved, True)["passed"])

    def test_wrapper_keeps_the_product_init_and_single_trailer(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "initramfs.cpio").write_bytes(newc([("init", 0o100755, b"product")], {}))
            worker = root / "worker"
            worker.write_bytes(b"synthetic")
            with_workload(root, worker, root / "wrapped")
            init, entries = _parse_newc_records((root / "wrapped/initramfs.cpio").read_bytes())
            self.assertEqual(init, b"synthetic")
            self.assertEqual([name for name, _, _ in entries].count("TRAILER!!!"), 1)
            self.assertEqual({name: payload for name, _, payload in entries}
                             ["nagi-m28-product-init"], b"product")

    def test_preflight_failure_writes_a_non_passing_receipt_before_boot(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "build.json").write_text('{"source": "unverified"}')
            result = run(root, root / "worker", root / "result", "en", "1" * 40)
            self.assertFalse(result["passed"])
            self.assertEqual(result["error_type"], "ValueError")
            self.assertEqual(json.loads((root / "result/result.json").read_text()), result)

    def test_bundle_verifies_fixed_source_and_exact_original_init(self):
        with tempfile.TemporaryDirectory() as tmp:
            bundle = Path(tmp)
            content = {
                "kernel.bzImage": b"kernel",
                "initramfs.cpio": newc([("init", 0o100755, b"product")], {}),
                "system.raw": b"system",
                "data-template.raw": b"data",
            }
            for name, data in content.items():
                (bundle / name).write_bytes(data)
            artifacts = {name: hashlib.sha256(data).hexdigest() for name, data in content.items()}
            artifacts["init"] = hashlib.sha256(b"product").hexdigest()
            source = "1" * 40
            (bundle / "build.json").write_text(json.dumps(dict(artifacts, source=source)))
            self.assertEqual(verify_bundle(bundle, source), artifacts)
            with self.assertRaises(ValueError):
                verify_bundle(bundle, "2" * 40)
            (bundle / "system.raw").write_bytes(b"changed")
            with self.assertRaises(ValueError):
                verify_bundle(bundle, source)
