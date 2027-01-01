"""Host tests for long-run criteria, without launching QEMU."""

import hashlib
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, call, patch

from build_main_image import newc
from run_main_image_flow import DESKTOP_READY, DISPLAY_READY, FlowError, Guest, qcode, qemu_argv
from run_main_image_longrun import LOGIN_COMMITTED, LOGIN_REVOKED, LongRun, descriptor_counts, first_change, wait_timed


class TrendEvidenceTests(unittest.TestCase):
    def test_baseline_load_runner_uses_exactly_four_vcpus_and_eight_gib(self):
        argv = qemu_argv(Path("/bundle"))
        self.assertEqual(argv.count("-smp"), 1)
        self.assertEqual(argv[argv.index("-smp") + 1], "4")
        self.assertEqual(argv.count("-m"), 1)
        self.assertEqual(argv[argv.index("-m") + 1], "8192")
        self.assertEqual(argv[argv.index("-machine") + 1], "q35")

    def test_serial_readiness_must_be_observed_within_the_original_deadline(self):
        for marker in (DISPLAY_READY, DESKTOP_READY):
            for observed in (219.75, 220, 220.25):
                with self.subTest(marker=marker, observed=observed):
                    guest = Mock()
                    with patch("run_main_image_longrun.time.monotonic",
                               side_effect=(110, observed)):
                        if observed < 220:
                            self.assertEqual(wait_timed(guest, marker, 100, 120), 119.75)
                        else:
                            with self.assertRaisesRegex(FlowError, "timed out"):
                                wait_timed(guest, marker, 100, 120)
                    guest.wait_for.assert_called_once_with(marker, 110)

    def test_serial_readiness_does_not_begin_waiting_after_the_deadline(self):
        guest = Mock()
        with patch("run_main_image_longrun.time.monotonic", return_value=220):
            with self.assertRaisesRegex(FlowError, "timed out"):
                wait_timed(guest, DESKTOP_READY, 100, 120)
        guest.wait_for.assert_not_called()

    def test_first_screen_change_must_be_observed_before_the_deadline(self):
        for observed in (129.75, 130, 130.25):
            with self.subTest(observed=observed):
                guest = Mock()
                guest.screen.side_effect = (b"before", b"after")
                with patch("run_main_image_longrun.time.monotonic",
                           side_effect=(100, 129, observed)):
                    if observed < 130:
                        self.assertEqual(first_change(guest, "ret", Path("screen.png")), 29.75)
                    else:
                        with self.assertRaisesRegex(FlowError, "within 30 s"):
                            first_change(guest, "ret", Path("screen.png"))
                guest.keys.assert_called_once_with("ret")

    def test_app_launch_stops_at_session_revocation_before_or_after_tab(self):
        opening = [LOGIN_COMMITTED, DESKTOP_READY]
        revoked = opening + ["nagi-init: release Login revoked stage=after_app"]
        for observations, inputs in (([revoked], []), ([opening, revoked], ["tab"])):
            with self.subTest(inputs=inputs):
                run = LongRun(Path("unused"), Path("unused"), "en", 1)
                guest = Mock()
                guest.process.poll.return_value = None
                guest.lines.side_effect = observations
                guest.screen.side_effect = (b"desktop", b"app")
                timing = {}

                with self.assertRaisesRegex(FlowError, "Session continuity was revoked"):
                    run.open_app(guest, timing, "calendar", tab=True)

                self.assertEqual([call.args[0] for call in guest.keys.call_args_list], inputs)
                guest.screen.assert_not_called()
                self.assertEqual(timing, {})

    def test_app_activation_rechecks_session_after_the_baseline_screenshot(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 1)
        guest = Mock()
        guest.process.poll.return_value = None
        guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
        timing = {}

        def screen(_path):
            guest.lines.return_value.append(LOGIN_REVOKED + "fixture")
            return b"app" if guest.keys.called else b"desktop"

        guest.screen.side_effect = screen
        with self.assertRaisesRegex(FlowError, "Session continuity was revoked"):
            run.open_app(guest, timing, "notes", tab=False)

        guest.keys.assert_not_called()
        self.assertEqual(timing, {})

    def test_app_latency_is_not_recorded_if_the_guest_fails_during_settle(self):
        opening = [LOGIN_COMMITTED, DESKTOP_READY]
        for fault, error in ((None, None), ("oom", "guest OOM"), ("exit", "guest exited")):
            with self.subTest(fault=fault):
                run = LongRun(Path("unused"), Path("unused"), "en", 1)
                guest = Mock()
                guest.process.poll.return_value = None
                guest.lines.return_value = opening
                timing = {}

                def settle(_scratch):
                    if fault == "oom":
                        guest.lines.return_value = opening + ["oom-kill: synthetic"]
                    elif fault == "exit":
                        guest.process.poll.return_value = 0
                    return b"app"

                guest.settle.side_effect = settle
                with patch("run_main_image_longrun.first_change", return_value=0.2):
                    if error is None:
                        run.open_app(guest, timing, "notes", tab=False)
                    else:
                        with self.assertRaisesRegex(FlowError, error):
                            run.open_app(guest, timing, "notes", tab=False)

                self.assertEqual(timing, {"open notes": 0.2} if error is None else {})

    def test_missing_or_invalid_app_latency_cannot_pass_the_trend_check(self):
        for missing in (None, float("nan"), float("inf"), -1):
            with self.subTest(missing=missing):
                run = LongRun(Path("unused"), Path("unused"), "en", 11)
                for cycle in range(1, 12):
                    timing = {"cycle": cycle, "open notes": 0.2, "open files": 0.2}
                    if cycle == 7:
                        if missing is None:
                            del timing["open notes"]
                        else:
                            timing["open notes"] = missing
                    run.timings.append(timing)

                report = run.trends()
                self.assertTrue(run.checks["open files does not grow with use"])
                self.assertFalse(run.checks["open notes does not grow with use"])
                self.assertEqual(report["open notes"], {"not judged": "incomplete samples"})


    def test_a_duplicate_cycle_cannot_supply_two_observations(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        for cycle in range(1, 12):
            run.timings.append({"cycle": min(cycle, 10), "open notes": 0.2})

        self.assertEqual(run.trends(), {"not judged": "cycle identities are incomplete or unordered"})
        self.assertFalse(run.checks["trend cycles are complete and ordered"])

    def test_short_samples_cannot_pass_a_long_run_by_skipping_trends(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 12)
        run.timings.extend({"cycle": cycle} for cycle in range(1, 11))

        self.assertEqual(run.trends(), {"not judged": "cycle identities are incomplete or unordered"})
        self.assertFalse(run.checks["trend cycles are complete and ordered"])

    def test_complete_short_run_leaves_trends_unjudged(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 3)
        run.timings.extend({"cycle": cycle} for cycle in range(1, 4))

        self.assertEqual(run.trends(), {"not judged": "3 cycles; 11 or more are needed"})
        self.assertEqual(run.checks, {})


class SameBootEvidenceTests(unittest.TestCase):
    def test_optional_child_failure_requires_one_complete_receipt_before_input(self):
        marker = "nagi-init: development optional child exact reap exit=29"
        opening = f"{LOGIN_COMMITTED}\n{DESKTOP_READY}\n"
        for label, tail, error in (
            ("complete", marker + "\r\n", None),
            ("partial", marker + "\r", "exact reap"),
            ("duplicate", (marker + "\n") * 2, "exact reap"),
            ("revoked", marker + "\n" + "nagi-init: release Login revoked stage=after_app\n", "revoked"),
        ):
            with self.subTest(label=label), tempfile.TemporaryDirectory() as tmp:
                run = LongRun(Path("unused"), Path(tmp), "en", 1)
                guest = Mock(last=b"desktop", **{"process.returncode": 0})
                guest.stop.return_value = True
                guest.process.poll.return_value = None
                guest.serial = Path(tmp) / "serial.log"
                guest.serial.write_bytes((opening + tail).encode())
                guest.lines.return_value = (opening + tail).splitlines()
                guest.settle.side_effect = [b"notes", b"desktop"] * 12
                run.start = Mock(return_value=(guest, {}))
                with patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})), \
                     patch("run_main_image_longrun.time.monotonic", side_effect=[0, 9 if error is None else 10]):
                    if error is None:
                        run.same_boot_part(require_optional_child_failure=True)
                        self.assertTrue(run.checks["Desktop app round trips after optional child exit"])
                    else:
                        with self.assertRaisesRegex(FlowError, error):
                            run.same_boot_part(require_optional_child_failure=True)
                        guest.keys.assert_not_called()
                guest.stop.assert_called_once()

    def test_optional_child_final_serial_preserves_the_observed_bytes(self):
        marker = "nagi-init: development optional child exact reap exit=29"
        opening = f"{LOGIN_COMMITTED}\n{DESKTOP_READY}\n{marker}\n"
        for append in (True, False):
            with self.subTest(append=append), tempfile.TemporaryDirectory() as tmp:
                run = LongRun(Path("unused"), Path(tmp), "en", 1)
                guest = Mock(last=b"desktop", **{"process.returncode": 0})
                guest.stop.return_value = True
                guest.process.poll.return_value = None
                guest.serial = Path(tmp) / "serial.log"
                guest.serial.write_text("original boot detail\n" + opening)
                guest.lines.side_effect = lambda: guest.serial.read_text().splitlines()
                guest.settle.side_effect = [b"notes", b"desktop"] * 12
                run.start = Mock(return_value=(guest, {}))

                def stop():
                    if append:
                        with guest.serial.open("a") as serial:
                            serial.write("normal shutdown detail\n")
                    else:
                        guest.serial.write_text("replaced boot detail\n" + opening)
                    return True

                guest.stop.side_effect = stop
                with patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})):
                    if append:
                        run.same_boot_part(require_optional_child_failure=True)
                        self.assertTrue(run.checks["Desktop app round trips after optional child exit"])
                    else:
                        with self.assertRaisesRegex(FlowError, "serial prefix"):
                            run.same_boot_part(require_optional_child_failure=True)
                        self.assertNotIn("Desktop app round trips after optional child exit", run.checks)
                guest.stop.assert_called_once()

    def test_optional_child_receipt_checks_session_from_the_same_serial_read(self):
        marker = "nagi-init: development optional child exact reap exit=29"
        opening = f"{LOGIN_COMMITTED}\n{DESKTOP_READY}\n"
        with tempfile.TemporaryDirectory() as tmp:
            run = LongRun(Path("unused"), Path(tmp), "en", 1)
            guest = Mock(last=b"desktop", **{"process.returncode": 0})
            guest.stop.return_value = True
            guest.process.poll.return_value = None
            guest.serial = Path(tmp) / "serial.log"
            guest.serial.write_text(opening + marker + "\n")
            guest.settle.side_effect = [b"notes", b"desktop"] * 12
            run.start = Mock(return_value=(guest, {}))

            read_bytes = Path.read_bytes

            def read_with_revocation(path):
                if path == guest.serial and guest.keys.call_count == 1:
                    if b"release Login revoked" not in read_bytes(path):
                        with path.open("a") as serial:
                            serial.write("nagi-init: release Login revoked stage=after_app\n")
                return read_bytes(path)

            guest.lines.side_effect = lambda: guest.serial.read_text().splitlines()
            with patch.object(Path, "read_bytes", read_with_revocation), \
                 patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})):
                with self.assertRaisesRegex(FlowError, "revoked"):
                    run.same_boot_part(require_optional_child_failure=True)
            guest.keys.assert_called_once_with("ret")
            guest.stop.assert_called_once()

    def test_optional_child_receipt_first_observed_after_deadline_stops_before_input(self):
        marker = "nagi-init: development optional child exact reap exit=29"
        opening = f"{LOGIN_COMMITTED}\n{DESKTOP_READY}\n"
        with tempfile.TemporaryDirectory() as tmp:
            run = LongRun(Path("unused"), Path(tmp), "en", 1)
            guest = Mock(last=b"desktop", **{"process.returncode": 0})
            guest.stop.return_value = True
            guest.process.poll.return_value = None
            guest.serial = Path(tmp) / "serial.log"
            guest.serial.write_text(opening)
            guest.lines.side_effect = lambda: guest.serial.read_text().splitlines()
            guest.settle.side_effect = [b"notes", b"desktop"] * 12
            run.start = Mock(return_value=(guest, {}))

            def receive_late_receipt(_):
                guest.serial.write_text(f"{opening}{marker}\n")

            with patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})), \
                 patch("run_main_image_longrun.time.monotonic", side_effect=[0, 9.9, 10.1]), \
                 patch("run_main_image_longrun.time.sleep", side_effect=receive_late_receipt):
                with self.assertRaisesRegex(FlowError, "exact reap receipt"):
                    run.same_boot_part(require_optional_child_failure=True)
            guest.keys.assert_not_called()
            guest.stop.assert_called_once()

    def test_optional_child_receipt_does_not_allow_input_after_guest_exit(self):
        marker = "nagi-init: development optional child exact reap exit=29"
        opening = [LOGIN_COMMITTED, DESKTOP_READY, marker]
        with tempfile.TemporaryDirectory() as tmp:
            run = LongRun(Path("unused"), Path(tmp), "en", 1)
            guest = Mock(last=b"desktop", **{"process.returncode": 0})
            guest.stop.return_value = True
            guest.process.poll.return_value = None
            guest.serial = Path(tmp) / "serial.log"
            guest.serial.write_text("\n".join(opening) + "\n")
            run.start = Mock(return_value=(guest, {}))

            def settle(*args, **kwargs):
                guest.process.poll.return_value = 0
                return b"notes"

            guest.lines.return_value = opening
            guest.settle.side_effect = settle
            with patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})):
                with self.assertRaisesRegex(FlowError, "QEMU exited before a Desktop round trip completed"):
                    run.same_boot_part(require_optional_child_failure=True)
            guest.keys.assert_called_once_with("ret")
            guest.stop.assert_called_once()
            self.assertEqual(len(run.same_boot_samples), 1)

    def test_descriptor_counts_report_only_categories_and_keep_raced_entries(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            for number, target in enumerate((
                "socket:[123]", "pipe:[456]", "anon_inode:[eventfd]",
                "anon_inode:[eventpoll]", "anon_inode:kvm-vcpu",
                "anon_inode:[unknown]", "/private/example", "memfd:fixture",
            )):
                (directory / str(number)).symlink_to(target)
            readlink = Path.readlink

            def read_with_disappeared_entry(path):
                if path.name == "3":
                    raise FileNotFoundError()
                return readlink(path)

            with patch.object(Path, "readlink", read_with_disappeared_entry):
                self.assertEqual(descriptor_counts(directory), {
                    "socket": 1, "pipe": 1, "eventfd": 1, "kvm": 1,
                    "anon_inode_other": 1, "path": 1, "memfd": 1,
                    "unavailable": 1,
                })

    def test_optional_child_duplicate_during_activation_stops_before_return_input(self):
        marker = "nagi-init: development optional child exact reap exit=29"
        opening = f"{LOGIN_COMMITTED}\n{DESKTOP_READY}\n{marker}\n"
        with tempfile.TemporaryDirectory() as tmp:
            run = LongRun(Path("unused"), Path(tmp), "en", 1)
            guest = Mock(last=b"desktop", **{"process.returncode": 0})
            guest.stop.return_value = True
            guest.process.poll.return_value = None
            guest.serial = Path(tmp) / "serial.log"
            guest.serial.write_text(opening)
            guest.lines.side_effect = lambda: guest.serial.read_text().splitlines()
            run.start = Mock(return_value=(guest, {}))

            def settle(*args, **kwargs):
                if guest.keys.call_args.args == ("ret",):
                    guest.serial.write_text(opening + marker + "\n")
                    return b"notes"
                return b"desktop"

            guest.settle.side_effect = settle
            with patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})):
                with self.assertRaisesRegex(FlowError, "duplicated or out of order"):
                    run.same_boot_part(require_optional_child_failure=True)
            guest.keys.assert_called_once_with("ret")
            guest.stop.assert_called_once()

    def test_same_boot_samples_require_a_return_to_the_same_desktop(self):
        for returned in (b"desktop", b"wrong"):
            with self.subTest(returned=returned):
                run = LongRun(Path("unused"), Path("unused"), "en", 11)
                guest = Mock(last=b"desktop", **{"process.returncode": 0})
                guest.stop.return_value = True
                guest.process.poll.return_value = None
                guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
                guest.settle.side_effect = [b"notes", returned] * 12
                run.start = Mock(return_value=(guest, {}))
                with patch("run_main_image_longrun.qemu_resources", return_value=(123_456, {"socket": 21})):
                    if returned == b"desktop":
                        run.same_boot_part()
                        self.assertTrue(run.checks["host QEMU RSS is bounded within one boot"])
                        self.assertTrue(run.checks["host QEMU descriptors return to their baseline"])
                        self.assertEqual(len(run.same_boot_samples), 13)
                    else:
                        with self.assertRaisesRegex(FlowError, "return to the opening Desktop"):
                            run.same_boot_part()
                        self.assertEqual(len(run.same_boot_samples), 1)
                run.start.assert_called_once_with(1)
                guest.stop.assert_called_once()

    def test_same_boot_stops_before_next_input_after_qemu_exits(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        guest = Mock(last=b"desktop", **{"process.returncode": 0})
        guest.process.poll.return_value = None
        guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
        guest.settle.side_effect = [b"notes", b"desktop"] * 12
        run.start = Mock(return_value=(guest, {}))

        def resources(_guest):
            if guest.keys.call_count == 2:
                guest.process.poll.return_value = 0
            return 100, {"socket": 1}

        with patch("run_main_image_longrun.qemu_resources", side_effect=resources):
            with self.assertRaisesRegex(FlowError, "QEMU exited before a Desktop round trip completed"):
                run.same_boot_part()

        self.assertEqual(guest.keys.call_args_list, [call("ret"), call("esc")])
        self.assertEqual(len(run.same_boot_samples), 1)
        guest.stop.assert_called_once_with()

    def test_same_pixels_do_not_prove_session_continuity(self):
        opening = [LOGIN_COMMITTED, DESKTOP_READY]
        for changed in (
            [DESKTOP_READY],
            [DESKTOP_READY, LOGIN_COMMITTED],
            opening + [LOGIN_COMMITTED],
            opening + [DESKTOP_READY],
        ):
            with self.subTest(changed=changed):
                run = LongRun(Path("unused"), Path("unused"), "en", 11)
                guest = Mock(last=b"desktop", **{"process.returncode": 0})
                guest.stop.return_value = True
                guest.process.poll.return_value = None
                guest.lines.side_effect = [opening, changed]
                guest.settle.side_effect = [b"notes", b"desktop"] * 12
                run.start = Mock(return_value=(guest, {}))
                with patch("run_main_image_longrun.qemu_resources",
                           return_value=(123_456, {"socket": 21})):
                    with self.assertRaisesRegex(FlowError, "original Session and Desktop"):
                        run.same_boot_part()
                self.assertEqual(len(run.same_boot_samples), 1)
                guest.stop.assert_called_once()

    def test_fatal_guest_error_stops_same_boot_inputs_before_the_next_round_trip(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        guest = Mock(last=b"desktop", **{"process.returncode": 0})
        guest.stop.return_value = True
        guest.process.poll.return_value = None
        guest.lines.return_value = [
            LOGIN_COMMITTED, DESKTOP_READY, "kernel: Out of memory: Killed process",
        ]
        guest.settle.side_effect = [b"notes", b"desktop"] * 12
        run.start = Mock(return_value=(guest, {}))
        with patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})):
            with self.assertRaisesRegex(FlowError, "guest OOM"):
                run.same_boot_part()
        guest.keys.assert_not_called()
        guest.stop.assert_called_once()
        self.assertEqual(run.same_boot_samples, [])

    def test_guest_failure_after_activation_blocks_return_input(self):
        for failure, expected in (
            ("kernel: Out of memory: Killed process", "guest OOM"),
            ("nagi-init: release application rejected (Unavailable)", "application was rejected"),
        ):
            with self.subTest(failure=failure):
                run = LongRun(Path("unused"), Path("unused"), "en", 11)
                guest = Mock(last=b"desktop", **{"process.returncode": 0})
                guest.stop.return_value = True
                guest.process.poll.return_value = None
                opening = [LOGIN_COMMITTED, DESKTOP_READY]
                guest.lines.return_value = opening
                run.start = Mock(return_value=(guest, {}))

                def activated(*args, **kwargs):
                    guest.lines.return_value = opening + [failure]
                    return b"notes"

                guest.settle.side_effect = activated
                with patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})):
                    with self.assertRaisesRegex(FlowError, expected):
                        run.same_boot_part()
                guest.keys.assert_called_once_with("ret")
                guest.stop.assert_called_once()
                self.assertEqual(len(run.same_boot_samples), 1)

    def test_same_boot_keeps_session_failure_when_cleanup_also_fails(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        guest = Mock(last=b"desktop", **{"process.returncode": 0})
        guest.stop.return_value = True
        guest.process.poll.return_value = None
        guest.lines.return_value = [
            LOGIN_COMMITTED, DESKTOP_READY, "nagi-init: release Login revoked stage=after_app",
        ]
        guest.stop.side_effect = OSError("synthetic cleanup failure")
        run.start = Mock(return_value=(guest, {}))
        with patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})):
            with self.assertRaisesRegex(FlowError, "Session continuity was revoked") as caught:
                run.same_boot_part()
        self.assertIsInstance(caught.exception.__cause__, OSError)
        guest.stop.assert_called_once()
        self.assertEqual(run.same_boot_samples, [])

    def test_session_restart_after_last_sample_cannot_pass_final_serial(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        opening = [LOGIN_COMMITTED, DESKTOP_READY]
        guest = Mock(last=b"desktop", **{"process.returncode": 0})
        guest.stop.return_value = True
        guest.process.poll.return_value = None
        guest.lines.return_value = opening
        guest.settle.side_effect = [b"notes", b"desktop"] * 12

        def stop():
            guest.lines.return_value = opening + opening
            return True

        guest.stop.side_effect = stop
        run.start = Mock(return_value=(guest, {}))
        with patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})):
            with self.assertRaisesRegex(FlowError, "original Session and Desktop"):
                run.same_boot_part()
        self.assertEqual(len(run.same_boot_samples), 13)
        self.assertNotIn("host QEMU RSS is bounded within one boot", run.checks)
        guest.stop.assert_called_once()

    def test_revoked_session_cannot_pass_with_unchanged_frame_and_no_new_login(self):
        opening = [LOGIN_COMMITTED, DESKTOP_READY]
        revoked = "nagi-init: release Login revoked stage=after_app cause=identity_exited"
        for during_stop in (False, True):
            with self.subTest(during_stop=during_stop):
                run = LongRun(Path("unused"), Path("unused"), "en", 11)
                guest = Mock(last=b"desktop", **{"process.returncode": 0})
                guest.stop.return_value = True
                guest.process.poll.return_value = None
                guest.lines.return_value = opening
                guest.settle.side_effect = [b"notes", b"desktop"] * 12
                run.start = Mock(return_value=(guest, {}))

                def stop():
                    guest.lines.return_value = opening + [revoked]
                    return True

                if during_stop:
                    guest.stop.side_effect = stop
                else:
                    guest.lines.side_effect = [opening] + [opening + [revoked]] * 13
                with patch("run_main_image_longrun.qemu_resources",
                           return_value=(100, {"socket": 1})):
                    with self.assertRaisesRegex(FlowError, "Session continuity was revoked"):
                        run.same_boot_part()
                self.assertNotIn("host QEMU RSS is bounded within one boot", run.checks)
                guest.stop.assert_called_once()

    def test_same_boot_samples_cannot_pass_after_abnormal_guest_stop(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        guest = Mock(last=b"desktop", **{"process.returncode": 0})
        guest.stop.return_value = True
        guest.process.poll.return_value = None
        guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
        guest.settle.side_effect = [b"notes", b"desktop"] * 12
        guest.process.returncode = -9
        run.start = Mock(return_value=(guest, {}))

        with patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})):
            with self.assertRaisesRegex(FlowError, "did not stop cleanly"):
                run.same_boot_part()
        self.assertNotIn("host QEMU RSS is bounded within one boot", run.checks)
        guest.stop.assert_called_once()

    def test_same_boot_samples_cannot_pass_after_unacknowledged_guest_stop(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        guest = Mock(last=b"desktop", **{"process.returncode": 0})
        guest.stop.return_value = True
        guest.process.poll.return_value = None
        guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
        guest.settle.side_effect = [b"notes", b"desktop"] * 12
        guest.stop.return_value = False
        run.start = Mock(return_value=(guest, {}))

        with patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})):
            with self.assertRaisesRegex(FlowError, "did not acknowledge"):
                run.same_boot_part()
        self.assertNotIn("host QEMU RSS is bounded within one boot", run.checks)
        guest.stop.assert_called_once()

    def test_guest_oom_during_shutdown_cannot_pass_same_boot_evidence(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        guest = Mock(last=b"desktop", **{"process.returncode": 0})
        guest.stop.return_value = True
        guest.process.poll.return_value = None
        opening = [LOGIN_COMMITTED, DESKTOP_READY]
        guest.lines.return_value = opening
        guest.settle.side_effect = [b"notes", b"desktop"] * 12

        def stop():
            guest.lines.return_value = opening + ["kernel: Out of memory: Killed process"]
            return True

        guest.stop.side_effect = stop
        run.start = Mock(return_value=(guest, {}))
        with patch("run_main_image_longrun.qemu_resources", return_value=(100, {"socket": 1})):
            with self.assertRaisesRegex(FlowError, "guest OOM"):
                run.same_boot_part()

        guest.stop.assert_called_once()
        self.assertNotIn("host QEMU RSS is bounded within one boot", run.checks)

    def test_clean_qemu_exit_cannot_mask_guest_fatal_serial(self):
        for marker in (
            "[  84.100] Kernel panic - not syncing: synthetic failure",
            "nagi-init: startup failed: synthetic failure",
        ):
            with self.subTest(marker=marker):
                guest = Mock(boot=3, **{"process.returncode": 0})
                guest.stop.return_value = True
                guest.process.poll.return_value = None
                guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY, marker]
                with self.assertRaisesRegex(FlowError, "boot 3.*fatal guest error"):
                    LongRun.require_clean_stop(guest)

    def test_descriptor_counts_distinguish_a_transient_from_persistent_growth(self):
        for late, expected in (
            ([31, 32, 31, 31], True),
            ([31, 31, 31, 32], False),
            ([31, 31, 32, 32], False),
            ([32, 32, 32, 31], False),
        ):
            with self.subTest(late=late):
                run = LongRun(Path("unused"), Path("unused"), "en", 11)
                guest = Mock(last=b"desktop", **{"process.returncode": 0})
                guest.stop.return_value = True
                guest.process.poll.return_value = None
                guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
                guest.settle.side_effect = [b"app", b"desktop"] * 12
                run.start = Mock(return_value=(guest, {}))
                counts = [31] * 9 + late
                with patch("run_main_image_longrun.qemu_resources",
                           side_effect=[(100, {"socket": count}) for count in counts]):
                    run.same_boot_part()
                self.assertIs(run.checks["host QEMU descriptors return to their baseline"],
                              expected)
                self.assertEqual([sample["open_fds"] for sample in run.same_boot_samples],
                                 counts)
                self.assertEqual(run.same_boot_samples[-1]["fd_kinds"], {"socket": late[-1]})

    def test_growth_in_one_process_is_reported_separately(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        guest = Mock(last=b"desktop", **{"process.returncode": 0})
        guest.stop.return_value = True
        guest.process.poll.return_value = None
        guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
        guest.settle.side_effect = [b"notes", b"desktop"] * 12
        run.start = Mock(return_value=(guest, {}))
        samples = [(100, {"pipe": 20})] * 8 + [(135, {"pipe": 20})] * 4
        samples.append((135, {"pipe": 20, "socket": 1}))
        with patch("run_main_image_longrun.qemu_resources", side_effect=samples):
            run.same_boot_part()
        self.assertFalse(run.checks["host QEMU RSS is bounded within one boot"])
        self.assertFalse(run.checks["host QEMU descriptors return to their baseline"])

    def test_descriptor_kind_changes_can_be_visible_with_a_stable_total(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 1)
        guest = Mock(last=b"desktop", **{"process.returncode": 0})
        guest.stop.return_value = True
        guest.process.poll.return_value = None
        guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
        guest.settle.side_effect = [b"app", b"desktop"] * 12
        run.start = Mock(return_value=(guest, {}))
        samples = ([(100, {"pipe": 2, "socket": 1})] * 9
                   + [(100, {"pipe": 1, "socket": 2})] * 4)
        with patch("run_main_image_longrun.qemu_resources", side_effect=samples):
            run.same_boot_part()
        self.assertTrue(run.checks["host QEMU descriptors return to their baseline"])
        self.assertEqual(run.same_boot_descriptor_trends(), {
            "pipe": {"early_median": 2, "late_counts": [1, 1, 1, 1]},
            "socket": {"early_median": 1, "late_counts": [2, 2, 2, 2]},
        })

    def test_descriptor_kind_trends_require_both_complete_windows(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 1)
        run.same_boot_samples = [{"cycle": cycle, "rss_kib": 100, "open_fds": 1,
                                  "fd_kinds": {"socket": 1}} for cycle in range(12)]
        self.assertIsNone(run.same_boot_descriptor_trends())


class LongRunBootTests(unittest.TestCase):
    def test_exit_during_unlock_serial_read_blocks_input(self):
        run = LongRun(Path("bundle"), Path("unused"), "en", 1)
        guest = Mock()
        guest.process.poll.return_value = None
        run.s.boot = Mock(return_value=guest)
        run.s.register = Mock()

        def read_before_unlock():
            guest.process.poll.return_value = 0
            guest.lines.side_effect = None
            guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
            return []

        guest.lines.side_effect = read_before_unlock
        with (patch("run_main_image_longrun.rss_kib", return_value=5120),
              self.assertRaisesRegex(FlowError, "guest exited before Unlock input")):
            run.start(1)
        guest.type.assert_not_called()
        guest.keys.assert_not_called()
        guest.stop.assert_called_once_with()

    def test_start_does_not_submit_unlock_after_typing_reports_fatal_serial(self):
        run = LongRun(Path("bundle"), Path("unused"), "en", 1)
        guest = Mock()
        guest.process.poll.return_value = None
        guest.lines.side_effect = [
            [], ["kernel: Out of memory: Killed process"],
        ]
        run.s.boot = Mock(return_value=guest)
        run.s.register = Mock()

        with self.assertRaisesRegex(FlowError, "guest OOM"):
            run.start(1)

        guest.type.assert_called_once()
        guest.keys.assert_not_called()
        guest.wait_for.assert_not_called()
        guest.stop.assert_called_once_with()

    def test_start_rejects_exit_while_confirming_the_settled_desktop(self):
        run = LongRun(Path("bundle"), Path("unused"), "en", 1)
        guest = Mock()
        guest.process.poll.return_value = None
        opening = [LOGIN_COMMITTED, DESKTOP_READY]

        def read_serial():
            if guest.settle.call_count == 2:
                guest.process.poll.return_value = 0
            return opening if guest.keys.called else []

        guest.lines.side_effect = read_serial
        run.s.boot = Mock(return_value=guest)
        run.s.register = Mock()
        with patch("run_main_image_longrun.rss_kib", return_value=5_120) as rss:
            with self.assertRaisesRegex(FlowError, "guest exited before Desktop timing"):
                run.start(1)

        rss.assert_not_called()
        guest.stop.assert_called_once_with()

    def test_start_rejects_fatal_serial_before_sending_unlock_input(self):
        for cycle in (1, 2):
            with self.subTest(cycle=cycle):
                run = LongRun(Path("bundle"), Path("unused"), "en", 1)
                guest = Mock()
                display = f"{DISPLAY_READY} result=ok"
                fatal = ["kernel: Out of memory: Killed process"]
                guest.lines.side_effect = (
                    ([[display]] if cycle == 2 else []) +
                    [fatal, [LOGIN_COMMITTED, DESKTOP_READY], [LOGIN_COMMITTED, DESKTOP_READY]]
                )
                run.s.boot = Mock(return_value=guest)
                run.s.register = Mock()

                with (patch("run_main_image_longrun.rss_kib", return_value=5120),
                      self.assertRaisesRegex(FlowError, "guest OOM")):
                    run.start(cycle)
                guest.type.assert_not_called()
                guest.keys.assert_not_called()
                guest.stop.assert_called_once_with()

    def test_start_rejects_oom_while_waiting_for_the_desktop_frame(self):
        run = LongRun(Path("bundle"), Path("unused"), "en", 1)
        guest = Mock()
        guest.process.poll.return_value = None
        opening = [LOGIN_COMMITTED, DESKTOP_READY]
        guest.lines.side_effect = [
            [], [], opening, opening + ["kernel: Out of memory: Killed process"],
        ]
        run.s.boot = Mock(return_value=guest)
        run.s.register = Mock()

        with patch("run_main_image_longrun.rss_kib", return_value=5_120) as rss:
            with self.assertRaisesRegex(FlowError, "guest OOM"):
                run.start(1)

        rss.assert_not_called()
        guest.stop.assert_called_once()

    def test_start_rechecks_session_and_health_after_desktop_memory_sample(self):
        opening = [LOGIN_COMMITTED, DESKTOP_READY]
        for fault, error in (
            ("nagi-init: release Login revoked stage=after_app", "Session continuity was revoked"),
            ("oom-kill: synthetic", "guest OOM"),
        ):
            with self.subTest(fault=fault):
                run = LongRun(Path("bundle"), Path("unused"), "en", 1)
                guest = Mock()
                guest.process.poll.return_value = None
                guest.lines.side_effect = [[], [], opening, opening]
                run.s.boot = Mock(return_value=guest)
                run.s.register = Mock()

                def sample(_guest):
                    guest.lines.side_effect = None
                    guest.lines.return_value = opening + [fault]
                    return 5_120

                with patch("run_main_image_longrun.rss_kib", side_effect=sample):
                    with self.assertRaisesRegex(FlowError, error):
                        run.start(1)

                guest.stop.assert_called_once_with()

    def test_revocation_during_after_apps_rss_aborts_before_sign_out(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 1)
        run.unlock_screen = b"unlock"
        guest = Mock(**{"process.returncode": 0})
        guest.stop.return_value = True
        guest.process.poll.return_value = None
        guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
        guest.settle.return_value = run.unlock_screen
        run.kept = Mock(return_value=True)
        run.open_app = Mock()
        run.s.note = Mock()
        run.s.shot = Mock()
        run.start = Mock(return_value=(guest, {}))

        def sample_rss(_guest):
            guest.lines.return_value.append("nagi-init: release Login revoked stage=after_app")
            return 5120

        with (patch("run_main_image_longrun.rss_kib", side_effect=sample_rss) as rss,
              patch("run_main_image_longrun.read_data") as read_data):
            with self.assertRaisesRegex(FlowError, "Session continuity was revoked"):
                run.cycle(1)

        rss.assert_called_once_with(guest)
        run.s.shot.assert_not_called()
        guest.settle.assert_not_called()
        read_data.assert_not_called()
        self.assertEqual(run.timings, [])
        guest.stop.assert_called_once_with()

    def test_wrong_sign_out_frame_prevents_cycle_readback(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 1)
        run.unlock_screen = b"unlock"
        guest = Mock(**{"process.returncode": 0})
        guest.stop.return_value = True
        guest.process.poll.return_value = None
        guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
        guest.settle.return_value = b"desktop"
        run.kept = Mock(return_value=True)
        run.open_app = Mock()
        run.s.note = Mock()
        run.s.shot = Mock()
        run.start = Mock(return_value=(guest, {}))

        with (patch("run_main_image_longrun.rss_kib", return_value=5120),
              patch("run_main_image_longrun.read_data") as read_data):
            with self.assertRaisesRegex(FlowError, "did not return to Unlock"):
                run.cycle(1)

        read_data.assert_not_called()
        self.assertEqual(run.timings, [])
        guest.stop.assert_called_once_with()

    def test_sign_out_stops_before_second_tab_after_session_revocation(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 1)
        guest = Mock()
        guest.process.poll.return_value = None
        guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
        sent = []

        def send_keys(*keys):
            for key in keys:
                sent.append(key)
                if key == "tab":
                    guest.lines.return_value.append("nagi-init: release Login revoked stage=sign_out")

        guest.keys.side_effect = send_keys
        with self.assertRaisesRegex(FlowError, "Session continuity was revoked"):
            run.send_sign_out(guest)
        self.assertEqual(sent, ["esc", "tab"])

    def test_cycle_rechecks_session_between_after_apps_rss_and_sign_out(self):
        for failure_point in ("files screenshot", "sign-out focus pause"):
            with self.subTest(failure_point=failure_point):
                run = LongRun(Path("unused"), Path("unused"), "en", 1)
                run.unlock_screen = b"unlock"
                guest = Mock(**{"process.returncode": 0})
                guest.stop.return_value = True
                guest.process.poll.return_value = None
                guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
                guest.settle.return_value = run.unlock_screen
                run.start = Mock(return_value=(guest, {}))
                run.open_app = Mock()
                run.kept = Mock(return_value=True)
                run.s.note = Mock()
                run.s.shot = Mock()

                def revoke():
                    guest.lines.return_value.append("nagi-init: release Login revoked stage=after_app")

                def pause():
                    if guest.keys.call_args_list[-2:] == [call("tab"), call("tab")]:
                        revoke()

                if failure_point == "files screenshot":
                    run.s.shot.side_effect = lambda *_args: revoke()
                else:
                    guest.pause.side_effect = pause

                with (patch("run_main_image_longrun.rss_kib", return_value=5120),
                      patch("run_main_image_longrun.read_data") as read_data):
                    with self.assertRaisesRegex(FlowError, "Session continuity was revoked"):
                        run.cycle(1)

                if failure_point == "files screenshot":
                    self.assertNotIn(call("tab"), guest.keys.call_args_list)
                else:
                    self.assertEqual(guest.keys.call_args_list[-2:], [call("tab"), call("tab")])
                guest.settle.assert_not_called()
                read_data.assert_not_called()
                self.assertEqual(run.timings, [])
                guest.stop.assert_called_once_with()

    def test_sign_out_rejects_lost_session_before_readback(self):
        for changed_at in ("frame", "quit", "none"):
            with self.subTest(changed_at=changed_at):
                run = LongRun(Path("unused"), Path("unused"), "en", 1)
                run.unlock_screen = b"unlock"
                guest = Mock(**{"process.returncode": 0})
                guest.process.poll.return_value = None
                guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
                run.start = Mock(return_value=(guest, {}))
                run.open_app = Mock()
                run.kept = Mock(return_value=True)
                run.s.note = Mock()
                run.s.shot = Mock()
                run.s.verify_data_identity = Mock()
                run.s.data_identity = Path(__file__).stat()

                def revoke():
                    guest.lines.return_value.append("nagi-init: release Login revoked stage=fixture")

                def settle(_path):
                    if changed_at == "frame":
                        revoke()
                    return run.unlock_screen

                def stop():
                    if changed_at == "quit":
                        revoke()
                    return True

                guest.settle.side_effect = settle
                guest.stop.side_effect = stop
                with (patch("run_main_image_longrun.rss_kib", return_value=5120),
                      patch("run_main_image_longrun.read_data", return_value=Mock(repairs=[])) as read):
                    if changed_at == "none":
                        run.cycle(1)
                        self.assertEqual(len(run.timings), 1)
                        read.assert_called_once_with(
                            run.s.data, expected_identity=run.s.data_identity,
                        )
                    else:
                        with self.assertRaisesRegex(FlowError, "Session continuity was revoked"):
                            run.cycle(1)
                        self.assertEqual(run.timings, [])
                        read.assert_not_called()
                guest.stop.assert_called_once_with()

    def test_cycle_timing_requires_successful_stopped_data_readback(self):
        for outcome in ("read error", "lost save", "kept"):
            with self.subTest(outcome=outcome):
                run = LongRun(Path("unused"), Path("unused"), "en", 2)
                run.unlock_screen = b"unlock"
                earlier = {"cycle": 1, "signed out": True}
                run.timings.append(earlier)
                guest = Mock(**{"process.returncode": 0})
                guest.process.poll.return_value = None
                guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
                guest.settle.return_value = run.unlock_screen
                guest.stop.return_value = True
                run.start = Mock(return_value=(guest, {"cycle": 2}))
                run.open_app = Mock()
                run.kept = Mock(return_value=outcome == "kept")
                run.s.note = Mock()
                run.s.shot = Mock()
                run.s.verify_data_identity = Mock()
                run.s.data_identity = Path(__file__).stat()

                with (patch("run_main_image_longrun.rss_kib", return_value=5120),
                      patch("run_main_image_longrun.read_data",
                            return_value=Mock(repairs=[])) as read):
                    if outcome == "read error":
                        read.side_effect = OSError("stopped Data could not be read")
                        with self.assertRaisesRegex(OSError, "could not be read"):
                            run.cycle(2)
                    elif outcome == "lost save":
                        with self.assertRaisesRegex(FlowError, "Data lost something"):
                            run.cycle(2)
                    else:
                        run.cycle(2)
                    read.assert_called_once_with(
                        run.s.data, expected_identity=run.s.data_identity,
                    )
                guest.stop.assert_called_once_with()
                self.assertEqual([entry["cycle"] for entry in run.timings],
                                 [1, 2] if outcome == "kept" else [1])
                if outcome == "kept":
                    self.assertIs(run.timings[-1]["signed out"], True)

    def test_clean_exit_during_sign_out_frame_does_not_count_as_sign_out(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 1)
        run.unlock_screen = b"unlock"
        guest = Mock(**{"process.returncode": 0})
        guest.stop.return_value = True
        guest.process.poll.return_value = None
        guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
        run.kept = Mock(return_value=True)

        def settle(_path):
            guest.process.poll.return_value = 0
            return run.unlock_screen

        guest.settle.side_effect = settle
        run.open_app = Mock()
        run.s.note = Mock()
        run.s.shot = Mock()
        run.start = Mock(return_value=(guest, {}))
        with (patch("run_main_image_longrun.rss_kib", return_value=5120),
              patch("run_main_image_longrun.read_data") as read_data):
            with self.assertRaisesRegex(FlowError, "guest exited before confirming sign-out"):
                run.cycle(1)

        read_data.assert_not_called()
        self.assertEqual(run.timings, [])
        guest.stop.assert_called_once_with()

    def test_cycle_stops_typing_when_app_text_loses_the_session(self):
        for app, text_prefix in (("notes", "Cy"), ("calendar", "Cy"), ("files", "cy")):
            with self.subTest(app=app):
                run = LongRun(Path("unused"), Path("unused"), "en", 1)
                guest = Mock()
                guest.process.poll.return_value = None
                guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
                run.start = Mock(return_value=(guest, {}))
                sent = []
                current_app = None
                prefix_keys = list(map(qcode, text_prefix))

                def open_app(_guest, _timing, name, *, tab):
                    nonlocal current_app
                    current_app = name
                    sent.clear()

                def send_keys(*keys):
                    for key in keys:
                        sent.append(key)
                        if current_app == app and sent[-2:] == prefix_keys:
                            guest.lines.return_value.append(LOGIN_REVOKED + "fixture")

                run.open_app = open_app
                guest.keys.side_effect = send_keys
                guest.type.side_effect = lambda text: Guest.type(guest, text)
                with (patch("run_main_image_longrun.rss_kib", return_value=5120),
                      patch("run_main_image_longrun.read_data") as read):
                    with self.assertRaisesRegex(FlowError, "Session continuity was revoked"):
                        run.cycle(1)
                self.assertEqual(sent, ["ret" if app == "notes" else "n", *prefix_keys])
                self.assertEqual(run.timings, [])
                guest.stop.assert_called_once_with()
                read.assert_not_called()

    def test_size_limits_stop_sending_text_or_submit_when_session_is_revoked(self):
        for revoke_after in (1, 50, 138):
            with self.subTest(revoke_after=revoke_after):
                run = LongRun(Path("unused"), Path("unused"), "en", 11)
                guest = Mock()
                guest.process.poll.return_value = None
                guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
                run.start = Mock(return_value=(guest, {}))

                sent = []

                def send_keys(*names):
                    for name in names:
                        sent.append(name)
                        if len(sent) == revoke_after + 2:
                            guest.lines.return_value.append(LOGIN_REVOKED + "fixture")

                guest.keys.side_effect = send_keys
                guest.type.side_effect = lambda value: Guest.type(guest, value)
                with patch("run_main_image_longrun.read_data") as read:
                    with self.assertRaisesRegex(FlowError, "Session continuity was revoked"):
                        run.sizes_part()
                title = ("Long title " * 20)[:128] + "X" * 10
                self.assertEqual(sent, ["ret", "n", *map(qcode, title[:revoke_after])])
                guest.stop.assert_called_once_with()
                read.assert_not_called()

    def test_size_limits_require_live_sign_out_and_unlock_before_readback(self):
        for outcome in ("wrong frame", "revoked at capture", "revoked at stop", "normal"):
            with self.subTest(outcome=outcome):
                run = LongRun(Path("unused"), Path("unused"), "en", 11)
                run.unlock_screen = b"unlock"
                guest = Mock(**{"process.returncode": 0})
                guest.process.poll.return_value = None
                guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
                run.start = Mock(return_value=(guest, {}))
                run.s.verify_data_identity = Mock()
                run.s.data_identity = Path(__file__).stat()

                def settle(path, **_kwargs):
                    self.assertEqual(path.suffix, ".png")
                    frame = b"desktop" if outcome == "wrong frame" else run.unlock_screen
                    guest.last = frame
                    if outcome == "revoked at capture":
                        guest.lines.return_value.append(LOGIN_REVOKED + "fixture")
                    path.write_bytes(frame)
                    return frame

                def stop():
                    if outcome == "revoked at stop":
                        guest.lines.return_value.append(LOGIN_REVOKED + "fixture")
                    return True

                output = Path(self.enterContext(tempfile.TemporaryDirectory()))
                run.s.output = output
                shot = run.s.shot
                def capture(guest, name, step, **kwargs):
                    if name == "signed-out-after-sizes":
                        return shot(guest, name, step, **kwargs)
                    return b"app"

                run.s.shot = Mock(side_effect=capture)
                guest.settle.side_effect = settle
                guest.stop.side_effect = stop
                view = Mock(repairs=[], notes={}, calendar=b"", files=[])
                with (patch("run_main_image_longrun.type_long"),
                      patch("run_main_image_longrun.calendar_title", return_value=None),
                      patch("run_main_image_longrun.read_data", return_value=view) as read):
                    if outcome == "normal":
                        run.sizes_part()
                        read.assert_called_once_with(
                            run.s.data, expected_identity=run.s.data_identity,
                        )
                    else:
                        message = ("did not return to Unlock" if outcome == "wrong frame"
                                   else "Session continuity was revoked")
                        with self.assertRaisesRegex(FlowError, message):
                            run.sizes_part()
                        read.assert_not_called()
                        self.assertEqual(run.sizes, {})
                    self.assertEqual(bool(list(output.iterdir())),
                                     outcome in ("normal", "revoked at stop"))
                guest.stop.assert_called_once_with()

    def test_cycle_and_size_limits_preserve_operation_failure_when_cleanup_fails(self):
        for phase in ("cycle", "sizes_part"):
            with self.subTest(phase=phase):
                run = LongRun(Path("unused"), Path("unused"), "en", 11)
                guest = Mock()
                guest.process.poll.return_value = None
                guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
                guest.keys.side_effect = FlowError("synthetic input failure")
                guest.stop.side_effect = OSError("synthetic cleanup failure")
                run.start = Mock(return_value=(guest, {}))
                with patch("run_main_image_longrun.read_data") as read_data:
                    with self.assertRaisesRegex(FlowError, "synthetic input failure") as caught:
                        if phase == "cycle":
                            run.cycle(1)
                        else:
                            run.sizes_part()
                self.assertIsInstance(caught.exception.__cause__, OSError)
                guest.stop.assert_called_once()
                read_data.assert_not_called()
                self.assertEqual(run.timings, [])
                self.assertEqual(run.sizes, {})

    def test_registration_failure_reaps_guest_and_keeps_original_error(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        guest = Mock()
        guest.stop.side_effect = OSError("no serial available")
        run.s.boot = Mock(return_value=guest)
        run.s.register = Mock(side_effect=FlowError("registration failed"))

        with self.assertRaisesRegex(FlowError, "registration failed"):
            run.start(1)
        guest.stop.assert_called_once()

    def test_interrupted_start_reaps_guest_and_preserves_the_interrupt(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 1)
        guest = Mock()
        interrupted = KeyboardInterrupt()
        guest.boot_media.side_effect = interrupted
        guest.stop.side_effect = OSError("no serial available")
        run.s.boot = Mock(return_value=guest)

        with self.assertRaises(KeyboardInterrupt) as caught:
            run.start(1)

        self.assertIs(caught.exception, interrupted)
        self.assertIsInstance(caught.exception.__cause__, OSError)
        guest.stop.assert_called_once()

    def test_invalid_startup_rss_stops_guest_and_preserves_the_sample_error(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        guest = Mock()
        guest.process.poll.return_value = None
        guest.lines.side_effect = [[], []] + [[LOGIN_COMMITTED, DESKTOP_READY]] * 2
        guest.stop.side_effect = OSError("no serial available")
        run.s.boot = Mock(return_value=guest)
        run.s.register = Mock()
        with patch("run_main_image_longrun.rss_kib", side_effect=ValueError("missing RSS")):
            with self.assertRaisesRegex(ValueError, "missing RSS"):
                run.start(1)
        guest.stop.assert_called_once()

    def test_wrong_inserted_media_stops_before_registration_or_input(self):
        run = LongRun(Path("bundle"), Path("unused"), "en", 1)
        guest = Mock()
        guest.boot_media.side_effect = FlowError("boot media differ from fixed images")
        run.s.boot = Mock(return_value=guest)
        run.s.register = Mock()

        with patch("run_main_image_longrun.rss_kib", return_value=5_120):
            with self.assertRaisesRegex(FlowError, "boot media differ"):
                run.start(1)
        guest.boot_media.assert_called_once_with(Path("bundle"))
        run.s.register.assert_not_called()
        guest.keys.assert_not_called()
        guest.stop.assert_called_once()
        self.assertEqual(run.boot_media, [])

    def test_start_records_normalized_media_before_registration(self):
        run = LongRun(Path("bundle"), Path("unused"), "en", 1)
        guest = Mock()
        guest.process.poll.return_value = None
        guest.lines.side_effect = [[], []] + [[LOGIN_COMMITTED, DESKTOP_READY]] * 3
        guest.boot_media.return_value = ["system", "data"]
        run.s.boot = Mock(return_value=guest)
        run.s.register = Mock(side_effect=lambda _guest: self.assertEqual(
            run.boot_media, [{"cycle": 1, "disks": ["system", "data"]}],
        ))

        with patch("run_main_image_longrun.rss_kib", return_value=5_120):
            started, timing = run.start(1)
        self.assertIs(started, guest)
        self.assertEqual(timing["qemu rss mib at desktop"], 5.0)
        guest.stop.assert_not_called()

    def test_unlock_latency_rejects_session_already_started_before_input(self):
        run = LongRun(Path("bundle"), Path("unused"), "en", 1)
        guest = Mock()
        guest.lines.return_value = [LOGIN_COMMITTED, DESKTOP_READY]
        run.s.boot = Mock(return_value=guest)
        run.s.register = Mock()

        with patch("run_main_image_longrun.rss_kib", return_value=5_120):
            with self.assertRaisesRegex(FlowError, "before Unlock"):
                run.start(1)

        guest.type.assert_not_called()
        guest.keys.assert_not_called()
        guest.stop.assert_called_once()

    def test_unlock_latency_rejects_substring_only_desktop_marker(self):
        run = LongRun(Path("bundle"), Path("unused"), "en", 1)
        guest = Mock()
        guest.process.poll.return_value = None
        guest.lines.side_effect = [[], [], [LOGIN_COMMITTED, f"unrelated: {DESKTOP_READY}"]]
        run.s.boot = Mock(return_value=guest)
        run.s.register = Mock()

        with patch("run_main_image_longrun.rss_kib", return_value=5_120):
            with self.assertRaisesRegex(FlowError, "original Session and Desktop"):
                run.start(1)

        guest.stop.assert_called_once()

    def test_unverified_bundle_cannot_reach_the_first_boot(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "bundle"
            bundle.mkdir()
            (bundle / "build.json").write_text('{"source": "unverified"}')
            (bundle / "data-template.raw").write_bytes(b"fixture")
            output = root / "report"
            output.mkdir()
            run = LongRun(bundle, output, "en", 11)
            run.cycle = Mock(side_effect=AssertionError("must not boot an unverified bundle"))
            result = run.run("1" * 40)
            run.cycle.assert_not_called()
            self.assertIs(result["passed"], False)
            self.assertEqual(result["scope"], "development_guest")
            self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_optional_child_bundle_requires_the_matching_same_boot_measurement(self):
        for require_failure, measure in ((False, False), (False, True), (True, False)):
            with self.subTest(require_failure=require_failure, measure=measure), \
                 tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                bundle = root / "bundle"
                bundle.mkdir()
                (bundle / "data-template.raw").write_bytes(b"fixture")
                run = LongRun(bundle, root / "report", "en", 1)
                run.cycle = Mock()
                run.sizes_part = Mock()
                run.same_boot_part = Mock()
                with patch("run_main_image_longrun.evidence", return_value={
                    "optional_child_failure": True,
                    "artifacts": {"data-template.raw": hashlib.sha256(b"fixture").hexdigest()},
                }):
                    result = run.run("1" * 40, measure_same_boot=measure,
                                     require_optional_child_failure=require_failure)

                run.cycle.assert_not_called()
                self.assertFalse(result["passed"])
                self.assertIn("same-boot measurement", result["error"])
                self.assertFalse((root / "report/run/data.raw").exists())

    def test_data_copy_must_equal_the_verified_template_before_first_boot(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "bundle"
            bundle.mkdir()
            source = "1" * 40
            contents = {"kernel.bzImage": b"kernel", "system.raw": b"system",
                        "data-template.raw": b"data",
                        "initramfs.cpio": newc([("init", 0o100755, b"init")], {})}
            for name, data in contents.items():
                (bundle / name).write_bytes(data)
            digests = {name: hashlib.sha256(data).hexdigest()
                       for name, data in dict(contents, init=b"init").items()}
            (bundle / "build.json").write_text(json.dumps(dict(digests, source=source)))

            output = root / "report"
            output.mkdir()
            run = LongRun(bundle, output, "en", 11)
            run.cycle = Mock(side_effect=AssertionError("wrong Data reached a boot"))
            with patch("run_main_image_longrun.shutil.copyfile",
                       side_effect=lambda _template, data: data.write_bytes(b"wrong")):
                result = run.run(source)

            run.cycle.assert_not_called()
            self.assertIs(result["passed"], False)
            self.assertEqual(result["artifacts"], digests)
            self.assertIn("Data copy", result["error"])
            self.assertFalse((output / "run/data.raw").exists())

    def test_successful_load_receipt_keeps_the_exact_verified_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "bundle"
            bundle.mkdir()
            source = "3" * 40
            contents = {
                "kernel.bzImage": b"fixed kernel",
                "initramfs.cpio": newc([("init", 0o100755, b"fixed init")], {}),
                "system.raw": b"fixed system",
                "data-template.raw": b"fixed data template",
            }
            for name, content in contents.items():
                (bundle / name).write_bytes(content)
            digests = {name: hashlib.sha256(content).hexdigest()
                       for name, content in dict(contents, init=b"fixed init").items()}
            (bundle / "build.json").write_text(json.dumps(dict(digests, source=source)))

            output = root / "report"
            run = LongRun(bundle, output, "ja", 1)
            run.cycle = Mock()
            run.sizes_part = Mock()
            run.trends = Mock(return_value={"synthetic": "trend result"})
            run.timings.append({"cycle": 1, "signed out": True})

            result = run.run(source)

            run.cycle.assert_called_once_with(1)
            self.assertIs(result["passed"], True)
            self.assertEqual(result["source"], source)
            self.assertEqual(result["artifacts"], digests)
            self.assertEqual(result["trends"], {"synthetic": "trend result"})
            self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_failure_receipt_filters_the_login_value_and_preserves_the_failure(self):
        for detail_contains_login, scrub_detects_login in (
            (True, False), (False, True),
        ):
            with self.subTest(detail_contains_login=detail_contains_login,
                              scrub_detects_login=scrub_detects_login), \
                 tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                run = LongRun(root / "bundle", root / "report", "en", 1)
                output = run.s.output
                detail = (f"fixture failed with {run.s.password}" if detail_contains_login
                          else "fixture failed before boot")

                def make_evidence(*args):
                    if scrub_detects_login:
                        (output / "diagnostic.log").write_text(run.s.password)
                    raise ValueError(detail)

                with patch("run_main_image_longrun.evidence", side_effect=make_evidence):
                    result = run.run("1" * 40)

                self.assertIs(result["passed"], False)
                self.assertFalse(run.s.password in (output / "result.json").read_text(),
                                 "the receipt contains the synthetic sign-in value")
                self.assertEqual(json.loads((output / "result.json").read_text()), result)
                if detail_contains_login:
                    self.assertNotIn("error", result)
                else:
                    self.assertEqual(result["error"], detail)
                self.assertEqual(result["error_type"], "ValueError")
                if scrub_detects_login:
                    self.assertIs(result["evidence_secret_scrubbed"], True)
                    self.assertFalse((output / "diagnostic.log").exists())

    def test_partial_result_write_does_not_publish_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            run = LongRun(root / "bundle", root / "report", "en", 1)
            failed_write = OSError("synthetic result write failure")
            original_write = Path.write_text

            def partial_write(path, content, *args, **kwargs):
                if path.name == "result.json":
                    original_write(path, content[:10], *args, **kwargs)
                    raise failed_write
                return original_write(path, content, *args, **kwargs)

            with (patch("run_main_image_longrun.evidence", side_effect=ValueError("fixture")),
                  patch.object(Path, "write_text", autospec=True, side_effect=partial_write)):
                with self.assertRaises(OSError) as caught:
                    run.run("1" * 40)

            self.assertIs(caught.exception, failed_write)
            self.assertEqual(list(run.s.output.iterdir()), [run.s.run])

    def test_byte_identical_data_replacement_cannot_supply_the_second_cycle(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "bundle"
            bundle.mkdir()
            template = bundle / "data-template.raw"
            template.write_bytes(b"fixture")
            run = LongRun(bundle, root / "report", "en", 2)

            def cycle(number):
                if number == 2:
                    run.s.boot()
                else:
                    replacement = run.s.data.with_suffix(".replacement")
                    replacement.write_bytes(run.s.data.read_bytes())
                    replacement.replace(run.s.data)

            run.cycle = Mock(side_effect=cycle)
            run.sizes_part = Mock(side_effect=AssertionError("replaced Data reached size checks"))
            with patch("run_main_image_longrun.evidence", return_value={
                "artifacts": {"data-template.raw": hashlib.sha256(template.read_bytes()).hexdigest()},
            }), patch("run_main_image_scenarios.Guest") as guest:
                result = run.run("1" * 40)

            guest.assert_not_called()
            self.assertFalse(result["passed"])
            self.assertIn("original Data copy was replaced", result["error"])
            run.sizes_part.assert_not_called()

    def test_regressions_in_rss_and_latency_use_their_respective_limits(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        for cycle in range(1, 12):
            late = cycle >= 7
            run.timings.append({
                "cycle": cycle,
                "to display taken": 1.0,
                "unlock to desktop": 1.0,
                "qemu rss mib at desktop": 126.0 if late else 100.0,
                "open notes": 2.01 if late else 1.0,
                "open calendar": 2.0 if late else 1.0,
                "open files": 1.0,
                "qemu rss mib after apps": 125.0 if late else 100.0,
            })

        report = run.trends()
        self.assertEqual(report["qemu rss mib at desktop"]["limit"], 125.0)
        self.assertEqual(report["open notes"]["limit"], 2.0)
        self.assertFalse(run.checks["qemu rss mib at desktop does not grow with use"])
        self.assertFalse(run.checks["open notes does not grow with use"])
        self.assertTrue(run.checks["qemu rss mib after apps does not grow with use"])
        self.assertTrue(run.checks["open calendar does not grow with use"])
