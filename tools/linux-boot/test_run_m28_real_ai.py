"""Exercise the boot image assembly and read-only model drive without QEMU."""
import hashlib
from itertools import count, cycle
import json
import shutil
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from boot_acceptance import _parse_newc_records
from build_main_image import newc
from run_main_image_flow import DESKTOP_READY, Flow, FlowError, qemu_argv
from run_m28_real_ai import (READY, STOPPED, MeasurementFlow, MeasurementGuest, run,
                            verify_test_bundle)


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

    def test_guest_cleanup_does_not_hide_the_primary_startup_failure(self):
        for startup_fails in (False, True):
            with self.subTest(startup_fails=startup_fails), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                data = b"fixture template"
                (root / "data-template.raw").write_bytes(data)
                flow = Mock(bundle=root, password="fixture text", samples={})
                flow.registration_screenshots.return_value = {"account_form": True}
                if startup_fails:
                    flow.first_boot.side_effect = FlowError("Desktop frame not observed")
                guest = Mock()
                guest.stop.side_effect = FileNotFoundError("serial snapshot unavailable")
                guest.failure_progress.return_value = {"generation_started": True}
                with patch("run_m28_real_ai.prepare", return_value={
                    "original_artifacts": {"data-template.raw": hashlib.sha256(data).hexdigest()},
                }), patch("run_m28_real_ai.MeasurementFlow", return_value=flow), patch(
                    "run_m28_real_ai.MeasurementGuest", return_value=guest
                ):
                    report = run(root, root / "wrapper", root / "completion", root / "model",
                                 root / "out", "1" * 40, False)
                self.assertFalse(report["passed"])
                self.assertEqual(report["guest_cleanup_error_type"], "FileNotFoundError")
                if startup_fails:
                    self.assertEqual(report["error_type"], "FlowError")
                    self.assertEqual(report["error"], "Desktop frame not observed")
                else:
                    self.assertEqual(report["error_type"], "FileNotFoundError")
                self.assertEqual(report["failure_progress"]["registration_screenshots"],
                                 {"account_form": True})
                self.assertNotIn("serial snapshot unavailable", json.dumps(report))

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
        guest.lines.return_value = [READY]
        with patch.object(Flow, "shot", side_effect=[b"filled form", b"filled form", b"unlock"]):
            flow.shot(guest, "create-account-filled", "filled form")
            with self.assertRaisesRegex(FlowError, "registration form did not change"):
                flow.unlock(guest, "after registration")
            guest.type.assert_not_called()

            flow.unlock(guest, "after registration")
            guest.type.assert_called_once_with(flow.password)
            guest.wait_for.assert_called_once_with(DESKTOP_READY, 120, after=1)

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
            guest.wait_for(DESKTOP_READY, 120, after=1)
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
        ):
            with self.subTest(history=history):
                guest.lines = Mock(return_value=history)
                after = history.index(DESKTOP_READY) if len(history) == 3 else 1
                with self.assertRaisesRegex(FlowError, "without ordered Login authentication"):
                    guest.wait_for(DESKTOP_READY, 120, after=after)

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
                guest.wait_for(DESKTOP_READY, 120, after=1)
        self.assertEqual(guest.lines.call_count, 2)

    def test_post_reap_login_waits_for_a_new_frame_before_opening_notes(self):
        flow = object.__new__(MeasurementFlow)
        flow.password = "fixture text"
        flow.reopened = {"notes": b"persisted note"}
        flow.shot = Mock(side_effect=[b"desktop", b"persisted note"])
        guest = Mock()
        guest.lines.return_value = [DESKTOP_READY, STOPPED]

        def wait(marker, timeout, **options):
            if marker == DESKTOP_READY:
                self.assertEqual(options, {"after": 2})
                guest.keys.assert_called_once_with("ret")
                flow.shot.assert_not_called()

        guest.wait_for.side_effect = wait
        self.assertTrue(flow.confirm_after_reap(guest))
        self.assertEqual(guest.wait_for.call_count, 2)

    def test_open_sample_requires_the_settled_app_frame_before_engine_reap(self):
        sample = "nagi-m28-ai: sample mem_available_kib=4000 engine_rss_kib=2000 output_bytes=20"
        for stopped in (False, True):
            with self.subTest(stopped=stopped), tempfile.TemporaryDirectory() as tmp:
                flow = object.__new__(MeasurementFlow)
                flow.samples = {}
                guest = Mock(run=Path(tmp), last="desktop", input_started=time.monotonic())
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
        guest.screen = Mock(side_effect=[b"first change", b"settings", b"settings", b"settings"])

        with patch("run_m28_real_ai.time.monotonic", side_effect=count()), patch(
            "run_main_image_flow.time.sleep"
        ):
            self.assertEqual(flow.shot(guest, "settings", "Settings open"), b"settings")
        self.assertEqual(flow.samples, {"settings": (1, 1)})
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
                       ("nagi-m28-ai-completion", 0o100755, b"completion"),
                       ("release", 0o100644, b"build information")]
            archive = root / "initramfs.cpio"
            expected_archive = newc(entries, {})
            archive.write_bytes(expected_archive)
            expected_digest = hashlib.sha256(expected_archive).hexdigest()
            self.assertIn("initramfs.cpio", verify_test_bundle(
                root, original, hashlib.sha256(b"wrapper").hexdigest(),
                hashlib.sha256(b"completion").hexdigest(), derived_archive_sha=expected_digest))
            for index, (name, mode, _) in enumerate(entries):
                tampered = list(entries)
                tampered[index] = (name, mode, b"other executable")
                archive.write_bytes(newc(tampered, {}))
                with self.subTest(name=name), self.assertRaises(ValueError):
                    verify_test_bundle(root, original, hashlib.sha256(b"wrapper").hexdigest(),
                                       hashlib.sha256(b"completion").hexdigest(),
                                       derived_archive_sha=expected_digest)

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
