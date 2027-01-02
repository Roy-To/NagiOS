"""Tests for M28 baseline evidence classified without starting a guest."""
import hashlib
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from boot_acceptance import _parse_newc_records
from build_main_image import newc
from run_main_image_baseline import (
    BUNDLE_FILES, Baseline, TimedGuest, WorkloadArchive, assess, desktop_publications, load_window, run,
    healthy_serial, sha256_file, verify_bundle, with_workload,
)
from run_main_image_flow import DESKTOP_READY, REGISTRATION_READY, FlowError

COMPLETE_LOGIN = [
    "nagi-init: release Login authenticated",
    "nagi-init: release Login session committed",
    DESKTOP_READY,
]

START = "nagi-m28: workload=started memory_mib=512 cpu_workers=1 io=initramfs"
STOP = "nagi-m28: workload=stopped signal=15"
APPS = dict.fromkeys(("notes", "calendar", "files", "settings"), 0.1)


class BaselineTest(unittest.TestCase):
    def test_guest_load_marker_reports_the_allocated_memory_size(self):
        source = Path(__file__).with_name("m28_baseline_guest.c").read_text()
        self.assertIn("const size_t bytes = (size_t)MEMORY_MIB * 1024 * 1024;", source)
        self.assertIn("memory_mib=%zu cpu_workers=1 io=initramfs\\n", source)
        self.assertIn("bytes / (1024 * 1024)", source)

    def test_desktop_publications_require_an_exact_marker(self):
        self.assertEqual(desktop_publications([
            DESKTOP_READY,
            f"diagnostic: expecting {DESKTOP_READY}",
            f"{DESKTOP_READY} result=failed",
        ]), 1)

    def test_baseline_opened_app_forwards_stable_capture_and_records_timing(self):
        flow = Baseline(Path("bundle"), Path("output"), "en")
        guest = Mock(run=Path("run"), last=b"desktop", input_started=10.0)
        guest.serial_snapshot.return_value = ([START], "")
        guest.process.poll.return_value = None
        guest.screen.return_value = b"notes"
        with patch("run_main_image_baseline.time.monotonic", side_effect=[10.0, 10.1, 10.2]), patch(
            "run_main_image_baseline.Flow.shot", return_value=b"stable notes",
        ) as capture:
            result = flow.opened_app(guest, "notes", "notes-empty", "Notes opened",
                                     require_stable=True)
        guest.keys.assert_called_once_with("ret")
        capture.assert_called_once_with(guest, "notes-empty", "Notes opened", require_stable=True)
        self.assertEqual(result, b"stable notes")
        self.assertEqual(flow.samples, {"notes": 0.2})

    def test_load_sample_requires_live_healthy_guest_at_first_screen_change(self):
        for rows, tail, poll, observed, diagnostic in (
            ([START], "", 0, 10.2, "exited"),
            ([START, START], "", None, 10.2, "workload"),
            ([START], "Kernel panic - not syncing: fixture", None, 10.2, "fatal"),
            ([START], "", None, 40.0, "missing screen change"),
        ):
            with self.subTest(rows=rows, tail=tail, poll=poll, observed=observed):
                flow = Baseline(Path("bundle"), Path("output"), "en")
                guest = Mock(run=Path("run"), last=b"desktop", input_started=10.0)
                guest.serial_snapshot.side_effect = [([START], ""), (rows, tail)]
                guest.process.poll.side_effect = [None, poll]
                guest.screen.return_value = b"notes"
                with patch("run_main_image_baseline.time.monotonic",
                           side_effect=[10.0, 10.1, observed]), patch(
                    "run_main_image_baseline.Flow.shot", return_value=b"stable notes",
                ) as capture:
                    with self.assertRaisesRegex(FlowError, diagnostic):
                        flow.opened_app(guest, "notes", "notes-empty", "Notes opened")
                capture.assert_not_called()
                self.assertEqual(flow.samples, {})

    def test_unterminated_desktop_publication_is_not_counted(self):
        with tempfile.TemporaryDirectory() as tmp:
            guest = TimedGuest.__new__(TimedGuest)
            guest.serial = Path(tmp) / "serial.log"
            guest.serial.write_bytes(f"{DESKTOP_READY}\r\n{DESKTOP_READY}\r".encode())
            self.assertEqual(desktop_publications(guest.complete_lines()), 1)
            with guest.serial.open("ab") as stream:
                stream.write(b"\n")
            self.assertEqual(desktop_publications(guest.complete_lines()), 2)

    def test_partial_fatal_serial_line_blocks_post_stop_input(self):
        with tempfile.TemporaryDirectory() as tmp:
            guest = TimedGuest.__new__(TimedGuest)
            guest.serial = Path(tmp) / "serial.log"
            for fatal, health_key in (
                ("Out of memory: Killed process 42", "no_guest_oom_seen"),
                ("Kernel panic - not syncing: fixture", "no_guest_fatal_error_seen"),
            ):
                with self.subTest(fatal=fatal):
                    guest.serial.write_text(f"{START}\n{STOP}\n{DESKTOP_READY}\n{fatal}")
                    result = {}
                    with self.assertRaisesRegex(FlowError, "fatal condition"):
                        healthy_serial(guest, result)
                    self.assertIs(result[health_key], False)

    def test_startup_wait_uses_only_complete_healthy_readiness(self):
        guest = TimedGuest.__new__(TimedGuest)
        guest.process = Mock()
        guest.process.poll.return_value = None
        with tempfile.TemporaryDirectory() as tmp:
            guest.serial = Path(tmp) / "serial.log"
            for marker in (REGISTRATION_READY, DESKTOP_READY):
                for serial, error in (
                    (marker, "timed out"),
                    (f"expected {marker}\n", "timed out"),
                    (f"{marker}\nKernel panic - not syncing: fixture", "fatal condition"),
                    (f"{marker}\nOut of memory: Killed process 42", "fatal condition"),
                ):
                    with self.subTest(marker=marker, error=error, serial=serial):
                        guest.serial.write_text(serial)
                        with patch("run_main_image_baseline.time.monotonic",
                                   side_effect=[0, 0, 1]), patch(
                            "run_main_image_baseline.time.sleep",
                        ), self.assertRaisesRegex(FlowError, error):
                            guest.wait_for(marker, 1)
                guest.serial.write_bytes(f"{marker}\r\nnormal incomplete tail".encode())
                guest.wait_for(marker, 1)

    def test_guest_exiting_during_startup_readiness_cannot_continue(self):
        guest = TimedGuest.__new__(TimedGuest)
        guest.process = Mock()
        guest.process.poll.side_effect = [None, 0]
        with tempfile.TemporaryDirectory() as tmp:
            guest.serial = Path(tmp) / "serial.log"
            guest.serial.write_text(f"{DESKTOP_READY}\n")
            with self.assertRaisesRegex(FlowError, "QEMU exited"):
                guest.wait_for(DESKTOP_READY, 1)

    def test_startup_readiness_first_observed_at_deadline_times_out(self):
        guest = TimedGuest.__new__(TimedGuest)
        guest.process = Mock()
        guest.process.poll.return_value = None
        guest.serial_snapshot = Mock(return_value=([DESKTOP_READY], ""))
        with patch("run_main_image_baseline.time.monotonic", side_effect=[0, 0.9, 1]):
            with self.assertRaisesRegex(FlowError, "timed out"):
                guest.wait_for(DESKTOP_READY, 1)

    def test_unterminated_stop_cannot_complete_the_load_window(self):
        with tempfile.TemporaryDirectory() as tmp:
            guest = TimedGuest.__new__(TimedGuest)
            guest.serial = Path(tmp) / "serial.log"
            guest.process = Mock()
            guest.process.poll.return_value = None
            guest.serial.write_bytes(f"{START}\r\n{STOP}\r".encode())
            with self.assertRaisesRegex(ValueError, "ordered start/stop pair"):
                load_window(guest.complete_lines())
            with patch("run_main_image_baseline.time.monotonic", side_effect=[0, 0, 1]), patch(
                "run_main_image_baseline.time.sleep",
            ), self.assertRaisesRegex(FlowError, "timed out"):
                guest.wait_for_workload_stop(1)
            with guest.serial.open("ab") as stream:
                stream.write(b"\n")
            self.assertEqual(load_window(guest.complete_lines()), (0, 1))
            guest.wait_for_workload_stop(1)

    def test_partial_fatal_serial_prevents_accepting_workload_stop(self):
        with tempfile.TemporaryDirectory() as tmp:
            guest = TimedGuest.__new__(TimedGuest)
            guest.serial = Path(tmp) / "serial.log"
            guest.process = Mock()
            guest.process.poll.return_value = None
            guest.serial.write_text(f"{START}\n{STOP}\nKernel panic - not syncing: fixture")
            with self.assertRaisesRegex(FlowError, "fatal condition"):
                guest.wait_for_workload_stop(1)

    def test_stop_first_observed_after_deadline_cannot_complete_the_load_window(self):
        guest = TimedGuest.__new__(TimedGuest)
        guest.process = Mock()
        guest.process.poll.return_value = None
        guest.serial_snapshot = Mock(return_value=([START, STOP], ""))

        with patch("run_main_image_baseline.time.monotonic", side_effect=[0, 0.9, 1.1]):
            with self.assertRaisesRegex(FlowError, "timed out"):
                guest.wait_for_workload_stop(1)

        guest.serial_snapshot.assert_called_once_with()

    def test_guest_exiting_during_stop_observation_cannot_continue(self):
        guest = TimedGuest.__new__(TimedGuest)
        guest.process = Mock()
        guest.process.poll.side_effect = [None, 0]
        guest.serial_snapshot = Mock(return_value=([START, STOP], ""))

        with self.assertRaisesRegex(FlowError, "QEMU exited before the workload stopped"):
            guest.wait_for_workload_stop(1)

        guest.serial_snapshot.assert_called_once_with()

    def test_invalid_stop_sequence_is_rejected_before_continuation(self):
        for lines in ([STOP], [STOP, START], [START, STOP, STOP]):
            with self.subTest(lines=lines):
                guest = TimedGuest.__new__(TimedGuest)
                guest.process = Mock()
                guest.process.poll.return_value = None
                guest.serial_snapshot = Mock(return_value=(lines, ""))
                with self.assertRaisesRegex(ValueError, "ordered start/stop pair"):
                    guest.wait_for_workload_stop(1)

    def test_missing_or_repeated_markers_cannot_pass(self):
        for lines in ([STOP], [START], [STOP, START], [START, START, STOP]):
            with self.subTest(lines=lines), self.assertRaises(ValueError):
                load_window(lines)

    def test_oom_and_missing_disk_readback_fail(self):
        result = assess([START, "Out of memory: Killed process 42", STOP],
                        APPS, {"notes": False, "calendar": True, "files": True}, True,
                        qemu_returncode=0)
        self.assertFalse(result["no_guest_oom_seen"])
        self.assertFalse(result["passed"])

    def test_all_four_samples_and_a_post_stop_effect_are_required(self):
        saved = dict.fromkeys(("notes", "calendar", "files"), True)
        self.assertTrue(assess([START, STOP], APPS, saved, True, qemu_returncode=0)["passed"])
        self.assertFalse(assess([START, STOP], APPS, saved, False, qemu_returncode=0)["passed"])
        self.assertFalse(assess([START, STOP], {"notes": 0.1}, saved, True,
                                qemu_returncode=0)["passed"])

    def test_late_guest_failure_overrides_complete_baseline_evidence(self):
        saved = dict.fromkeys(("notes", "calendar", "files"), True)
        for failure in ("[  340.0] Kernel panic - not syncing: fatal exception",
                        "nagi-init: startup failed: service unavailable"):
            with self.subTest(failure=failure):
                result = assess([START, STOP, failure], APPS, saved, True, qemu_returncode=0)
                self.assertFalse(result["passed"])
                self.assertFalse(result["no_guest_fatal_error_seen"])

    def test_baseline_rejects_invalid_observation_types(self):
        saved = dict.fromkeys(("notes", "calendar", "files"), True)
        for timings, observed, continued, exit_status in (
            ({**APPS, "notes": True}, saved, True, 0),
            ({**APPS, "notes": "0.1"}, saved, True, 0),
            (APPS, {**saved, "notes": 1}, True, 0),
            (APPS, saved, 1, 0),
            (APPS, saved, True, False),
            (APPS, saved, True, 0.0),
        ):
            with self.subTest(timings=timings, observed=observed, continued=continued, exit_status=exit_status):
                result = assess([START, STOP], timings, observed, continued,
                                qemu_returncode=exit_status)
                self.assertIs(result["passed"], False)

    def test_failed_qemu_exit_overrides_complete_baseline_evidence(self):
        saved = dict.fromkeys(("notes", "calendar", "files"), True)
        for status in (-9, 1, None):
            with self.subTest(status=status):
                result = assess([START, STOP], APPS, saved, True, qemu_returncode=status)
                self.assertFalse(result["passed"])
                self.assertEqual(result["qemu_returncode"], status)

    def test_wrapper_keeps_the_product_init_and_single_trailer(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "initramfs.cpio").write_bytes(newc([("init", 0o100755, b"product")], {}))
            (root / "kernel.bzImage").write_bytes(b"kernel")
            (root / "system.raw").write_bytes(b"system")
            (root / "data-template.raw").write_bytes(b"data")
            worker = root / "worker"
            worker.write_bytes(b"synthetic")
            assembled = with_workload(root, worker, root / "wrapped")
            worker.write_bytes(b"replacement after wrapping")
            archive = (root / "wrapped/initramfs.cpio").read_bytes()
            init, entries = _parse_newc_records(archive)
            self.assertEqual(assembled.archive_sha256, hashlib.sha256(archive).hexdigest())
            self.assertEqual(init, b"synthetic")
            self.assertEqual(assembled.workload_sha256, hashlib.sha256(init).hexdigest())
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

    def test_data_cleanup_failure_preserves_the_preflight_failure_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / "result"
            data = output / "run/data.raw"
            original_unlink = Path.unlink

            def unlink(path, *args, **kwargs):
                if path == data:
                    raise PermissionError("synthetic Data cleanup failure")
                return original_unlink(path, *args, **kwargs)

            with (patch("run_main_image_baseline.verify_bundle",
                        side_effect=ValueError("measurement rejected")),
                  patch.object(Path, "unlink", unlink)):
                result = run(root, root / "worker", output, "en", "1" * 40)

            self.assertIs(result["passed"], False)
            self.assertEqual(result["error_type"], "ValueError")
            self.assertEqual(result["media_cleanup_error_type"], "PermissionError")
            self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_partial_write_does_not_publish_a_baseline_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / "result"
            original_write = Path.write_text

            def write_text(path, content, *args, **kwargs):
                if path.name == "result.json":
                    original_write(path, content[:8], *args, **kwargs)
                    raise OSError("synthetic receipt write failure")
                return original_write(path, content, *args, **kwargs)

            with (patch("run_main_image_baseline.verify_bundle",
                        side_effect=ValueError("measurement rejected")),
                  patch.object(Path, "write_text", write_text),
                  self.assertRaisesRegex(OSError, "receipt write failure")):
                run(root, root / "worker", output, "en", "1" * 40)

            self.assertFalse((output / "result.json").exists())

    def test_changed_media_after_verification_or_assembly_stops_before_launch(self):
        source = "1" * 40
        content = {
            "kernel.bzImage": b"kernel",
            "initramfs.cpio": newc([("init", 0o100755, b"product")], {}),
            "system.raw": b"system",
            "data-template.raw": b"data",
        }
        artifacts = {name: hashlib.sha256(data).hexdigest() for name, data in content.items()}
        artifacts["init"] = hashlib.sha256(b"product").hexdigest()
        for changed in (
            "kernel.bzImage", "system.raw", "data-template.raw", "initramfs.cpio", "assembled",
        ):
            with self.subTest(changed=changed), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                for name, data in content.items():
                    (root / name).write_bytes(data)
                (root / "build.json").write_text(json.dumps(dict(artifacts, source=source)))
                (root / "worker").write_bytes(b"synthetic")

                def change_verified_source(bundle, expected_source):
                    verified = verify_bundle(bundle, expected_source)
                    replacement = (newc([("init", 0o100755, b"other init")], {})
                                   if changed == "initramfs.cpio" else b"changed")
                    if changed != "assembled":
                        (bundle / changed).write_bytes(replacement)
                    return verified

                def change_assembled_archive(bundle, worker, output, **kwargs):
                    assembled = with_workload(bundle, worker, output, **kwargs)
                    if changed == "assembled":
                        (output / "initramfs.cpio").write_bytes(newc([
                            ("init", 0o100755, b"synthetic"),
                            ("nagi-m28-product-init", 0o100755, b"product"),
                            ("unverified", 0o100644, b"changed"),
                        ], {}))
                    return assembled

                with (patch("run_main_image_baseline.verify_bundle", side_effect=change_verified_source),
                      patch("run_main_image_baseline.with_workload", side_effect=change_assembled_archive),
                      patch("run_main_image_baseline.TimedGuest",
                            side_effect=AssertionError("changed media reached launch")) as launch):
                    result = run(root, root / "worker", root / "result", "en", source)

                launch.assert_not_called()
                self.assertFalse(result["passed"])
                self.assertEqual(result["error_type"], "ValueError")

    def test_data_replaced_during_initial_hash_stops_before_launch(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            template = b"synthetic Data template"
            (root / "data-template.raw").write_bytes(template)
            output = root / "result"
            digest = hashlib.sha256(template).hexdigest()
            file_digest = hashlib.file_digest

            def replace_after_hash(stream, algorithm):
                observed = file_digest(stream, algorithm)
                if Path(stream.name) == output / "run/data.raw":
                    replacement = Path(stream.name).with_suffix(".replacement")
                    replacement.write_bytes(template)
                    replacement.replace(stream.name)
                return observed

            with patch("run_main_image_baseline.verify_bundle",
                       return_value=dict.fromkeys(BUNDLE_FILES, digest)), patch(
                "run_main_image_baseline.with_workload", return_value=WorkloadArchive("2" * 64, digest),
            ), patch(
                "run_main_image_baseline.sha256_file", return_value=digest,
            ), patch("run_main_image_baseline.Baseline", return_value=Mock(
                bundle=output / "bundle", password="test placeholder",
            )), patch.object(hashlib, "file_digest", side_effect=replace_after_hash), patch(
                "run_main_image_baseline.TimedGuest",
            ) as launch, patch("run_main_image_baseline.saved_text") as readback:
                result = run(root, root / "worker", output, "en", "1" * 40)

            launch.assert_not_called()
            readback.assert_not_called()
            self.assertFalse(result["passed"])
            self.assertEqual(result["error_type"], "FlowError")

    def test_wrong_boot_media_stops_guest_before_workload(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            template = b"synthetic Data template"
            (root / "data-template.raw").write_bytes(template)
            digest = hashlib.sha256(template).hexdigest()
            flow = Mock(password="test placeholder")
            flow.first_boot.side_effect = AssertionError("unverified guest reached workload")
            guest = Mock()
            guest.process.poll.return_value = None

            def replace_during_media_check(bundle):
                data = bundle.parent / "run/data.raw"
                replacement = data.with_suffix(".replacement")
                replacement.write_bytes(template)
                replacement.replace(data)
                return ["system", "data"]
            with patch("run_main_image_baseline.verify_bundle",
                       return_value=dict.fromkeys(BUNDLE_FILES, digest)), patch(
                "run_main_image_baseline.with_workload", return_value=WorkloadArchive("2" * 64, digest),
            ), patch(
                "run_main_image_baseline.sha256_file", return_value=digest,
            ), patch("run_main_image_baseline.Baseline", return_value=flow), patch(
                "run_main_image_baseline.TimedGuest", return_value=guest,
            ), patch("run_main_image_baseline.saved_text") as readback:
                for label, media_check in (
                    ("wrong device", FlowError("unexpected Data device")),
                    ("replaced Data", replace_during_media_check),
                ):
                    with self.subTest(label=label):
                        guest.reset_mock()
                        guest.boot_media.side_effect = media_check
                        output = root / label
                        flow.bundle = output / "bundle"
                        result = run(root, root / "worker", output, "en", "1" * 40)
                        guest.boot_media.assert_called_once_with(flow.bundle)
                        guest.stop.assert_called_once_with()
                        flow.first_boot.assert_not_called()
                        readback.assert_not_called()
                        self.assertFalse(result["passed"])
                        self.assertEqual(result["error_type"], "FlowError")
                        self.assertNotIn("boot_media", result)

    def test_cleanup_failure_preserves_the_original_measurement_failure(self):
        for scrub_fails in (False, True):
            with self.subTest(scrub_fails=scrub_fails):
                self.assert_cleanup_failure_receipt(scrub_fails)

    def assert_cleanup_failure_receipt(self, scrub_fails):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            template = b"synthetic Data template"
            (root / "data-template.raw").write_bytes(template)
            digest = hashlib.sha256(template).hexdigest()
            output = root / "result"
            flow = Mock(bundle=output / "bundle", password="test placeholder")
            guest = Mock()
            guest.process.poll.return_value = None
            guest.boot_media.side_effect = FlowError("measurement rejected")
            guest.process.returncode = -9
            guest.stop.side_effect = OSError("cleanup failed")

            with patch("run_main_image_baseline.verify_bundle",
                       return_value=dict.fromkeys(BUNDLE_FILES, digest)), patch(
                "run_main_image_baseline.with_workload", return_value=WorkloadArchive("2" * 64, digest),
            ), patch(
                "run_main_image_baseline.sha256_file", return_value=digest,
            ), patch("run_main_image_baseline.Baseline", return_value=flow), patch(
                "run_main_image_baseline.TimedGuest", return_value=guest,
            ), patch("run_main_image_baseline.saved_text") as readback, patch(
                "run_main_image_baseline.scrub_secret", return_value=[],
                side_effect=PermissionError("synthetic scrub failure") if scrub_fails else None,
            ):
                result = run(root, root / "worker", output, "en", "1" * 40)

            self.assertFalse(result["passed"])
            self.assertEqual(result["error_type"], "FlowError")
            self.assertEqual(result["cleanup_error_type"], "OSError")
            self.assertEqual(result["qemu_returncode"], -9)
            if scrub_fails:
                self.assertEqual(result["evidence_scrub_error_type"], "PermissionError")
            else:
                self.assertNotIn("evidence_scrub_error_type", result)
            self.assertEqual(json.loads((output / "result.json").read_text()), result)
            guest.stop.assert_called_once_with()
            flow.first_boot.assert_not_called()
            readback.assert_not_called()

    def test_readback_rejects_replaced_data_path_after_guest_stop(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            template = b"synthetic Data template"
            (root / "data-template.raw").write_bytes(template)
            output = root / "result"
            data = output / "run/data.raw"
            guest = Mock()
            guest.process.poll.return_value = None
            guest.serial_snapshot.side_effect = [
                ([], ""), ([], ""), ([START, STOP, *COMPLETE_LOGIN], ""), ([START, STOP, *COMPLETE_LOGIN], ""),
                ([START, STOP, DESKTOP_READY], ""),
            ]
            guest.process.returncode = 0
            guest.stop.return_value = True
            guest.boot_media.return_value = ["system", "data"]

            def replace_data():
                replacement = data.with_name("replacement.raw")
                replacement.write_bytes(template)
                replacement.replace(data)
                return True

            guest.stop.side_effect = replace_data
            flow = Mock(bundle=root, password="test placeholder", samples=APPS,
                        reopened={"notes": "notes"})
            flow.shot.side_effect = ["desktop", "notes"]
            digest = hashlib.sha256(template).hexdigest()
            with patch("run_main_image_baseline.verify_bundle",
                       return_value=dict.fromkeys(BUNDLE_FILES, digest)), patch(
                "run_main_image_baseline.with_workload", return_value=WorkloadArchive("2" * 64, digest),
            ), patch(
                "run_main_image_baseline.sha256_file", return_value=digest,
            ), patch("run_main_image_baseline.Baseline", return_value=flow), patch(
                "run_main_image_baseline.TimedGuest", return_value=guest,
            ), patch("run_main_image_baseline.saved_text", return_value=dict.fromkeys(
                ("notes", "calendar", "files"), True,
            )) as readback:
                result = run(root, root / "worker", output, "en", "1" * 40)
            guest.stop.assert_called_once()
            self.assertEqual(flow.shot.call_count, 2)
            self.assertEqual(result["boot_media"], ["system", "data"])
            readback.assert_not_called()
            self.assertFalse(result["passed"])
            self.assertEqual(result["error_type"], "FlowError")

    def test_final_serial_replacement_is_rejected_before_offline_inspection(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            template = b"synthetic Data template"
            (root / "data-template.raw").write_bytes(template)
            output = root / "result"
            data = output / "run/data.raw"
            guest = Mock()
            guest.process.poll.return_value = None
            guest.process.returncode = 0
            guest.stop.return_value = True
            guest.boot_media.return_value = ["system", "data"]

            def serial_snapshot():
                if guest.stop.called:
                    replacement = data.with_name("replacement.raw")
                    replacement.write_bytes(template)
                    replacement.replace(data)
                lines = [START, STOP]
                if guest.keys.called:
                    lines.extend(COMPLETE_LOGIN)
                return lines, ""

            guest.serial_snapshot.side_effect = serial_snapshot
            flow = Mock(bundle=root, password="test placeholder", samples=APPS,
                        reopened={"notes": "notes"})
            flow.shot.side_effect = ["desktop", "notes"]
            digest = hashlib.sha256(template).hexdigest()
            with patch("run_main_image_baseline.verify_bundle",
                       return_value=dict.fromkeys(BUNDLE_FILES, digest)), patch(
                "run_main_image_baseline.with_workload", return_value=WorkloadArchive("2" * 64, digest),
            ), patch(
                "run_main_image_baseline.sha256_file", return_value=digest,
            ), patch("run_main_image_baseline.Baseline", return_value=flow), patch(
                "run_main_image_baseline.TimedGuest", return_value=guest,
            ), patch("main_image_data.subprocess.run", return_value=Mock(returncode=4)) as inspect:
                result = run(root, root / "worker", output, "en", "1" * 40)
            guest.stop.assert_called_once()
            self.assertEqual(flow.shot.call_count, 2)
            self.assertEqual(result["boot_media"], ["system", "data"])
            inspect.assert_not_called()
            self.assertFalse(result["passed"])
            self.assertEqual(result["error_type"], "DataError")

    def test_unwitnessed_stop_or_final_serial_failure_does_not_parse_guest_data(self):
        for status, acknowledged, final_line in (
            (-9, False, ""),
            (0, False, ""),
            (0, True, "[  340.0] Kernel panic - not syncing: fatal exception"),
            (0, True, "Out of memory: Killed process 42"),
        ):
            with self.subTest(status=status, acknowledged=acknowledged, final_line=final_line):
                with tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    template = b"synthetic Data template"
                    (root / "data-template.raw").write_bytes(template)
                    digest = hashlib.sha256(template).hexdigest()
                    guest = Mock()
                    guest.process.poll.return_value = None
                    guest.serial_snapshot.side_effect = [
                        ([], ""), ([], ""), ([START, STOP, *COMPLETE_LOGIN], ""), ([START, STOP, *COMPLETE_LOGIN], ""),
                        ([START, STOP, *COMPLETE_LOGIN], ""),
                        ([START, STOP, *COMPLETE_LOGIN], final_line),
                    ]
                    guest.boot_media.return_value = ["system", "data"]
                    guest.process.returncode = status
                    guest.stop.return_value = acknowledged
                    flow = Mock(bundle=root, password="test placeholder", samples=APPS,
                                reopened={"notes": "notes"})
                    flow.shot.side_effect = ["desktop", "notes"]
                    with patch("run_main_image_baseline.verify_bundle",
                               return_value=dict.fromkeys(BUNDLE_FILES, digest)), patch(
                        "run_main_image_baseline.with_workload", return_value=WorkloadArchive("2" * 64, digest),
                    ), patch(
                        "run_main_image_baseline.sha256_file", return_value=digest,
                    ), patch("run_main_image_baseline.Baseline", return_value=flow), patch(
                        "run_main_image_baseline.TimedGuest", return_value=guest,
                    ), patch("run_main_image_baseline.saved_text", return_value={}) as readback:
                        result = run(root, root / "worker", root / "result", "en", "1" * 40)
                    guest.stop.assert_called_once()
                    self.assertEqual(flow.shot.call_count, 2)
                    readback.assert_not_called()
                    self.assertFalse(result["passed"])
                    self.assertEqual(result["qemu_returncode"], status)

    def test_fatal_guest_after_workload_stop_receives_no_unlock_input(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            template = b"synthetic Data template"
            (root / "data-template.raw").write_bytes(template)
            digest = hashlib.sha256(template).hexdigest()
            guest = Mock()
            guest.process.poll.return_value = None
            fatal = [START, STOP, "Out of memory: Killed process 42"]
            guest.serial_snapshot.return_value = (fatal, "")
            guest.process.returncode = 0
            guest.stop.return_value = True
            guest.boot_media.return_value = ["system", "data"]
            flow = Mock(bundle=root, password="test placeholder", samples=APPS,
                        reopened={"notes": "notes"})
            flow.shot.side_effect = ["desktop", "notes"]
            with patch("run_main_image_baseline.verify_bundle",
                       return_value=dict.fromkeys(BUNDLE_FILES, digest)), patch(
                "run_main_image_baseline.with_workload", return_value=WorkloadArchive("2" * 64, digest),
            ), patch(
                "run_main_image_baseline.sha256_file", return_value=digest,
            ), patch("run_main_image_baseline.Baseline", return_value=flow), patch(
                "run_main_image_baseline.TimedGuest", return_value=guest,
            ), patch("run_main_image_baseline.saved_text") as readback:
                result = run(root, root / "worker", root / "result", "en", "1" * 40)
            flow.first_boot.assert_called_once_with(guest)
            guest.type.assert_not_called()
            guest.keys.assert_not_called()
            guest.stop.assert_called_once_with()
            readback.assert_not_called()
            self.assertFalse(result["passed"])
            self.assertFalse(result["no_guest_oom_seen"])

    def test_fatal_guest_during_desktop_capture_receives_no_notes_input(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            template = b"synthetic Data template"
            (root / "data-template.raw").write_bytes(template)
            digest = hashlib.sha256(template).hexdigest()
            guest = Mock()
            guest.process.poll.return_value = None
            fatal = [START, STOP, "Out of memory: Killed process 42"]
            guest.serial_snapshot.side_effect = [
                ([START, STOP], ""), ([START, STOP], ""), ([START, STOP, *COMPLETE_LOGIN], ""), (fatal, ""),
            ]
            guest.process.returncode = 0
            guest.stop.return_value = True
            guest.boot_media.return_value = ["system", "data"]
            flow = Mock(bundle=root, password="test placeholder", samples=APPS,
                        reopened={"notes": "notes"})
            flow.shot.side_effect = ["desktop", "notes"]
            with patch("run_main_image_baseline.verify_bundle",
                       return_value=dict.fromkeys(BUNDLE_FILES, digest)), patch(
                "run_main_image_baseline.with_workload", return_value=WorkloadArchive("2" * 64, digest),
            ), patch(
                "run_main_image_baseline.sha256_file", return_value=digest,
            ), patch("run_main_image_baseline.Baseline", return_value=flow), patch(
                "run_main_image_baseline.TimedGuest", return_value=guest,
            ), patch("run_main_image_baseline.saved_text") as readback:
                result = run(root, root / "worker", root / "result", "en", "1" * 40)
            flow.first_boot.assert_called_once_with(guest)
            guest.type.assert_called_once()
            guest.keys.assert_called_once_with("ret")
            flow.shot.assert_called_once_with(guest, "post-stop-desktop", "Desktop after workload stop")
            guest.stop.assert_called_once_with()
            readback.assert_not_called()
            self.assertFalse(result["passed"])
            self.assertFalse(result["no_guest_oom_seen"])

    def test_post_stop_evidence_requires_a_live_guest_within_the_deadline(self):
        cases = (
            ("deadline", "serial", 1, False), ("deadline", "desktop", 1, False),
            ("deadline", "notes", 2, False), ("exit", "before-unlock", 0, False),
            ("exit", "serial", 1, False), ("exit", "desktop", 1, False),
            ("exit", "notes", 2, False), ("fatal", "unlock-entry", 0, False),
            ("premature-desktop", "unlock-entry", 0, False),
            ("premature-authenticated", "unlock-entry", 0, False),
            ("premature-committed", "unlock-entry", 0, False),
            ("missing-login", "serial", 1, False),
            ("reordered-login", "serial", 1, False),
            ("replace-history", "serial", 1, False),
            ("replace-history", "desktop", 1, False),
            ("replace-history", "notes", 2, False),
            ("replace-history", "final", 2, False),
            ("duplicate-login", "serial", 1, False),
            ("revoked", "desktop", 1, False),
            ("revoked", "notes", 2, False),
            ("revoked", "final", 2, False),
            ("none", "none", 2, True),
        )
        for cause, phase, key_count, passed in cases:
            with self.subTest(cause=cause, phase=phase), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                template = b"synthetic Data template"
                (root / "data-template.raw").write_bytes(template)
                digest = hashlib.sha256(template).hexdigest()
                guest = Mock()
                guest.process.poll.return_value = None
                guest.boot_media.return_value = ["system", "data"]
                guest.process.returncode = 0
                guest.stop.return_value = True
                authenticated, committed, _ = COMPLETE_LOGIN
                confirmed = [START, STOP, *COMPLETE_LOGIN]
                clock = 10

                def interrupt(at):
                    nonlocal clock
                    if at == phase and cause == "deadline":
                        clock = 130
                    if at == phase and cause == "exit":
                        guest.process.poll.return_value = 0

                serial_reads = 0
                unlock_entered = False

                def type_unlock(_text):
                    nonlocal unlock_entered
                    unlock_entered = True

                def snapshot():
                    nonlocal serial_reads
                    serial_reads += 1
                    if serial_reads == 1:
                        interrupt("before-unlock")
                        return [START, STOP], ""
                    if unlock_entered and not guest.keys.called:
                        if cause == "fatal":
                            return [START, STOP], "Out of memory"
                        if cause == "premature-desktop":
                            return confirmed, ""
                        if cause == "premature-authenticated":
                            return [START, STOP, "nagi-init: release Login authenticated"], ""
                        if cause == "premature-committed":
                            return [START, STOP, "nagi-init: release Login session committed"], ""
                        return [START, STOP], ""
                    if guest.keys.call_count == 1:
                        interrupt("serial")
                        if cause == "missing-login":
                            return [START, STOP, DESKTOP_READY], ""
                        if cause == "duplicate-login":
                            return confirmed + COMPLETE_LOGIN, ""
                        if cause == "reordered-login":
                            return [START, STOP, committed, authenticated, DESKTOP_READY], ""
                        if cause == "replace-history" and (
                            phase == "serial" or (phase == "desktop" and flow.shot.called)
                        ):
                            return ["replacement trace", *confirmed], ""
                    if cause == "replace-history" and guest.keys.call_count == 2 and (
                        phase == "notes" or (phase == "final" and guest.stop.called)
                    ):
                        return [START, STOP, "replacement trace"], ""
                    if cause == "revoked" and (
                        (phase == "desktop" and flow.shot.called)
                        or (phase == "notes" and guest.keys.call_count == 2)
                        or (phase == "final" and guest.stop.called)
                    ):
                        return confirmed + ["nagi-init: release Login revoked stage=after_app"], ""
                    return confirmed, ""

                def shot(_guest, name, _step):
                    interrupt(name.removeprefix("post-stop-"))
                    return "notes" if name == "post-stop-notes" else "desktop"

                guest.serial_snapshot.side_effect = snapshot
                guest.type.side_effect = type_unlock
                flow = Mock(bundle=root, password="test placeholder", samples=dict.fromkeys(APPS, 1.0),
                            reopened={"notes": "notes"})
                flow.shot.side_effect = shot
                with patch("run_main_image_baseline.verify_bundle",
                           return_value=dict.fromkeys(BUNDLE_FILES, digest)), patch(
                    "run_main_image_baseline.with_workload", return_value=WorkloadArchive("2" * 64, digest),
                ), patch("run_main_image_baseline.sha256_file", return_value=digest), patch(
                    "run_main_image_baseline.Baseline", return_value=flow,
                ), patch("run_main_image_baseline.TimedGuest", return_value=guest), patch(
                    "run_main_image_baseline.time.monotonic", side_effect=lambda: clock,
                ), patch("run_main_image_baseline.saved_text",
                         return_value=dict.fromkeys(("notes", "calendar", "files"), True)) as readback:
                    result = run(root, root / "worker", root / "result", "en", "1" * 40)
                self.assertEqual(guest.keys.call_count, key_count)
                guest.stop.assert_called_once_with()
                self.assertIs(result["passed"], passed)
                if cause in ("replace-history", "missing-login", "reordered-login", "duplicate-login", "revoked"):
                    readback.assert_not_called()
                if cause in ("missing-login", "reordered-login", "duplicate-login"):
                    flow.shot.assert_not_called()
                if cause in ("none", "deadline"):
                    self.assertIs(result["desktop_continued_after_synthetic_stop"], passed)
                else:
                    self.assertEqual(result["error_type"], "FlowError")

    def test_bundle_receipt_cannot_combine_archive_hash_and_init_from_two_reads(self):
        with tempfile.TemporaryDirectory() as tmp:
            bundle = Path(tmp)
            archive = bundle / "initramfs.cpio"
            original = newc([("init", 0o100755, b"product")], {})
            changed = newc([("init", 0o100755, b"other init")], {})
            content = {
                "kernel.bzImage": b"kernel",
                "initramfs.cpio": original,
                "system.raw": b"system",
                "data-template.raw": b"data",
            }
            for name, data in content.items():
                (bundle / name).write_bytes(data)
            artifacts = {name: hashlib.sha256(data).hexdigest() for name, data in content.items()}
            artifacts["init"] = hashlib.sha256(b"other init").hexdigest()
            source = "1" * 40
            (bundle / "build.json").write_text(json.dumps(dict(artifacts, source=source)))
            file_digest = hashlib.file_digest

            def change_archive_after_hash(stream, algorithm):
                digest = file_digest(stream, algorithm)
                if Path(stream.name) == archive:
                    archive.write_bytes(changed)
                return digest

            with patch.object(hashlib, "file_digest", side_effect=change_archive_after_hash):
                with self.assertRaisesRegex(ValueError, "differs from the build receipt"):
                    verify_bundle(bundle, source)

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

    def test_verified_kernel_and_system_are_pinned_against_source_path_changes(self):
        source = "1" * 40
        content = {
            "kernel.bzImage": b"verified kernel",
            "initramfs.cpio": newc([("init", 0o100755, b"product")], {}),
            "system.raw": b"verified system",
            "data-template.raw": b"verified data template",
        }
        artifacts = {name: hashlib.sha256(data).hexdigest() for name, data in content.items()}
        artifacts["init"] = hashlib.sha256(b"product").hexdigest()

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "bundle"
            bundle.mkdir()
            for name, data in content.items():
                (bundle / name).write_bytes(data)
            (bundle / "build.json").write_text(json.dumps(dict(artifacts, source=source)))
            worker = root / "worker"
            worker.write_bytes(b"synthetic workload")

            verified = verify_bundle(bundle, source)
            assembled = with_workload(
                bundle, worker, root / "private-bundle", expected_cpio=verified["initramfs.cpio"],
            )
            self.assertEqual(assembled.workload_sha256, hashlib.sha256(worker.read_bytes()).hexdigest())
            pinned = root / "private-bundle"
            for name in ("kernel.bzImage", "system.raw"):
                self.assertFalse((pinned / name).is_symlink())
                self.assertEqual(sha256_file(pinned / name), verified[name])

            (bundle / "kernel.bzImage").write_bytes(b"changed kernel after preflight")
            (bundle / "system.raw").write_bytes(b"changed system after preflight")
            for name in ("kernel.bzImage", "system.raw"):
                self.assertEqual(sha256_file(pinned / name), verified[name])
