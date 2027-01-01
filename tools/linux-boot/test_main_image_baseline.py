"""Tests for M28 baseline evidence classified without starting a guest."""
import hashlib
import json
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

from boot_acceptance import _parse_newc_records
from build_main_image import newc
from run_main_image_baseline import (
    DESKTOP_READY, assess, load_window, run, sha256_file, verify_bundle, verify_wrapped_bundle,
    with_workload,
)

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

    def test_only_numeric_measurements_and_positive_readbacks_qualify(self):
        saved = dict.fromkeys(("notes", "calendar", "files"), True)
        for samples, stored, continued in (
            (dict(APPS, notes=True), saved, True),
            (dict(APPS, notes="0.1"), saved, True),
            (APPS, dict(saved, notes="unobserved"), True),
            (APPS, saved, "unobserved"),
        ):
            with self.subTest(samples=samples, stored=stored, continued=continued):
                self.assertIs(assess([START, STOP], samples, stored, continued)["passed"], False)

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

    def test_trailing_archive_bytes_cannot_be_certified_as_the_wrapped_bundle(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            original = {}
            for name in ("kernel.bzImage", "system.raw", "data-template.raw"):
                (root / name).write_bytes(b"fixed")
                original[name] = hashlib.sha256(b"fixed").hexdigest()
            original["init"] = hashlib.sha256(b"product").hexdigest()
            archive = newc([
                ("init", 0o100755, b"worker"),
                ("nagi-m28-product-init", 0o100755, b"product"),
            ], {})
            (root / "initramfs.cpio").write_bytes(archive + b"unmeasured archive data")
            with self.assertRaises(ValueError):
                verify_wrapped_bundle(root, original, hashlib.sha256(b"worker").hexdigest())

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

    def test_source_archive_digest_and_init_are_read_from_the_same_bytes(self):
        with tempfile.TemporaryDirectory() as tmp:
            bundle = Path(tmp)
            archive = bundle / "initramfs.cpio"
            contents = dict.fromkeys(("kernel.bzImage", "system.raw", "data-template.raw"), b"fixed")
            contents[archive.name] = newc([("init", 0o100755, b"original")], {})
            for name, data in contents.items():
                (bundle / name).write_bytes(data)
            digests = {name: hashlib.sha256(data).hexdigest() for name, data in contents.items()}
            source = "1" * 40
            (bundle / "build.json").write_text(json.dumps(dict(
                digests, source=source, init=hashlib.sha256(b"original").hexdigest(),
            )))

            def digest_then_change(path):
                digest = sha256_file(path)
                if path == archive:
                    archive.write_bytes(newc([("init", 0o100755, b"changed")], {}))
                return digest

            with patch("run_main_image_baseline.sha256_file", digest_then_change):
                artifacts = verify_bundle(bundle, source)
            self.assertEqual(artifacts[archive.name], digests[archive.name])
            self.assertEqual(artifacts["init"], hashlib.sha256(b"original").hexdigest())

    def test_preflight_refuses_changed_worker_or_product_init_in_derived_bundle(self):
        source = "1" * 40
        for product, worker, mode in [
            (b"changed", b"synthetic", 0o100755),
            (b"product", b"changed", 0o100755),
            (b"product", b"synthetic", 0o100775),
        ]:
            with self.subTest(product=product, worker=worker, mode=mode), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                bundle = root / "source"
                bundle.mkdir()
                contents = {
                    "kernel.bzImage": b"kernel", "system.raw": b"system",
                    "data-template.raw": b"data",
                    "initramfs.cpio": newc([("init", 0o100755, b"product")], {}),
                }
                for name, value in contents.items():
                    (bundle / name).write_bytes(value)
                digests = {name: hashlib.sha256(value).hexdigest()
                           for name, value in contents.items()}
                digests["init"] = hashlib.sha256(b"product").hexdigest()
                (bundle / "build.json").write_text(json.dumps(dict(digests, source=source)))
                workload = root / "worker"
                workload.write_bytes(b"synthetic")

                def change_wrapped_archive(bundle, worker_path, output, **kwargs):
                    digest = with_workload(bundle, worker_path, output, **kwargs)
                    (output / "initramfs.cpio").write_bytes(newc([
                        ("init", 0o100755, worker),
                        ("nagi-m28-product-init", mode, product),
                    ], {}))
                    return digest

                with patch("run_main_image_baseline.with_workload", change_wrapped_archive), \
                     patch("run_main_image_baseline.TimedGuest") as guest:
                    result = run(bundle, workload, root / "result", "en", source)

                guest.assert_not_called()
                self.assertFalse(result["passed"])
                self.assertEqual(result["error_type"], "ValueError")

    def test_source_archive_change_after_manifest_check_stops_before_boot(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "source"
            bundle.mkdir()
            entries = [("init", 0o100755, b"product"), ("release", 0o100644, b"old")]
            contents = dict.fromkeys(("kernel.bzImage", "system.raw", "data-template.raw"), b"fixed")
            contents["initramfs.cpio"] = newc(entries, {})
            for name, value in contents.items():
                (bundle / name).write_bytes(value)
            digests = {name: hashlib.sha256(value).hexdigest() for name, value in contents.items()}
            source = "1" * 40
            (bundle / "build.json").write_text(json.dumps(dict(
                digests, init=hashlib.sha256(b"product").hexdigest(), source=source,
            )))
            worker = root / "worker"
            worker.write_bytes(b"synthetic")

            def rebuild_source_after_manifest_check(path, expected_source):
                result = verify_bundle(path, expected_source)
                entries[1] = ("release", 0o100644, b"new")
                (path / "initramfs.cpio").write_bytes(newc(entries, {}))
                return result

            with patch("run_main_image_baseline.verify_bundle", rebuild_source_after_manifest_check), \
                 patch("run_main_image_baseline.TimedGuest") as guest:
                result = run(bundle, worker, root / "result", "en", source)
            guest.assert_not_called()
            self.assertFalse(result["passed"])
            self.assertEqual(result["error_type"], "ValueError")

    def test_success_receipt_records_the_exact_bundle_and_initial_data_used(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "source"
            bundle.mkdir()
            contents = {
                "kernel.bzImage": b"kernel", "system.raw": b"system",
                "data-template.raw": b"data",
                "initramfs.cpio": newc([("init", 0o100755, b"product")], {}),
            }
            for name, value in contents.items():
                (bundle / name).write_bytes(value)
            digests = {name: hashlib.sha256(value).hexdigest()
                       for name, value in contents.items()}
            digests["init"] = hashlib.sha256(b"product").hexdigest()
            source = "1" * 40
            (bundle / "build.json").write_text(json.dumps(dict(digests, source=source)))
            worker = root / "worker"
            worker.write_bytes(b"synthetic")
            output = root / "result"
            launched = {}

            def capture_launch(launch_bundle, run_dir, boot):
                self.assertEqual(boot, 1)
                launched.update({name: hashlib.sha256((launch_bundle / name).read_bytes())
                                 .hexdigest() for name in contents})
                wrapped_init, entries = _parse_newc_records(
                    (launch_bundle / "initramfs.cpio").read_bytes(),
                    retain_payloads={"nagi-m28-product-init"},
                )
                launched["workload"] = hashlib.sha256(wrapped_init).hexdigest()
                product = next(payload for name, _, payload in entries
                               if name == "nagi-m28-product-init")
                launched["product_init"] = hashlib.sha256(product).hexdigest()
                self.assertEqual((run_dir / "data.raw").read_bytes(),
                                 contents["data-template.raw"])
                return guest

            saved = dict.fromkeys(("notes", "calendar", "files"), True)
            with patch("run_main_image_baseline.TimedGuest") as guest_type, \
                 patch("run_main_image_baseline.Baseline") as flow_type, \
                 patch("run_main_image_baseline.saved_text", return_value=saved), \
                 patch("run_main_image_baseline.scrub_secret", return_value=False):
                guest = guest_type.return_value
                guest_type.side_effect = capture_launch
                guest.lines.side_effect = [[START, STOP], [START, STOP, DESKTOP_READY],
                                           [START, STOP, DESKTOP_READY]]
                flow = flow_type.return_value
                flow.bundle = output / "bundle"
                flow.samples = APPS
                flow.reopened = {"notes": b"notes"}
                flow.shot.side_effect = [b"desktop", b"notes"]
                result = run(bundle, worker, output, "en", source)

            guest.stop.assert_called_once()
            self.assertTrue(result["passed"])
            self.assertEqual(result["source"], source)
            self.assertEqual(result["original_artifacts"], digests)
            self.assertEqual(result["artifacts"], launched)
            self.assertNotEqual(launched["initramfs.cpio"], digests["initramfs.cpio"])
            self.assertEqual(json.loads((output / "result.json").read_text()), result)
            self.assertFalse((output / "run/data.raw").exists())

    def test_wrapper_refuses_extra_paths_that_collide_with_its_own_records(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "initramfs.cpio").write_bytes(newc([("init", 0o100755, b"product")], {}))
            worker = root / "worker"
            worker.write_bytes(b"synthetic")
            for path in ("init", "nagi-m28-product-init", "nagi-m28-product-init/child",
                         "tmp", "tmp/m28-workload", "TRAILER!!!"):
                with self.subTest(path=path), self.assertRaisesRegex(ValueError, "workload paths"):
                    with_workload(root, worker, Path(tempfile.mkdtemp(dir=root)) / "derived",
                                  ((path, 0o100755, b"extra"),))

    def test_nonobject_manifest_preflight_does_not_start_a_guest(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "build.json").write_text("[]")
            with patch("run_main_image_baseline.TimedGuest") as guest:
                result = run(root, root / "worker", root / "result", "en", "1" * 40)
            guest.assert_not_called()
            self.assertIs(result["passed"], False)
            self.assertEqual(result["error_type"], "ValueError")
            self.assertEqual(json.loads((root / "result/result.json").read_text()), result)
