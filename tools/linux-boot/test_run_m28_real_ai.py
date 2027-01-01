"""Exercise the boot image assembly and read-only model drive without QEMU."""
import hashlib
from itertools import count, cycle
import json
import secrets
import shutil
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from boot_acceptance import _parse_newc_records
from build_main_image import newc
from m28_real_ai_evidence import APPS, CONTROL_ARGUMENT, CONTROL_READY, CONTROL_STOPPED, stage_model_disk
from run_main_image_baseline import with_workload
from run_main_image_flow import DESKTOP_READY, Flow, FlowError, qemu_argv
from run_m28_real_ai import (LOGIN_AUTHENTICATED, LOGIN_COMMITTED, READY, STOPPED,
                            MeasurementFlow, MeasurementGuest, run,
                            verify_bundle, verify_test_bundle)


class MeasurementRunTest(unittest.TestCase):
    def test_measurement_only_adds_one_read_only_disk(self):
        bundle = Path("/tmp/bundle")
        base = qemu_argv(bundle)
        guest = object.__new__(MeasurementGuest)
        argv = guest.launch_argv(bundle)
        self.assertEqual(argv[:-4], base)
        self.assertEqual(argv[-4:], [
            "-drive", "if=none,file=model.raw,format=raw,readonly=on,id=modeldisk",
            "-device", "virtio-blk-pci,drive=modeldisk",
        ])

    def test_live_boot_media_must_include_the_fixed_read_only_model(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            guest = object.__new__(MeasurementGuest)
            guest.run, guest.socket = root, root / "qmp.sock"
            bundle, model = root / "bundle", root / "fixed-model.raw"
            (root / "model.raw").symlink_to(model)
            disks = [{
                "device": device,
                "qdev": f"/pci/{device}",
                "inserted": {"file": str(path), "ro": readonly, "drv": "raw",
                             "backing_file_depth": 0},
            } for device, path, readonly in (
                ("systemdisk", bundle / "system.raw", True),
                ("datadisk", "data.raw", False),
                ("modeldisk", "model.raw", True),
            )]
            with patch("run_main_image_flow.query_block_devices", return_value=disks) as query:
                self.assertEqual(guest.boot_media(bundle, model=model), ["system", "data", "model"])
                query.assert_called_once_with(guest.socket)
                query.return_value = disks[:-1]
                with self.assertRaisesRegex(FlowError, "missing fixed.*boot media"):
                    guest.boot_media(bundle, model=model)
                for change in ({"file": "other.raw"}, {"ro": False}, {"backing_file_depth": 1}):
                    query.return_value = disks[:-1] + [{
                        **disks[-1], "inserted": {**disks[-1]["inserted"], **change},
                    }]
                    with self.assertRaisesRegex(FlowError, "boot media"):
                        guest.boot_media(bundle, model=model)

    def test_control_changes_only_the_test_kernel_argument(self):
        bundle = Path("/tmp/bundle")
        guest = object.__new__(MeasurementGuest)
        regular = guest.launch_argv(bundle)
        guest.control = True
        control = guest.launch_argv(bundle)
        argument = regular.index("-append") + 1
        self.assertEqual(control[argument], regular[argument] + " " + CONTROL_ARGUMENT)
        self.assertEqual(control[:argument] + control[argument + 1:],
                         regular[:argument] + regular[argument + 1:])

    def test_control_routes_to_no_model_assessment_and_marks_the_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            data = b"synthetic Data"
            (root / "data-template.raw").write_bytes(data)
            prepared = {"original_artifacts": {
                "data-template.raw": hashlib.sha256(data).hexdigest()}}
            with patch("run_m28_real_ai.prepare", return_value=prepared), patch(
                    "run_m28_real_ai.MeasurementFlow") as flow, patch(
                    "run_m28_real_ai.MeasurementGuest") as guest, patch(
                    "run_m28_real_ai.saved_text"), patch("run_m28_real_ai.assess") as real, patch(
                    "run_m28_real_ai.assess_control", return_value={"passed": True}) as control:
                flow.return_value.password = secrets.token_hex(12)
                guest.return_value.boot_media.return_value = ["system", "data", "model"]
                guest.return_value.process.returncode = 0
                guest.return_value.stop.return_value = True
                guest.return_value.lines.return_value = []
                out = root / "measure"
                report = run(root, root / "wrapper", root / "completion", root / "model",
                             out, "1" * 40, False, control=True)
            self.assertTrue(report["passed"])
            self.assertEqual(report["scope"], "test_only_guest_no_model_control")
            self.assertIsNone(report["engine"])
            self.assertIs(guest.call_args.kwargs["control"], True)
            real.assert_not_called()
            control.assert_called_once()

    def test_boot_arguments_must_match_the_reported_machine(self):
        guest = object.__new__(MeasurementGuest)
        bundle = Path("/tmp/bundle")
        for flag, wrong in (("-m", "4096"), ("-smp", "2")):
            args = qemu_argv(bundle)
            args[args.index(flag) + 1] = wrong
            with self.subTest(flag=flag), patch(
                    "run_m28_real_ai.TimedGuest.launch_argv", return_value=args):
                with self.assertRaisesRegex(ValueError, "measurement machine"):
                    guest.launch_argv(bundle)

    def test_partial_preflight_receipt_is_never_visible_at_the_final_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / "out"
            write_text = Path.write_text

            def interrupted_write(path, *args, **kwargs):
                write_text(path, '{"prepared":', encoding="utf-8")
                raise OSError("synthetic interrupted receipt write")

            with (patch("run_m28_real_ai.prepare", return_value={}),
                  patch.object(Path, "write_text", autospec=True, side_effect=interrupted_write),
                  self.assertRaisesRegex(OSError, "interrupted receipt write")):
                run(root, root / "wrapper", root / "completion", root / "model",
                    output, "1" * 40, True)
            self.assertEqual(list(output.iterdir()), [])

    def test_preflight_receipt_does_not_replace_an_existing_publication(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / "out"
            receipt = output / "result.json"
            original = b'{"existing":true}\n'

            def prepare_with_competing_receipt(*args, **kwargs):
                receipt.write_bytes(original)
                return {}

            with patch("run_m28_real_ai.prepare", side_effect=prepare_with_competing_receipt):
                with self.assertRaises(FileExistsError):
                    run(root, root / "wrapper", root / "completion", root / "model",
                        output, "1" * 40, True)
            self.assertEqual(receipt.read_bytes(), original)
            self.assertEqual(list(output.iterdir()), [receipt])

    def test_worker_failure_is_reported_without_waiting_for_a_success_marker(self):
        with tempfile.TemporaryDirectory() as tmp:
            guest = object.__new__(MeasurementGuest)
            guest.serial = Path(tmp) / "serial.log"
            guest.serial.write_text("nagi-m28-ai: failed stage=read-only-model errno=19\n")
            with self.assertRaisesRegex(FlowError, r"read-only-model.*19"):
                guest.lines()
            guest.serial.write_text("nagi-m28-ai: failed stage=not a stage errno=19\n")
            with self.assertRaisesRegex(FlowError, r"invalid failure marker"):
                guest.lines()

    def test_failure_progress_records_only_known_markers_and_sample_count(self):
        with tempfile.TemporaryDirectory() as tmp:
            guest = object.__new__(MeasurementGuest)
            guest.serial = Path(tmp) / "serial.log"
            guest.serial.write_text(
                "nagi-m28-ai: generation=started\n"
                "nagi-m28-ai: sample mem_available_kib=4000 engine_rss_kib=2000 output_bytes=20\n"
                "arbitrary guest output\n"
                "nagi-m28-ai: failed stage=engine-exited-early errno=0\n"
            )
            result = guest.failure_progress()
            self.assertTrue(result["generation_started"])
            self.assertFalse(result["exact_reap_marker"])
            self.assertEqual(result["generation_samples"], 1)
            self.assertNotIn("arbitrary", json.dumps(result))

    def test_failure_progress_distinguishes_login_commit_from_desktop_entry(self):
        with tempfile.TemporaryDirectory() as tmp:
            guest = object.__new__(MeasurementGuest)
            guest.serial = Path(tmp) / "serial.log"
            guest.serial.write_text(
                "NAGI_LINUX_OWNER_REGISTRATION_WAITING_FOR_INPUT\n"
                "NAGI_LINUX_OWNER_LANGUAGE_INPUT_ACCEPTED\n"
                "NAGI_LINUX_OWNER_LANGUAGE_CONFIRMED\n"
                "unrelated NAGI_LINUX_OWNER_LANGUAGE_FRAME_FAILED\n"
                "NAGI_LINUX_OWNER_LANGUAGE_FRAME_PRESENTED\n"
                "nagi-init: release Login authenticated\n"
                "nagi-init: release Login session committed\n"
                "nagi-init: release Desktop entered\n"
                "unrelated text containing nagi-init: release Desktop initial frame committed\n"
            )
            result = guest.failure_progress()
            self.assertEqual(result["desktop_startup"], {
                "registration_ready": True,
                "registration_language_input_accepted": True,
                "registration_language_confirmed": True,
                "registration_language_frame_failed": False,
                "registration_form_presented": True,
                "login_authenticated": True,
                "login_committed": True,
                "desktop_entered": True,
                "desktop_frame_committed": False,
            })
            self.assertNotIn("unrelated", json.dumps(result))

    def test_registration_denials_count_only_known_stages_and_discard_details(self):
        with tempfile.TemporaryDirectory() as tmp:
            guest = object.__new__(MeasurementGuest)
            guest.serial = Path(tmp) / "serial.log"
            guest.serial.write_text(
                "nagi-init: owner registration denied stage=c1-provision error=private-detail\n"
                "nagi-init: owner registration denied stage=c1-provision error=other-detail\n"
                "nagi-init: owner registration denied stage=account-store\n"
                "nagi-init: owner registration denied stage=account-store-extra\n"
                "unrelated nagi-init: owner registration denied stage=identity\n"
                "nagi-init: owner registration denied stage=console"
            )
            result = guest.failure_progress()
            self.assertEqual(result["registration_denials"], {
                "c1-provision": 2,
                "account-store": 1,
            })
            self.assertNotIn("detail", json.dumps(result))

    def test_measurement_serial_waits_for_complete_records(self):
        with tempfile.TemporaryDirectory() as tmp:
            guest = object.__new__(MeasurementGuest)
            guest.serial = Path(tmp) / "serial.log"
            guest.serial.write_bytes((READY + "\r\nnagi-m28-ai: failed stage=read-only").encode())
            self.assertEqual(guest.lines(), [READY])
            self.assertTrue(guest.failure_progress()["generation_started"])

            with guest.serial.open("ab") as stream:
                stream.write(b"-model errno=19\r\n")
            with self.assertRaisesRegex(FlowError, r"read-only-model.*19"):
                guest.lines()

            guest.serial.write_text(READY)
            self.assertFalse(guest.failure_progress()["generation_started"])

    def test_final_serial_keeps_unterminated_failures_without_promoting_success(self):
        with tempfile.TemporaryDirectory() as tmp:
            guest = object.__new__(MeasurementGuest)
            guest.serial = Path(tmp) / "serial.log"
            for failure in (
                "[   2.0] Kernel panic - not syncing: fixture",
                "nagi-init: startup failed",
                "nagi-init: release Login revoked stage=fixture",
                "Out of memory: killed process",
            ):
                with self.subTest(failure=failure):
                    guest.serial.write_text(f"{READY}\n{failure}")
                    self.assertEqual(guest.lines(), [READY])
                    self.assertEqual(guest.lines(final=True), [READY, failure])
            guest.serial.write_text(f"{READY}\n{STOPPED}")
            self.assertEqual(guest.lines(final=True), [READY])
            guest.serial.write_text(f"{READY}\nnagi-m28-ai: failed stage=engine-exited-early errno=0")
            with self.assertRaisesRegex(FlowError, "engine-exited-early"):
                guest.lines(final=True)

    def test_wait_rejects_unterminated_failure_after_complete_measurement_marker(self):
        guest = object.__new__(MeasurementGuest)
        guest.process = Mock()
        guest.process.poll.return_value = None
        with tempfile.TemporaryDirectory() as tmp:
            guest.serial = Path(tmp) / "serial.log"
            for marker in (READY, STOPPED, CONTROL_READY, CONTROL_STOPPED):
                for failure, error in (
                    ("Kernel panic - not syncing: fixture", "boot failure"),
                    ("Out of memory: killed process", "out-of-memory"),
                    ("nagi-init: release Login revoked stage=fixture", "Login revocation"),
                    ("nagi-m28-ai: failed stage=engine-exited-early errno=0", "engine-exited-early"),
                ):
                    with self.subTest(marker=marker, failure=failure):
                        guest.serial.write_text(f"{marker}\n{failure}")
                        with self.assertRaisesRegex(FlowError, error):
                            guest.wait_for(marker, 1)

    def test_guest_cleanup_does_not_hide_the_primary_startup_failure(self):
        for startup_fails, returncode in ((False, 0), (True, -9), (True, None)):
            with (self.subTest(startup_fails=startup_fails, returncode=returncode),
                  tempfile.TemporaryDirectory() as tmp):
                root = Path(tmp)
                data = b"fixture template"
                (root / "data-template.raw").write_bytes(data)
                flow = Mock(bundle=root, password="fixture text", samples={})
                flow.registration_screenshots.return_value = {"account_form": True}
                if startup_fails:
                    flow.first_boot.side_effect = FlowError("Desktop frame not observed")
                guest = Mock()
                guest.boot_media.return_value = ["system", "data", "model"]

                def stop():
                    guest.process.returncode = returncode
                    raise FileNotFoundError("serial snapshot unavailable")

                guest.stop.side_effect = stop
                guest.failure_progress.return_value = {"generation_started": True}
                with patch("run_m28_real_ai.prepare", return_value={
                    "original_artifacts": {"data-template.raw": hashlib.sha256(data).hexdigest()},
                }), patch("run_m28_real_ai.MeasurementFlow", return_value=flow), patch(
                    "run_m28_real_ai.MeasurementGuest", return_value=guest
                ), patch("run_m28_real_ai.saved_text") as saved_text:
                    report = run(root, root / "wrapper", root / "completion", root / "model",
                                 root / "out", "1" * 40, False)
                self.assertFalse(report["passed"])
                saved_text.assert_not_called()
                self.assertEqual(report["guest_cleanup_error_type"], "FileNotFoundError")
                if returncode is None:
                    self.assertNotIn("qemu_returncode", report)
                else:
                    self.assertEqual(report["qemu_returncode"], returncode)
                if startup_fails:
                    self.assertEqual(report["error_type"], "FlowError")
                    self.assertEqual(report["error"], "Desktop frame not observed")
                else:
                    self.assertEqual(report["error_type"], "FileNotFoundError")
                self.assertEqual(report["failure_progress"]["registration_screenshots"],
                                 {"account_form": True})
                self.assertNotIn("serial snapshot unavailable", json.dumps(report))

    def test_requires_successful_qemu_exit_before_accepting_measurements(self):
        for exit_code, stop_acknowledged, use_control in (
            (0, True, False), (0, False, False), (0, False, True),
            (1, False, False), (-9, False, False), (None, False, False),
        ):
            with (self.subTest(exit_code=exit_code, stop_acknowledged=stop_acknowledged, control=use_control),
                  tempfile.TemporaryDirectory() as tmp):
                root = Path(tmp)
                data = b"fixture template"
                (root / "data-template.raw").write_bytes(data)
                flow = Mock(bundle=root, password="fixture text", samples={})
                flow.registration_screenshots.return_value = {}
                guest = Mock()
                guest.lines.return_value = []
                guest.boot_media.return_value = ["system", "data", "model"]
                guest.process.returncode = exit_code
                guest.stop.return_value = stop_acknowledged
                guest.failure_progress.return_value = {}
                with patch("run_m28_real_ai.prepare", return_value={
                    "original_artifacts": {"data-template.raw": hashlib.sha256(data).hexdigest()},
                }), patch("run_m28_real_ai.MeasurementFlow", return_value=flow), patch(
                    "run_m28_real_ai.MeasurementGuest", return_value=guest,
                ), patch("run_m28_real_ai.saved_text") as readback, patch(
                    "run_m28_real_ai.assess", return_value={"passed": True},
                ) as assess, patch("run_m28_real_ai.assess_control", return_value={"passed": True}) as assess_control:
                    report = run(root, root / "wrapper", root / "completion", root / "model",
                                 root / "out", "1" * 40, False, control=use_control)
                guest.stop.assert_called_once()
                self.assertIs(report["qemu_clean_stop"], stop_acknowledged)
                accepted = exit_code == 0 and stop_acknowledged
                self.assertIs(report["passed"], accepted)
                assess_control.assert_not_called()
                if exit_code is None:
                    self.assertNotIn("qemu_returncode", report)
                else:
                    self.assertEqual(report["qemu_returncode"], exit_code)
                guest.boot_media.assert_called_once_with(root, model=root / "out" / "model.raw")
                self.assertEqual(report["boot_media"], ["system", "data", "model"])
                if accepted:
                    readback.assert_called_once()
                    assess.assert_called_once()
                else:
                    readback.assert_not_called()
                    assess.assert_not_called()
                    expected = ("QMP did not acknowledge" if exit_code == 0
                                else "QEMU did not exit successfully")
                    self.assertIn(expected, report["error"])

    def test_final_guest_failure_prevents_data_readback(self):
        for final_failure, error in (
            ("Kernel panic - not syncing: fixture", "boot failure"),
            ("nagi-init: startup failed", "boot failure"),
            ("Out of memory: fixture", "out-of-memory"),
            ("nagi-init: release Login revoked stage=fixture", "Login revocation"),
        ):
            with self.subTest(final_failure=final_failure), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                template = b"fixture template"
                (root / "data-template.raw").write_bytes(template)
                flow = Mock(bundle=root, password="fixture text", samples={})
                flow.registration_screenshots.return_value = {}
                guest = Mock()
                guest.boot_media.return_value = ["system", "data", "model"]
                guest.process.returncode = 0
                guest.stop.return_value = True
                guest.lines.return_value = [READY, STOPPED, final_failure]
                guest.failure_progress.return_value = {}
                with patch("run_m28_real_ai.prepare", return_value={
                    "original_artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                }), patch("run_m28_real_ai.MeasurementFlow", return_value=flow), patch(
                    "run_m28_real_ai.MeasurementGuest", return_value=guest,
                ), patch("run_m28_real_ai.saved_text") as readback:
                    report = run(root, root / "wrapper", root / "completion", root / "model",
                                 root / "out", "1" * 40, False)

                guest.stop.assert_called_once()
                guest.lines.assert_called_once_with(final=True)
                readback.assert_not_called()
                self.assertFalse(report["passed"])
                self.assertIn(error, report["error"])

    def test_final_serial_must_preserve_samples_credited_to_app_frames(self):
        sample = "nagi-m28-ai: sample mem_available_kib=4000 engine_rss_kib=2000 output_bytes=20"
        for fault in (None, "replace sample", "truncate history"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                template = b"fixture template"
                (root / "data-template.raw").write_bytes(template)
                flow = MeasurementFlow(root, root / "out/evidence", "en")
                guest = Mock(run=root, last=b"desktop", input_started=time.monotonic())
                guest.process.poll.return_value = None
                guest.process.returncode = 0
                guest.stop.return_value = True
                guest.boot_media.return_value = ["system", "data", "model"]
                guest.screen.return_value = b"first frame"
                guest.failure_progress.return_value = {}
                observed = [READY, sample]
                final = [*observed, STOPPED]
                if fault == "replace sample":
                    final[1] = sample.replace("4000", "3900")
                elif fault == "truncate history":
                    final = [READY, STOPPED]
                guest.lines.side_effect = [[READY], observed, observed, final]
                with patch("run_m28_real_ai.prepare", return_value={
                    "original_artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                }), patch("run_m28_real_ai.MeasurementFlow", return_value=flow), patch(
                    "run_m28_real_ai.MeasurementGuest", return_value=guest,
                ), patch.object(
                    flow, "first_boot", side_effect=lambda active: flow.shot(active, "notes-empty", "Notes open"),
                ), patch.object(flow, "confirm_after_reap", return_value=True), patch.object(
                    Flow, "shot", return_value=b"settled view",
                ), patch("run_m28_real_ai.saved_text") as readback, patch(
                    "run_m28_real_ai.assess", return_value={"passed": True},
                ) as assess:
                    report = run(root, root / "wrapper", root / "completion", root / "model",
                                 root / "out", "1" * 40, False)
                guest.stop.assert_called_once()
                if fault:
                    self.assertFalse(report["passed"])
                    self.assertIn("serial history changed", report["error"])
                    readback.assert_not_called()
                    assess.assert_not_called()
                else:
                    self.assertTrue(report["passed"])
                    readback.assert_called_once()
                    assess.assert_called_once()

    def test_stopped_serial_preserves_the_post_reap_login_observed_before_notes(self):
        for fault in (None, "before Unlock", "before Notes", "after shutdown",
                      "second Login before Notes", "second Login after shutdown"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                template = b"fixture template"
                (root / "data-template.raw").write_bytes(template)
                flow = MeasurementFlow(root, root / "out/evidence", "en")
                flow.reopened = {"notes": b"persisted Notes"}
                flow.shot = Mock(side_effect=[b"Desktop", b"persisted Notes"])
                initial = [READY, STOPPED]
                login = [
                    *initial,
                    LOGIN_AUTHENTICATED,
                    LOGIN_COMMITTED,
                    DESKTOP_READY,
                ]
                observed_before_notes = initial if fault == "before Notes" else login
                stopped = initial if fault == "after shutdown" else [*login, "shutdown complete"]
                observed_after_notes = login
                if fault == "second Login before Notes":
                    observed_before_notes = [*login, *login[len(initial):]]
                    observed_after_notes = observed_before_notes
                    stopped = [*observed_after_notes, "shutdown complete"]
                if fault == "second Login after shutdown":
                    stopped = [*login, *login[len(initial):], "shutdown complete"]
                guest = Mock()
                guest.process.poll.return_value = None
                guest.process.returncode = 0
                guest.stop.return_value = True
                guest.lines.side_effect = [initial, initial, observed_before_notes, observed_after_notes, stopped]
                observed_reap = [*initial, STOPPED] if fault == "before Unlock" else initial
                guest.wait_for.side_effect = [observed_reap, login]
                guest.boot_media.return_value = ["system", "data", "model"]
                guest.failure_progress.return_value = {}
                with patch("run_m28_real_ai.prepare", return_value={
                    "original_artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                }), patch("run_m28_real_ai.MeasurementFlow", return_value=flow), patch(
                    "run_m28_real_ai.MeasurementGuest", return_value=guest,
                ), patch.object(flow, "first_boot"), patch(
                    "run_m28_real_ai.saved_text",
                ) as readback, patch(
                    "run_m28_real_ai.assess", side_effect=lambda *args: {"passed": args[-1]},
                ) as assess:
                    report = run(root, root / "wrapper", root / "completion", root / "model",
                                 root / "out", "1" * 40, False)
                guest.stop.assert_called_once()
                if fault:
                    self.assertFalse(report["passed"])
                    error = ("unexpected Login publication" if fault.startswith("second Login")
                             else "post-reap serial history changed")
                    self.assertIn(error, report["error"])
                    expected_keys = {"before Unlock": 0, "before Notes": 1, "after shutdown": 2,
                                     "second Login before Notes": 1, "second Login after shutdown": 2}
                    self.assertEqual(guest.keys.call_count, expected_keys[fault])
                    if fault == "before Unlock":
                        guest.type.assert_not_called()
                    readback.assert_not_called()
                    assess.assert_not_called()
                else:
                    self.assertTrue(report["passed"])
                    readback.assert_called_once()
                    assess.assert_called_once()

    def test_media_mismatch_stops_guest_before_any_measurement(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            template = b"fixture template"
            (root / "data-template.raw").write_bytes(template)
            flow = Mock(bundle=root, password="fixture text", samples={})
            flow.registration_screenshots.return_value = {}
            guest = Mock()
            guest.boot_media.side_effect = FlowError("boot media differs")
            guest.process.returncode = 0
            guest.failure_progress.return_value = {}
            with patch("run_m28_real_ai.prepare", return_value={
                "original_artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
            }), patch("run_m28_real_ai.MeasurementFlow", return_value=flow), patch(
                "run_m28_real_ai.MeasurementGuest", return_value=guest,
            ):
                report = run(root, root / "wrapper", root / "completion", root / "model",
                             root / "out", "1" * 40, False)
            guest.stop.assert_called_once()
            flow.first_boot.assert_not_called()
            self.assertFalse(report["passed"])
            self.assertEqual(report["error"], "boot media differs")

    def test_failure_receipt_names_the_stage_without_copying_value_error_text(self):
        cases = {
            "final_serial": "verify_post_reap_history",
            "data_readback": "saved_text",
            "assessment": "assess",
        }
        detail = "private fixture diagnostic"
        for stage, source in cases.items():
            with self.subTest(stage=stage), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                template = b"fixture template"
                (root / "data-template.raw").write_bytes(template)
                flow = Mock(bundle=root, samples={})
                flow.password = "fixture text"
                flow.registration_screenshots.return_value = {}
                guest = Mock()
                guest.lines.return_value = []
                guest.boot_media.return_value = ["system", "data", "model"]
                guest.process.returncode = 0
                guest.stop.return_value = True
                guest.failure_progress.return_value = {}
                if source == "verify_post_reap_history":
                    flow.verify_post_reap_history.side_effect = ValueError(detail)
                with (patch("run_m28_real_ai.prepare", return_value={
                          "original_artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                      }),
                      patch("run_m28_real_ai.MeasurementFlow", return_value=flow),
                      patch("run_m28_real_ai.MeasurementGuest", return_value=guest),
                      patch("run_m28_real_ai.saved_text",
                            side_effect=ValueError(detail) if source == "saved_text" else None),
                      patch("run_m28_real_ai.assess",
                            side_effect=ValueError(detail) if source == "assess" else None)):
                    report = run(root, root / "wrapper", root / "completion", root / "model",
                                 root / "out", "1" * 40, False)
                self.assertFalse(report["passed"])
                self.assertEqual(report["error_type"], "ValueError")
                self.assertEqual(report.get("failure_stage"), stage)
                self.assertNotIn(detail, (root / "out/result.json").read_text())
                self.assertTrue(report["qemu_clean_stop"])
                guest.stop.assert_called_once_with()

    def test_evidence_cleanup_failure_preserves_the_primary_outcome(self):
        for cleanup in ("data.raw", "model.raw", "scan_error", "secret_found", "clean_scan"):
            for boot_fails in (False, True):
                with self.subTest(cleanup=cleanup, boot_fails=boot_fails), tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    template = b"fixture template"
                    (root / "data-template.raw").write_bytes(template)
                    output = root / "out"
                    private = output / "evidence/run"
                    guest = Mock()
                    guest.lines.return_value = []
                    guest.process.returncode = 0
                    guest.stop.return_value = True
                    guest.boot_media.return_value = ["system", "data", "model"]
                    guest.failure_progress.return_value = {}
                    flow = Mock(bundle=root, password="fixture text", samples={})
                    flow.registration_screenshots.return_value = {}
                    if boot_fails:
                        guest.boot_media.side_effect = FlowError(flow.password)
                    medium = cleanup if cleanup.endswith(".raw") else None
                    original_unlink = Path.unlink

                    def unlink(path, *args, **kwargs):
                        if medium is not None and path == private / medium:
                            raise PermissionError("synthetic private cleanup failure")
                        return original_unlink(path, *args, **kwargs)

                    with (patch("run_m28_real_ai.prepare", return_value={
                              "original_artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                          }), patch("run_m28_real_ai.MeasurementGuest", return_value=guest),
                          patch("run_m28_real_ai.MeasurementFlow", return_value=flow),
                          patch("run_m28_real_ai.saved_text"),
                          patch("run_m28_real_ai.assess", return_value={"passed": True}),
                          patch("run_m28_real_ai.scrub_secret",
                                return_value=cleanup == "secret_found",
                                side_effect=(PermissionError("synthetic evidence scan failure")
                                             if cleanup == "scan_error" else None)) as scrub,
                          patch.object(Path, "unlink", autospec=True, side_effect=unlink)):
                        report = run(root, root / "wrapper", root / "completion", root / "model",
                                     output, "1" * 40, False)
                    guest.stop.assert_called_once_with()
                    if cleanup == "clean_scan" and not boot_fails:
                        self.assertTrue(report["passed"])
                        self.assertNotIn("evidence_secret_scrubbed", report)
                        continue
                    self.assertFalse(report["passed"])
                    cleanup_stage = "evidence_scrub" if medium is None else "media_cleanup"
                    self.assertEqual(report["failure_stage"], "boot_media" if boot_fails else cleanup_stage)
                    primary_error_type = "FlowError" if boot_fails else None
                    if cleanup == "secret_found":
                        primary_error_type = primary_error_type or "secret_scrubbed"
                    self.assertEqual(report.get("error_type"), primary_error_type)
                    receipt = (output / "result.json").read_text()
                    self.assertEqual(json.loads(receipt), report)
                    self.assertNotIn(flow.password, receipt)
                    if medium is None:
                        scrub.assert_called_once_with(output / "evidence", flow.password)
                        if cleanup == "scan_error":
                            self.assertEqual(report["evidence_scrub_error_type"], "PermissionError")
                        elif cleanup == "secret_found":
                            self.assertIs(report["evidence_secret_scrubbed"], True)
                        else:
                            self.assertNotIn("evidence_secret_scrubbed", report)
                        self.assertEqual(list(private.iterdir()), [])
                    else:
                        scrub.assert_not_called()
                        self.assertEqual(report["media_cleanup_error_types"], {medium: "PermissionError"})
                        self.assertEqual({entry.name for entry in private.iterdir()}, {medium})

    def test_assessment_rejection_records_stage_without_an_exception(self):
        for control in (False, True):
            with self.subTest(control=control), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                template = b"fixture template"
                (root / "data-template.raw").write_bytes(template)
                if control:
                    lines = [CONTROL_READY, *[
                        "nagi-m28-control: sample mem_available_kib=800" for _ in APPS
                    ], CONTROL_STOPPED]
                    first_sample = 1
                else:
                    lines = ["nagi-m28-ai: memory phase=before-load mem_available_kib=1200", READY, *[
                        f"nagi-m28-ai: sample mem_available_kib=800 engine_rss_kib=200 output_bytes={i}"
                        for i in range(1, len(APPS) + 1)
                    ], STOPPED, "nagi-m28-ai: memory phase=after-reap mem_available_kib=1100"]
                    first_sample = 2
                flow = Mock(bundle=root, password="fixture text", samples={
                    app: (index, 0.25, 0.75) for index, app in enumerate(APPS, first_sample)
                })
                flow.confirm_after_reap.return_value = True
                guest = Mock()
                guest.lines.return_value = lines
                guest.boot_media.return_value = ["system", "data", "model"]
                guest.process.returncode = 0
                guest.stop.return_value = True
                with (patch("run_m28_real_ai.prepare", return_value={
                          "original_artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                      }), patch("run_m28_real_ai.MeasurementFlow", return_value=flow),
                      patch("run_m28_real_ai.MeasurementGuest", return_value=guest),
                      patch("run_m28_real_ai.saved_text", return_value={"notes": True, "calendar": True})):
                    report = run(root, root / "wrapper", root / "completion", root / "model",
                                 root / "out", "1" * 40, False, control=control)
                receipt = json.loads((root / "out/result.json").read_text())
                self.assertFalse(report["passed"])
                self.assertEqual(receipt["stored"], {"notes": True, "calendar": True, "files": False})
                self.assertNotIn("error_type", receipt)
                self.assertEqual(receipt.get("failure_stage"), "assessment")

    def test_measurement_and_readback_require_the_original_data_file(self):
        file_digest = hashlib.file_digest
        for replaced_at in (None, "initial-hash", "boot-media", "stop", "readback"):
            with self.subTest(replaced_at=replaced_at), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                template = b"fixture template"
                (root / "data-template.raw").write_bytes(template)
                output = root / "out"
                data = output / "evidence" / "run" / "data.raw"

                def replace_data(_path=None, *, expected_identity=None):
                    if expected_identity is not None:
                        self.assertEqual(data.stat().st_ino, expected_identity.st_ino)
                    replacement = data.with_suffix(".replacement")
                    replacement.write_bytes(template)
                    replacement.replace(data)

                def digest(file, algorithm):
                    observed = file_digest(file, algorithm)
                    if replaced_at == "initial-hash" and Path(file.name) == data:
                        replace_data()
                    return observed

                flow = Mock(bundle=root, password="fixture text", samples={})
                flow.registration_screenshots.return_value = {}
                guest = Mock()
                guest.lines.return_value = []
                guest.boot_media.return_value = ["system", "data", "model"]
                guest.process.returncode = 0
                guest.stop.return_value = True
                guest.failure_progress.return_value = {}
                def report_boot_media(*_args, **_kwargs):
                    replace_data()
                    return ["system", "data", "model"]

                if replaced_at == "boot-media":
                    guest.boot_media.side_effect = report_boot_media
                if replaced_at == "stop":
                    def stop_after_replacing_data():
                        replace_data()
                        return True

                    guest.stop.side_effect = stop_after_replacing_data
                with patch("run_m28_real_ai.prepare", return_value={
                    "original_artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                }), patch("run_m28_real_ai.MeasurementFlow", return_value=flow), patch.object(
                    hashlib, "file_digest", side_effect=digest,
                ), patch(
                    "run_m28_real_ai.MeasurementGuest", return_value=guest,
                ) as launch_guest, patch(
                    "run_m28_real_ai.saved_text",
                    side_effect=replace_data if replaced_at == "readback" else None,
                ) as readback, patch(
                    "run_m28_real_ai.assess", return_value={"passed": True},
                ) as assess:
                    report = run(root, root / "wrapper", root / "completion", root / "model",
                                 output, "1" * 40, False)
                self.assertIs(report["passed"], replaced_at is None)
                before_launch = replaced_at == "initial-hash"
                before_operations = before_launch or replaced_at == "boot-media"
                self.assertEqual(launch_guest.call_count, 0 if before_launch else 1)
                self.assertIs(report["guest_started"], not before_launch)
                self.assertEqual(flow.first_boot.call_count, 0 if before_operations else 1)
                self.assertEqual(readback.call_count, 0 if before_operations or replaced_at == "stop" else 1)
                if before_operations:
                    self.assertNotIn("boot_media", report)
                self.assertEqual(assess.call_count, 1 if replaced_at is None else 0)
                if replaced_at is not None:
                    self.assertIn("original Data copy was replaced", report["error"])

    def test_stopped_data_readback_checks_the_file_before_offline_inspection(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            template = b"fixture template"
            (root / "data-template.raw").write_bytes(template)
            output = root / "out"
            data = output / "evidence" / "run" / "data.raw"
            flow = Mock(bundle=root, password="fixture text", samples={})
            flow.registration_screenshots.return_value = {}
            guest = Mock()
            guest.boot_media.return_value = ["system", "data", "model"]
            guest.process.returncode = 0
            guest.stop.return_value = True
            guest.failure_progress.return_value = {}

            def final_serial(*, final):
                self.assertTrue(final)
                data.rename(data.with_suffix(".original"))
                data.write_bytes(template)
                return []

            guest.lines.side_effect = final_serial
            with (
                patch("run_m28_real_ai.prepare", return_value={
                    "original_artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                }),
                patch("run_m28_real_ai.MeasurementFlow", return_value=flow),
                patch("run_m28_real_ai.MeasurementGuest", return_value=guest),
                patch("main_image_data.subprocess.run", return_value=Mock(returncode=4)) as inspect,
                patch("run_m28_real_ai.assess") as assess,
            ):
                report = run(root, root / "wrapper", root / "completion", root / "model",
                             output, "1" * 40, False)

            self.assertFalse(report["passed"])
            self.assertTrue(report["qemu_clean_stop"])
            self.assertEqual(report["failure_stage"], "data_readback")
            self.assertEqual(report["error_type"], "DataError")
            inspect.assert_not_called()
            assess.assert_not_called()

    def test_registration_screenshots_expose_only_fixed_capture_flags(self):
        flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
        guest = Mock()
        guest.settle.side_effect = [b"language image", b"form image", FlowError("capture failed")]
        flow.shot(guest, "language", "language selection")
        flow.shot(guest, "create-account", "create account form")
        with self.assertRaisesRegex(FlowError, "capture failed"):
            flow.shot(guest, "create-account-filled", "form not captured")
        self.assertEqual(flow.registration_screenshots(), {
            "language_selection": True,
            "account_form": True,
            "filled_account_form": False,
            "unlock_candidate": False,
        })

    def test_registration_form_waits_for_the_release_language_frame(self):
        flow = object.__new__(MeasurementFlow)
        guest = Mock()
        frame = "NAGI_LINUX_OWNER_LANGUAGE_FRAME_PRESENTED"
        with patch.object(Flow, "shot", return_value=b"account form") as capture:
            guest.wait_for.side_effect = FlowError("owner form frame not presented")
            with self.assertRaisesRegex(FlowError, "owner form frame not presented"):
                flow.shot(guest, "create-account", "create owner")
            capture.assert_not_called()
            guest.wait_for.assert_called_once_with(frame, 120)

            guest.wait_for.side_effect = None
            self.assertEqual(flow.shot(guest, "create-account", "create owner"), b"account form")
            capture.assert_called_once_with(guest, "create-account", "create owner")

    def test_unchanged_registration_frame_refuses_the_initial_unlock_input(self):
        flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
        guest = Mock()
        guest.process.poll.return_value = None
        guest.lines.return_value = [READY]
        with patch.object(Flow, "shot", side_effect=[b"filled form", b"filled form", b"unlock"]):
            flow.shot(guest, "create-account-filled", "filled form")
            with self.assertRaisesRegex(FlowError, "registration form did not change"):
                flow.unlock(guest, "after registration")
            guest.type.assert_not_called()

            flow.unlock(guest, "after registration")
            guest.type.assert_called_once_with(flow.password)
            guest.wait_for.assert_called_once_with(DESKTOP_READY, 120, serial_before_submit=[READY])

    def test_desktop_wait_requires_an_exact_marker_after_submission(self):
        guest = object.__new__(MeasurementGuest)
        guest.process = Mock()
        guest.process.poll.return_value = None
        guest.lines = Mock(side_effect=[
            [DESKTOP_READY],
            [DESKTOP_READY, "unrelated " + DESKTOP_READY],
            [DESKTOP_READY, "unrelated " + DESKTOP_READY,
             "nagi-init: release Login authenticated",
             "nagi-init: release Login session committed", DESKTOP_READY],
        ])
        with patch("run_m28_real_ai.time.sleep"):
            guest.wait_for(DESKTOP_READY, 120, serial_before_submit=[DESKTOP_READY])
        self.assertEqual(guest.lines.call_count, 3)

    def test_desktop_frame_without_an_ordered_release_login_is_rejected(self):
        guest = object.__new__(MeasurementGuest)
        guest.process = Mock()
        guest.process.poll.return_value = None
        authenticated = "nagi-init: release Login authenticated"
        committed = "nagi-init: release Login session committed"
        for history in (
            [authenticated, committed, DESKTOP_READY],
            [DESKTOP_READY, committed, authenticated, DESKTOP_READY],
            [DESKTOP_READY, authenticated, committed, DESKTOP_READY,
             authenticated, committed, DESKTOP_READY],
        ):
            with self.subTest(history=history):
                guest.lines = Mock(return_value=history)
                after = history.index(DESKTOP_READY) if len(history) == 3 else 1
                with self.assertRaisesRegex(FlowError, "without ordered Login authentication"):
                    guest.wait_for(DESKTOP_READY, 120, serial_before_submit=history[:after])

    def test_desktop_wait_rejects_fatal_exit_or_late_observation_during_serial_read(self):
        for fault, error in (
            ("oom", "out-of-memory"),
            ("exit", "QEMU exited"),
            ("deadline", "timed out"),
            (None, None),
        ):
            with self.subTest(fault=fault):
                guest = object.__new__(MeasurementGuest)
                guest.process = Mock()
                guest.process.poll.return_value = None
                now = 0

                def read_serial(*, final=False):
                    self.assertTrue(final)
                    nonlocal now
                    lines = [
                        "nagi-init: release Login authenticated",
                        "nagi-init: release Login session committed",
                        DESKTOP_READY,
                    ]
                    if fault == "oom":
                        lines.append("kernel: Out of memory: Killed process")
                    if fault == "exit":
                        guest.process.poll.return_value = 0
                    now = 3 if fault == "deadline" else 2.9
                    return lines

                guest.lines = Mock(side_effect=read_serial)
                with patch("run_m28_real_ai.time.monotonic", side_effect=lambda: now):
                    if error:
                        with self.assertRaisesRegex(FlowError, error):
                            guest.wait_for(DESKTOP_READY, 3)
                    else:
                        guest.wait_for(DESKTOP_READY, 3)
                guest.lines.assert_called_once()

    def test_desktop_wait_reports_the_current_login_rejection_without_serial_text(self):
        guest = object.__new__(MeasurementGuest)
        guest.process = Mock()
        guest.process.poll.return_value = None
        guest.lines = Mock(side_effect=[
            ["nagi-init: release Login authentication denied",
             "unrelated: nagi-init: release Login authentication denied"],
            ["nagi-init: release Login authentication denied",
             "unrelated: nagi-init: release Login authentication denied",
             "nagi-init: release Login session rejected stage=commit"],
        ])
        with patch("run_m28_real_ai.time.sleep"):
            with self.assertRaisesRegex(FlowError, r"Login session rejected at commit"):
                guest.wait_for(
                    DESKTOP_READY, 120,
                    serial_before_submit=["nagi-init: release Login authentication denied"],
                )
        self.assertEqual(guest.lines.call_count, 2)

    def test_unlock_wait_refuses_serial_replacement_after_submission(self):
        login = [
            "nagi-init: release Login authenticated",
            "nagi-init: release Login session committed",
            DESKTOP_READY,
        ]
        for after_reap in (False, True):
            history = [DESKTOP_READY, STOPPED] if after_reap else ["Unlock visible"]
            event = "waiting for Login"
            for fault in (None, "before-submit-prefix", "after-submit-prefix"):
                with self.subTest(after_reap=after_reap, fault=fault):
                    guest = object.__new__(MeasurementGuest)
                    guest.process = Mock()
                    guest.process.poll.return_value = None
                    guest.type = Mock()
                    guest.keys = Mock()
                    if fault == "before-submit-prefix":
                        final = ["replacement", *history[1:], event, *login]
                    elif fault == "after-submit-prefix":
                        final = [*history, "replacement", *login]
                    else:
                        final = [*history, event, *login]
                    guest.lines = Mock(side_effect=[history, history, [*history, event], final])
                    flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
                    with patch("run_m28_real_ai.time.sleep"):
                        if fault:
                            with self.assertRaisesRegex(FlowError, "serial history changed after Unlock"):
                                flow._submit_unlock(guest, after_reap=after_reap)
                        else:
                            flow._submit_unlock(guest, after_reap=after_reap)
                    guest.keys.assert_called_once_with("ret")

    def test_post_reap_login_waits_for_a_new_frame_before_opening_notes(self):
        flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
        flow.password = "fixture text"
        flow.reopened = {"notes": b"persisted note"}
        flow.shot = Mock(side_effect=[b"desktop", b"persisted note"])
        guest = Mock()
        guest.process.poll.return_value = None
        guest.lines.return_value = [DESKTOP_READY, STOPPED]

        def wait(marker, timeout, **options):
            if marker == DESKTOP_READY:
                self.assertEqual(options, {"serial_before_submit": [DESKTOP_READY, STOPPED]})
                guest.keys.assert_called_once_with("ret")
                flow.shot.assert_not_called()
            return list(guest.lines.return_value)

        guest.wait_for.side_effect = wait
        self.assertTrue(flow.confirm_after_reap(guest))
        self.assertEqual(guest.wait_for.call_count, 2)

    def test_post_reap_notes_requires_health_after_both_frame_reads(self):
        for failed_frame, expected_keys in (("post-stop-desktop", 1), ("post-stop-notes", 2)):
            for fault, error in (("oom", "out-of-memory"), ("exit", "QEMU exited")):
                with self.subTest(frame=failed_frame, fault=fault):
                    flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
                    flow.password = "fixture text"
                    flow.reopened = {"notes": b"persisted note"}
                    guest = Mock()
                    guest.lines.return_value = [DESKTOP_READY, STOPPED]
                    guest.wait_for.side_effect = lambda *_args, **_kwargs: list(guest.lines.return_value)
                    guest.process.poll.return_value = None

                    def frame(_guest, name, _step):
                        if name == failed_frame:
                            if fault == "oom":
                                guest.lines.return_value.append("oom-kill:constraint=CONSTRAINT_NONE")
                            else:
                                guest.process.poll.return_value = 0
                        return b"desktop" if name == "post-stop-desktop" else b"persisted note"

                    flow.shot = Mock(side_effect=frame)
                    with self.assertRaisesRegex(FlowError, error):
                        flow.confirm_after_reap(guest)
                    self.assertEqual(guest.keys.call_count, expected_keys)

    def test_unlock_refuses_unhealthy_guest_before_entering_password(self):
        for after_reap, fault, error in (
            (False, "oom", "out-of-memory"),
            (False, "exit", "QEMU exited"),
            (True, "exit", "QEMU exited"),
        ):
            with self.subTest(after_reap=after_reap, fault=fault):
                flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
                flow.registration_form = b"filled form"
                flow.shot = Mock(return_value=b"unlock")
                guest = Mock()
                guest.process.poll.return_value = None

                def read_serial(*, final=False):
                    if fault == "exit":
                        guest.process.poll.return_value = 0
                    return ([STOPPED] if after_reap else [READY]) + (
                        ["kernel: Out of memory: Killed process"] if fault == "oom" else []
                    )

                guest.lines.side_effect = read_serial
                with self.assertRaisesRegex(FlowError, error):
                    if after_reap:
                        flow.confirm_after_reap(guest)
                    else:
                        flow.unlock(guest, "after registration")
                guest.type.assert_not_called()
                guest.keys.assert_not_called()
                if after_reap:
                    guest.wait_for.assert_called_once_with(STOPPED, 400)
                else:
                    guest.wait_for.assert_not_called()

    def test_unlock_checks_serial_again_after_typing_before_submitting(self):
        for after_reap in (False, True):
            for fault, error in (("oom", "out-of-memory"), ("exit", "QEMU exited")):
                with self.subTest(after_reap=after_reap, fault=fault):
                    flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
                    guest = Mock()
                    guest.process.poll.return_value = None
                    lines = [STOPPED if after_reap else READY]

                    def read_serial(*, final=False):
                        if guest.type.called and fault == "exit":
                            guest.process.poll.return_value = 0
                        return lines

                    def type_password(_):
                        if fault == "oom":
                            lines.append("kernel: Out of memory: Killed process")

                    guest.lines.side_effect = read_serial
                    guest.type.side_effect = type_password
                    with self.assertRaisesRegex(FlowError, error):
                        flow._submit_unlock(guest, after_reap=after_reap)
                    guest.type.assert_called_once_with(flow.password)
                    guest.keys.assert_not_called()
                    guest.wait_for.assert_not_called()

    def test_unlock_requires_login_evidence_to_follow_submission(self):
        for after_reap in (False, True):
            for premature in (
                "nagi-init: release Login authenticated",
                "nagi-init: release Login session committed",
                DESKTOP_READY,
                None,
            ):
                with self.subTest(after_reap=after_reap, premature=premature):
                    flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
                    guest = Mock()
                    guest.process.poll.return_value = None
                    initial = [DESKTOP_READY, STOPPED] if after_reap else [READY]
                    guest.lines.side_effect = [initial, [*initial, premature or "unrelated event"]]
                    if premature:
                        with self.assertRaisesRegex(FlowError, "Login evidence appeared before Unlock"):
                            flow._submit_unlock(guest, after_reap=after_reap)
                        guest.keys.assert_not_called()
                        guest.wait_for.assert_not_called()
                    else:
                        flow._submit_unlock(guest, after_reap=after_reap)
                        guest.keys.assert_called_once_with("ret")
                        guest.wait_for.assert_called_once_with(
                            DESKTOP_READY, 120, serial_before_submit=[*initial, "unrelated event"]
                        )
                    guest.type.assert_called_once_with(flow.password)

    def test_unlock_refuses_shorter_or_replaced_serial_history(self):
        for after_reap in (False, True):
            initial = [DESKTOP_READY, STOPPED] if after_reap else ["Unlock visible", READY]
            for replacement in (initial[:-1], ["replacement event", *initial[1:]]):
                with self.subTest(after_reap=after_reap, replacement=replacement):
                    flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
                    guest = Mock()
                    guest.process.poll.return_value = None
                    guest.lines.side_effect = [initial, replacement]
                    with self.assertRaisesRegex(FlowError, "serial history changed before Unlock"):
                        flow._submit_unlock(guest, after_reap=after_reap)
                    guest.keys.assert_not_called()
                    guest.wait_for.assert_not_called()

    def test_post_reap_fatal_serial_prevents_continuation_input(self):
        for tail, error in (
            ("Kernel panic - not syncing: fixture", "boot failure"),
            ("Out of memory: fixture", "out-of-memory"),
            ("nagi-init: release Login revoked stage=fixture", "Login revocation"),
        ):
            with self.subTest(tail=tail), tempfile.TemporaryDirectory() as tmp:
                flow = object.__new__(MeasurementFlow)
                flow.password = "fixture text"
                flow.shot = Mock(side_effect=[b"desktop", b"persisted note"])
                flow.reopened = {"notes": b"persisted note"}
                guest = object.__new__(MeasurementGuest)
                guest.serial = Path(tmp) / "serial.log"
                guest.serial.write_text(f"{STOPPED}\n{tail}")
                guest.wait_for = Mock()
                guest.type = Mock()
                guest.keys = Mock()

                with self.assertRaisesRegex(FlowError, error):
                    flow.confirm_after_reap(guest)
                guest.wait_for.assert_called_once_with(STOPPED, 400)
                guest.type.assert_not_called()
                guest.keys.assert_not_called()
                flow.shot.assert_not_called()

    def test_open_capture_rejects_a_first_frame_or_fresh_sample_at_its_deadline(self):
        sample = "nagi-m28-ai: sample mem_available_kib=4000 engine_rss_kib=2000 output_bytes=20"
        for timestamps, error in (
            ([0, 30], "no screen change"),
            ([0, 31], "no screen change"),
            ([0, 1, 1, 2, 6], "no fresh generation sample"),
            ([0, 1, 1, 2, 7], "no fresh generation sample"),
            ([0, 1, 1, 2, 5, 7], None),
        ):
            with self.subTest(timestamps=timestamps):
                flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
                guest = Mock(run=Path("run"), last=b"desktop", input_started=0)
                guest.process.poll.return_value = None
                guest.screen.return_value = b"first frame"
                guest.lines.side_effect = [[READY], [READY, sample], [READY, sample]]
                # Keep the clock advancing if the old runner carries on despite a late observation.
                clock = iter(timestamps)
                with patch("run_m28_real_ai.time.monotonic", side_effect=lambda: next(clock, 60)), patch(
                    "run_m28_real_ai.time.sleep"
                ), patch.object(Flow, "shot", return_value=b"settled") as settle:
                    if error is not None:
                        with self.assertRaisesRegex(FlowError, error):
                            flow.shot(guest, "notes-empty", "Notes open")
                        self.assertEqual(flow.samples, {})
                        settle.assert_not_called()
                    else:
                        self.assertEqual(flow.shot(guest, "notes-empty", "Notes open"), b"settled")
                        index, first, settled = flow.samples["notes"]
                        self.assertEqual((index, first), (1, 1))
                        self.assertGreater(settled, first)

    def test_open_sample_requires_the_settled_app_frame_before_engine_reap(self):
        sample = "nagi-m28-ai: sample mem_available_kib=4000 engine_rss_kib=2000 output_bytes=20"
        for stopped in (False, True):
            with self.subTest(stopped=stopped), tempfile.TemporaryDirectory() as tmp:
                flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
                guest = Mock(run=Path(tmp), last="desktop", input_started=time.monotonic())
                guest.process.poll.return_value = None
                guest.screen.return_value = "first-changed-frame"
                settled_lines = [READY, sample, STOPPED] if stopped else [READY, sample]
                guest.lines.side_effect = [
                    [READY], [READY, sample], settled_lines,
                ]
                with patch.object(Flow, "shot", return_value="settled-app") as settle:
                    if stopped:
                        with self.assertRaisesRegex(FlowError, "engine stopped"):
                            flow.shot(guest, "notes-empty", "Notes open")
                        self.assertNotIn("notes", flow.samples)
                    else:
                        self.assertEqual(flow.shot(guest, "notes-empty", "Notes open"), "settled-app")
                        self.assertEqual(flow.samples["notes"][0], 1)
                    settle.assert_called_once_with(guest, "notes-empty", "Notes open", require_stable=True)

    def test_open_sample_requires_continuous_serial_through_the_settled_frame(self):
        sample = "nagi-m28-ai: sample mem_available_kib=4000 engine_rss_kib=2000 output_bytes=20"
        settled_sample = sample.replace("4000", "3900")
        for fault in (None, "before sample", "after sample", "truncated before settling"):
            with self.subTest(fault=fault):
                flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
                guest = Mock(run=Path("run"), last=b"desktop", input_started=time.monotonic())
                guest.process.poll.return_value = None
                guest.screen.return_value = b"first frame"
                observed = [READY, sample]
                settled = [*observed, settled_sample]
                if fault == "before sample":
                    observed = ["replacement", sample]
                    settled = observed
                elif fault == "after sample":
                    settled = [READY, settled_sample]
                elif fault == "truncated before settling":
                    settled = [READY]
                guest.lines.side_effect = [[READY], observed, settled]
                with patch.object(Flow, "shot", return_value=b"settled view") as capture:
                    if fault:
                        with self.assertRaisesRegex(FlowError, "serial history changed"):
                            flow.shot(guest, "notes-empty", "Notes open")
                        self.assertEqual(flow.samples, {})
                        if fault == "before sample":
                            capture.assert_not_called()
                    else:
                        self.assertEqual(flow.shot(guest, "notes-empty", "Notes open"), b"settled view")
                        self.assertEqual(flow.samples["notes"][0], 1)

    def test_later_app_capture_requires_previous_sample_history(self):
        sample = "nagi-m28-ai: sample mem_available_kib=4000 engine_rss_kib=2000 output_bytes=20"
        flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
        guest = Mock(run=Path("run"), last=b"desktop", input_started=time.monotonic())
        guest.process.poll.return_value = None
        guest.screen.return_value = b"first frame"
        observed = [READY, sample]
        replaced = [READY, sample.replace("4000", "3900")]
        guest.lines.side_effect = [[READY], observed, observed, replaced]
        with patch.object(Flow, "shot", return_value=b"settled view") as capture:
            flow.shot(guest, "notes-empty", "Notes open")
            with self.assertRaisesRegex(FlowError, "serial history changed after an app sample"):
                flow.shot(guest, "settings", "Settings open")
            capture.assert_called_once()
        self.assertEqual(list(flow.samples), ["notes"])

    def test_settled_app_frame_is_not_credited_after_guest_failure(self):
        sample = "nagi-m28-ai: sample mem_available_kib=4000 engine_rss_kib=2000 output_bytes=20"
        for failure, error in (("oom", "out-of-memory"), ("exit", "QEMU exited")):
            with self.subTest(failure=failure):
                flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
                guest = Mock(run=Path("run"), last=b"desktop", input_started=time.monotonic())
                guest.process.poll.return_value = None
                guest.screen.return_value = b"first frame"
                captured = False

                def read_serial(*, final=False):
                    if captured and failure == "exit":
                        guest.process.poll.return_value = 0
                    lines = [READY, sample] if guest.lines.call_count > 1 else [READY]
                    if captured and failure == "oom":
                        lines.append("kernel: Out of memory: Killed process")
                    return lines

                def capture(*args, **kwargs):
                    nonlocal captured
                    captured = True
                    return b"settled frame"

                guest.lines.side_effect = read_serial
                with patch.object(Flow, "shot", side_effect=capture):
                    with self.assertRaisesRegex(FlowError, error):
                        flow.shot(guest, "notes-empty", "Notes open")
                self.assertTrue(captured)
                self.assertEqual(flow.samples, {})

    def test_strict_capture_requires_three_matching_dumps_before_deadline(self):
        for dumps, expected in (
            ([b"frame A", b"frame B", b"frame A", b"frame B"], None),
            ([b"frame A", b"frame A", b"frame A"], b"frame A"),
        ):
            with self.subTest(expected=expected):
                guest = object.__new__(MeasurementGuest)
                guest.last = b"desktop"
                guest.screen = Mock(side_effect=dumps)
                with patch("run_main_image_flow.time.monotonic", side_effect=[0, 1, 1, 2, 2, 3, 3, 4]), patch(
                    "run_main_image_flow.time.sleep"
                ):
                    if expected is None:
                        with self.assertRaisesRegex(FlowError, "did not settle"):
                            guest.settle(Path("frame.png"), timeout=4, require_stable=True)
                        self.assertEqual(guest.last, b"desktop")
                    else:
                        self.assertEqual(
                            guest.settle(Path("frame.png"), timeout=4, require_stable=True), expected
                        )
                        self.assertEqual(guest.last, expected)

    def test_transient_frame_does_not_count_when_the_app_view_returns_to_baseline(self):
        sample = "nagi-m28-ai: sample mem_available_kib=4000 engine_rss_kib=2000 output_bytes=20"
        flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
        guest = Mock(run=Path("run"), last=b"desktop", input_started=time.monotonic())
        guest.process.poll.return_value = None
        guest.screen.return_value = b"transient"
        guest.lines.side_effect = [[READY], [READY, sample], [READY, sample]]
        with patch.object(Flow, "shot", return_value=b"desktop"):
            with self.assertRaisesRegex(FlowError, "settled view returned to the prior frame"):
                flow.shot(guest, "notes-empty", "Notes open")
        self.assertEqual(flow.samples, {})

    def test_unstable_app_without_reap_is_not_credited_in_the_measurement(self):
        sample = "nagi-m28-ai: sample mem_available_kib=4000 engine_rss_kib=2000 output_bytes=20"
        flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
        guest = object.__new__(MeasurementGuest)
        guest.last = b"desktop"
        guest.run = Path("run")
        guest.input_started = 0
        guest.lines = Mock(side_effect=[[READY], [READY, sample]])
        guest.screen = Mock(side_effect=cycle((b"frame A", b"frame B")))

        with patch("run_m28_real_ai.time.monotonic", side_effect=count()), patch(
            "run_main_image_flow.time.sleep"
        ):
            with self.assertRaisesRegex(FlowError, "did not settle"):
                flow.shot(guest, "settings", "Settings open")
        self.assertEqual(flow.samples, {})
        self.assertEqual(flow.steps, [])

    def test_stable_app_records_the_first_fresh_sample_and_final_frame(self):
        sample = "nagi-m28-ai: sample mem_available_kib=4000 engine_rss_kib=2000 output_bytes=20"
        flow = MeasurementFlow(Path("bundle"), Path("evidence"), "en")
        guest = object.__new__(MeasurementGuest)
        guest.last = b"desktop"
        guest.run = Path("run")
        guest.input_started = 0
        guest.lines = Mock(side_effect=[[READY], [READY, sample], [READY, sample]])
        guest.process = Mock()
        guest.process.poll.return_value = None
        guest.screen = Mock(side_effect=[b"first change", b"settings", b"settings", b"settings"])

        with patch("run_m28_real_ai.time.monotonic", side_effect=count()), patch(
            "run_main_image_flow.time.sleep"
        ):
            self.assertEqual(flow.shot(guest, "settings", "Settings open"), b"settings")
        sample_index, first_change, settled_view = flow.samples["settings"]
        self.assertEqual(sample_index, 1)
        self.assertEqual(first_change, 1)
        self.assertGreater(settled_view, first_change)
        self.assertEqual(len(flow.steps), 1)
        self.assertEqual(flow.steps[0]["sha256"], hashlib.sha256(b"settings").hexdigest())
        self.assertEqual(guest.screen.call_count, 4)

    def test_preflight_rejects_a_substituted_product_init_or_engine(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            immutable = {name: b"fixed " + name.encode() for name in
                         ("kernel.bzImage", "system.raw", "data-template.raw")}
            for name, contents in immutable.items():
                (root / name).write_bytes(contents)
            original = {name: hashlib.sha256(contents).hexdigest()
                        for name, contents in immutable.items()}
            original["init"] = hashlib.sha256(b"product").hexdigest()
            entries = [("init", 0o100755, b"wrapper"),
                       ("nagi-m28-product-init", 0o100755, b"product"),
                       ("nagi-m28-ai-completion", 0o100755, b"completion")]
            archive = root / "initramfs.cpio"
            archive.write_bytes(newc(entries, {}))
            self.assertIn("initramfs.cpio", verify_test_bundle(
                root, original, hashlib.sha256(b"wrapper").hexdigest(),
                hashlib.sha256(b"completion").hexdigest(),
                hashlib.sha256(archive.read_bytes()).hexdigest()))
            for index, (name, mode, _) in enumerate(entries):
                tampered = list(entries)
                tampered[index] = (name, mode, b"other executable")
                archive.write_bytes(newc(tampered, {}))
                with self.subTest(name=name), self.assertRaises(ValueError):
                    verify_test_bundle(root, original, hashlib.sha256(b"wrapper").hexdigest(),
                                       hashlib.sha256(b"completion").hexdigest(),
                                       hashlib.sha256(archive.read_bytes()).hexdigest())

    @unittest.skipUnless(shutil.which("mke2fs"), "requires e2fsprogs")
    def test_prepare_never_launches_and_keeps_original_boot_artifacts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "original"
            bundle.mkdir()
            payload = b"product-init"
            files = {
                "kernel.bzImage": b"kernel",
                "initramfs.cpio": newc([("init", 0o100755, payload)], {}),
                "system.raw": b"system", "data-template.raw": b"data",
            }
            for name, value in files.items():
                (bundle / name).write_bytes(value)
            hashes = {name: hashlib.sha256(value).hexdigest() for name, value in files.items()}
            source = "1" * 40
            (bundle / "build.json").write_text(json.dumps(
                dict(hashes, source=source, init=hashlib.sha256(payload).hexdigest())))
            for name in ("wrapper", "completion", "model"):
                (root / name).write_bytes(name.encode())
            pin = {"size_bytes": 5, "sha256": hashlib.sha256(b"model").hexdigest()}
            def replace_source_after_verification(*args):
                verified = verify_bundle(*args)
                (bundle / "initramfs.cpio").write_bytes(newc([
                    ("init", 0o100755, payload),
                    ("changed", 0o100644, b"unverified"),
                ], {}))
                return verified

            with (patch("run_m28_real_ai.verify_bundle", side_effect=replace_source_after_verification),
                  patch("run_m28_real_ai.model_pin", return_value=pin),
                  patch("run_m28_real_ai.MeasurementGuest") as guest):
                changed = run(bundle, root / "wrapper", root / "completion", root / "model",
                              root / "changed", source, True)
                guest.assert_not_called()
            self.assertFalse(changed["prepared"])
            self.assertEqual(changed["error_type"], "ValueError")
            self.assertFalse((root / "changed/bundle/initramfs.cpio").exists())
            (bundle / "initramfs.cpio").write_bytes(files["initramfs.cpio"])

            def replace_assembled_archive(*args, **kwargs):
                assembled = with_workload(*args, **kwargs)
                archive = args[2] / "initramfs.cpio"
                archive.write_bytes(newc([
                    ("init", 0o100755, b"wrapper"),
                    ("nagi-m28-product-init", 0o100755, payload),
                    ("nagi-m28-ai-completion", 0o100755, b"completion"),
                    ("unverified", 0o100644, b"changed"),
                ], {}))
                return assembled

            with (patch("run_m28_real_ai.with_workload", side_effect=replace_assembled_archive),
                  patch("run_m28_real_ai.model_pin", return_value=pin),
                  patch("run_m28_real_ai.MeasurementGuest") as guest,
                  patch("run_m28_real_ai.stage_model_disk", return_value="3" * 64) as stage):
                replaced = run(bundle, root / "wrapper", root / "completion", root / "model",
                               root / "replaced", source, True)
                guest.assert_not_called()
            self.assertFalse(replaced["prepared"])
            self.assertEqual(replaced["error_type"], "ValueError")
            stage.assert_not_called()

            output = root / "test"
            with patch("run_m28_real_ai.model_pin", return_value=pin), patch(
                    "run_m28_real_ai.MeasurementGuest") as guest:
                report = run(bundle, root / "wrapper", root / "completion", root / "model",
                             output, source, True)
                guest.assert_not_called()
            self.assertTrue(report["prepared"])
            self.assertFalse(report["passed"])
            self.assertFalse(report["guest_started"])
            self.assertEqual({name: (bundle / name).read_bytes() for name in files}, files)
            test_init, records = _parse_newc_records((output / "bundle/initramfs.cpio").read_bytes())
            by_name = {name: data for name, _, data in records}
            self.assertEqual(test_init, b"wrapper")
            self.assertEqual(by_name["nagi-m28-product-init"], payload)
            self.assertEqual(by_name["nagi-m28-ai-completion"], b"completion")
            self.assertEqual(len(report["model_disk_sha256"]), 64)

            receipt = output / "result.json"
            receipt_pin = hashlib.sha256(receipt.read_bytes()).hexdigest()
            for control in (False, True):
                with self.subTest(control=control), patch(
                        "run_m28_real_ai.model_pin", return_value=pin), patch(
                        "run_m28_real_ai.MeasurementGuest") as guest, patch(
                        "run_m28_real_ai.stage_model_disk") as stage:
                    reused = run(bundle, root / "wrapper", root / "completion", root / "model",
                                 root / f"reused-{control}", source, True, control=control,
                                 reuse_preflight=receipt, reuse_preflight_sha256=receipt_pin)
                    guest.assert_not_called()
                    stage.assert_not_called()
                self.assertTrue(reused["prepared"])
                self.assertEqual(reused["model_disk_sha256"], report["model_disk_sha256"])
                self.assertEqual(reused["test_artifacts"], report["test_artifacts"])
                self.assertEqual(reused["reused_preflight_sha256"], receipt_pin)

            for index, changes in enumerate((
                    {"source": "2" * 40}, {"guest_started": True},
                    {"test_artifacts": {}}, {"model_disk_sha256": "2" * 64},
                    {"scope": "test_only_guest_no_model_control", "engine": None},
                    {"engine": {"threads": 2, "context_tokens": 2048, "weight_repack": False}},
                    {"engine": {"threads": 2, "context_tokens": 1024, "weight_repack": 0}},
                    {"machine": {"vcpus": 4.0, "memory_mib": 8192}},
                    {"machine": None}, {"machine": {"vcpus": 4, "memory_mib": 4096}},
                    {"machine": {"vcpus": 2, "memory_mib": 8192}})):
                with self.subTest(changes=changes):
                    receipt.write_text(json.dumps({**report, **changes}))
                    rejected = root / f"rejected-{index}"
                    with patch("run_m28_real_ai.model_pin", return_value=pin), patch(
                            "run_m28_real_ai.MeasurementGuest",
                            side_effect=FlowError("unexpected guest launch")) as guest:
                        result = run(bundle, root / "wrapper", root / "completion", root / "model",
                                     rejected, source, False, control=True, reuse_preflight=receipt,
                                     reuse_preflight_sha256=hashlib.sha256(receipt.read_bytes()).hexdigest())
                        guest.assert_not_called()
                    self.assertFalse(result["prepared"])
                    self.assertFalse((rejected / "model.raw").exists())
            other_model = root / "other-model"
            other_model.write_bytes(b"other")
            matched_pair = root / "other-preflight"
            matched_pair.mkdir()
            alternate_disk = stage_model_disk(other_model, matched_pair / "model.raw", {
                "size_bytes": 5, "sha256": hashlib.sha256(b"other").hexdigest(),
            })
            alternate_receipt = matched_pair / "result.json"
            alternate_receipt.write_text(json.dumps({**report, "model_disk_sha256": alternate_disk}))
            rejected = root / "rejected-pair"
            with patch("run_m28_real_ai.model_pin", return_value=pin), patch(
                    "run_m28_real_ai.MeasurementGuest") as guest:
                result = run(bundle, root / "wrapper", root / "completion", root / "model",
                             rejected, source, False, control=True, reuse_preflight=alternate_receipt,
                             reuse_preflight_sha256=receipt_pin)
                guest.assert_not_called()
            self.assertFalse(result["prepared"])
            self.assertFalse((rejected / "model.raw").exists())

            with patch("run_m28_real_ai.MeasurementGuest") as guest, patch(
                    "run_m28_real_ai.stage_model_disk") as stage:
                for index, options in enumerate((
                        {"reuse_preflight": receipt}, {"reuse_preflight_sha256": receipt_pin})):
                    with self.subTest(options=options):
                        result = run(bundle, root / "wrapper", root / "completion", root / "model",
                                     root / f"incomplete-pin-{index}", source, False, **options)
                        self.assertFalse(result["prepared"])
                guest.assert_not_called()
                stage.assert_not_called()
