import json
import os
from pathlib import Path
from subprocess import TimeoutExpired
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import Mock, patch
from uuid import uuid4

from run_system_ab_flow import write_failure
from run_system_ab_guest import (
    DESKTOP_READY, GuestExitedBeforeReady, GuestReadinessTimeout, GuestStartupFailure,
    guest_argv, observe_guest, reject_startup_failure, wait_for_ready,
)
from system_ab_selection import Bundle
from system_ab_trial_boot import ProjectedTrialBoot
from system_ab_update import BootHealth, BootPlan


def qmp_socket_from_launch(launch):
    argv = launch.args[0]
    endpoint = argv[argv.index("-qmp") + 1]
    return launch.kwargs["cwd"] / endpoint.removeprefix("unix:").split(",", 1)[0]


class SystemABGuestTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.quit_command = self.enterContext(patch("run_system_ab_guest.qmp_command"))
        self.plan = BootPlan(
            self.root / "selected", self.root / "single,data.raw", Bundle("B", "trial"), uuid4(), "5" * 64
        )

    def test_public_receipt_preserves_only_fixed_identity_recovery_kind(self):
        checkpoint = "nagi-init: boot service package verified generation=7\n"
        prefix = "nagi-init: release Identity recovery rejected ("
        for diagnostic, kind in (
            ('Principal(Custom { error: "private fixture detail" })', "principal"),
            ('Data(Custom { error: "private fixture detail" })', "data"),
            ("Recovery(CatalogMismatch)", "identity-recovery"),
            ('LiveEffect(Custom { error: "private fixture detail" })', "live-effect"),
            ('Unexpected(Custom { error: "private fixture detail" })', None),
            ('PrincipalForged("private fixture detail")', None),
            ('Principal "private fixture detail"', None),
        ):
            with self.subTest(diagnostic=diagnostic):
                serial = checkpoint + prefix + diagnostic + ")\r\n"
                with self.assertRaises(GuestStartupFailure) as caught:
                    reject_startup_failure(serial)
                output = self.root / "failure.json"
                write_failure(output, [], [], "unconfirmed-b", caught.exception, "fallback", {})
                public = output.read_text()
                expected = {
                    "phase": "unconfirmed-b",
                    "reason": "pid1:identity-recovery",
                    "last_pid1_checkpoint": "boot-service-verified",
                }
                if kind is not None:
                    expected["identity_recovery_kind"] = kind
                self.assertEqual(json.loads(public)["failure"], expected)
                for text in ("private fixture detail", "CatalogMismatch", "PrincipalForged"):
                    self.assertNotIn(text, public)
                    self.assertNotIn(text, str(caught.exception))

    def test_uses_selected_read_only_system_and_same_writable_data(self):
        argv = guest_argv(self.plan)
        self.assertEqual(argv[argv.index("-qmp") + 1], "unix:qmp.sock,server=on,wait=off")
        self.assertIn("none", argv)
        self.assertIn(f"if=none,file={self.plan.system / 'system.raw'},format=raw,readonly=on,id=systemdisk",
                      argv)
        self.assertIn(f"if=none,file={self.root / 'single,,data.raw'},format=raw,id=datadisk", argv)

    def test_readiness_uses_new_process_and_attempt(self):
        def launch(_argv, *, cwd, **_options):
            (cwd / "serial.log").write_text(DESKTOP_READY + "\r\n", encoding="utf-8")
            return process

        process = Mock()
        process.poll.return_value = None
        process.wait.return_value = 0
        with patch("run_system_ab_guest.subprocess.Popen", side_effect=launch) as starter:
            result = observe_guest(self.plan, self.root / "new-boot")
            self.assertEqual(result, BootHealth(self.plan.bundle, self.plan.attempt))
            self.quit_command.assert_called_once_with(qmp_socket_from_launch(starter.call_args), "quit", 5)
            process.terminate.assert_not_called()
            with self.assertRaises(FileExistsError):
                observe_guest(self.plan, self.root / "new-boot")
            starter.assert_called_once()

    def test_deep_output_uses_the_same_short_socket_for_bind_and_quit(self):
        output = self.root / ("deep-" + "x" * 110)
        process = Mock()
        process.poll.return_value = None
        process.wait.return_value = 0

        def launch(argv, *, cwd, **_options):
            endpoint = argv[argv.index("-qmp") + 1]
            socket = cwd / endpoint.removeprefix("unix:").split(",", 1)[0]
            self.assertLess(len(os.fsencode(socket)), 104)
            self.assertEqual(socket.parent.stat().st_mode & 0o777, 0o700)
            self.quit_command.side_effect = lambda target, *_: self.assertEqual(target, socket)
            (cwd / "serial.log").write_text(DESKTOP_READY + "\n", encoding="utf-8")
            return process

        with patch("run_system_ab_guest.subprocess.Popen", side_effect=launch):
            self.assertEqual(
                observe_guest(self.plan, output), BootHealth(self.plan.bundle, self.plan.attempt),
            )
        self.quit_command.assert_called_once()
        self.assertFalse(self.quit_command.call_args.args[0].parent.exists())

    def test_projected_boot_requires_exact_complete_c3_readback_after_exit(self):
        archive = b"private boot archive"
        prefix = "NAGI_DEV_AB_C3_READBACK "
        attempt = self.plan.attempt
        readback = (f"{prefix}system_sha256={'a' * 64} journal_attempt={attempt} "
                    "mode=trial data_uuid=675f8a0e-2d74-4c5a-ad9d-dd5ad8f20c12")
        process = Mock()
        process.poll.return_value = None
        process.wait.return_value = 0
        for label, receipt, accepted in (
            ("valid", readback + "\n", True),
            ("missing", "", False),
            ("incomplete", readback, False),
            ("wrong-attempt", readback.replace(str(attempt), str(uuid4())) + "\n", False),
            ("wrong-data", readback.replace("675f8a0e", "b75f8a0e") + "\n", False),
            ("wrong-mode", readback.replace("mode=trial", "mode=confirmed") + "\n", False),
            ("duplicate", (readback + "\n") * 2, False),
        ):
            with self.subTest(label=label):
                def launch(argv, *, cwd, **_options):
                    projected = Path(argv[argv.index("-initrd") + 1])
                    self.assertEqual(projected.parent, cwd)
                    self.assertEqual(projected.read_bytes(), archive)
                    self.assertEqual(projected.stat().st_mode & 0o777, 0o600)
                    (cwd / "serial.log").write_text(DESKTOP_READY + "\n", encoding="utf-8")
                    return process

                def finish(*, timeout):
                    with (self.root / label / "serial.log").open("a", encoding="utf-8") as serial:
                        serial.write(receipt)
                    return 0

                process.wait.side_effect = finish
                with patch("run_system_ab_guest.subprocess.Popen", side_effect=launch):
                    if accepted:
                        health = observe_guest(self.plan, self.root / label,
                                               projected_trial=ProjectedTrialBoot(archive, readback))
                        self.assertEqual(health, BootHealth(self.plan.bundle, attempt))
                    else:
                        with self.assertRaisesRegex(GuestStartupFailure, "exact C3 journal readback"):
                            observe_guest(self.plan, self.root / label,
                                          projected_trial=ProjectedTrialBoot(archive, readback))

    def test_reap_must_preserve_observed_serial_before_confirming_health(self):
        checkpoint = b"nagi-init: devtmpfs mounted before service startup\n"
        ready = (DESKTOP_READY + "\r\n").encode()
        observed = checkpoint + ready
        for label, stopped in (
            ("append", observed + b"clean shutdown\n"),
            ("readiness-lost", checkpoint + b"clean shutdown\n"),
            ("readiness-retained", b"rewritten startup\n" + ready),
        ):
            with self.subTest(label=label):
                directory = self.root / label
                serial = directory / "serial.log"
                process = Mock()
                process.poll.return_value = None

                def launch(*_args, **_kwargs):
                    serial.write_bytes(observed)
                    return process

                def finish(*, timeout):
                    serial.write_bytes(stopped)
                    return 0

                process.wait.side_effect = finish
                with patch("run_system_ab_guest.subprocess.Popen", side_effect=launch):
                    if label == "append":
                        self.assertEqual(
                            observe_guest(self.plan, directory),
                            BootHealth(self.plan.bundle, self.plan.attempt),
                        )
                    else:
                        with self.assertRaises(GuestStartupFailure) as caught:
                            observe_guest(self.plan, directory)
                        self.assertEqual(caught.exception.reason, "serial-continuity")
                        self.assertEqual(caught.exception.last_pid1_checkpoint, "devtmpfs-mounted")

    def test_readiness_waits_for_lf_after_cr(self):
        serial = self.root / "serial.log"
        serial.write_bytes((DESKTOP_READY + "\r").encode())
        process = Mock()
        process.poll.return_value = None

        def finish_line(_seconds):
            with serial.open("ab") as stream:
                stream.write(b"\n")

        with patch("run_system_ab_guest.time.sleep", side_effect=finish_line) as sleep:
            wait_for_ready(process, serial, timeout=1)
        sleep.assert_called_once()

    def test_ready_log_observed_after_process_exit_does_not_establish_readiness(self):
        serial = self.root / "serial.log"
        serial.write_bytes((DESKTOP_READY + "\n").encode())
        process = Mock()
        process.poll.side_effect = [None, 0]

        with self.assertRaises(GuestExitedBeforeReady):
            wait_for_ready(process, serial, timeout=1)

    def test_ready_log_observed_at_deadline_does_not_establish_readiness(self):
        serial = self.root / "serial.log"
        serial.write_bytes((DESKTOP_READY + "\n").encode())
        process = Mock()
        process.poll.return_value = None

        with patch("run_system_ab_guest.time.monotonic", side_effect=[10, 10, 11]):
            with self.assertRaises(GuestReadinessTimeout):
                wait_for_ready(process, serial, timeout=1)

    def test_startup_failure_takes_precedence_over_ready_marker(self):
        serial = self.root / "serial.log"
        process = Mock()
        process.poll.return_value = None
        for marker in ("nagi-init: startup failed", "Kernel panic - not syncing:"):
            with self.subTest(marker=marker):
                serial.write_text(f"{DESKTOP_READY}\r\n{marker} synthetic serial detail\r\n",
                                  encoding="utf-8")
                with self.assertRaises(GuestStartupFailure) as caught:
                    wait_for_ready(process, serial, timeout=1)
                self.assertEqual(str(caught.exception),
                                 f"System trial reported a Linux startup failure ({marker!r})")

    def test_generic_failure_records_only_the_last_checkpoint_before_stop(self):
        serial = self.root / "serial.log"
        process = Mock()
        process.poll.return_value = None
        for failure in ("nagi-init: startup failed", "Kernel panic - not syncing:"):
            with self.subTest(failure=failure):
                serial.write_text(
                    "nagi-init: devtmpfs mounted before service startup\r\n"
                    "nagi-init: boot service package verified generation=123456\r\n"
                    f"{failure} synthetic detail not for export\r\n"
                    "nagi-init: release Identity recovery and live C3 continuation verified\r\n",
                    encoding="utf-8",
                )
                with self.assertRaises(GuestStartupFailure) as caught:
                    wait_for_ready(process, serial, timeout=1)
                self.assertEqual(
                    getattr(caught.exception, "__notes__", []),
                    ["Last PID 1 checkpoint before failure: boot-service-verified"],
                )

    def test_failure_receipt_uses_first_stop_in_serial_order(self):
        serial = self.root / "serial.log"
        process = Mock()
        process.poll.return_value = None
        for first, expected, later in (
            ("Out of memory: Killed process", "out-of-memory",
             "nagi-init: release Identity recovery rejected (synthetic detail)"),
            ("nagi-init: startup failed", "pid1-startup", "Kernel panic - not syncing:"),
            ("Kernel panic - not syncing:", "kernel-panic",
             "nagi-init: release Identity recovery rejected (synthetic detail)"),
        ):
            with self.subTest(reason=expected):
                serial.write_bytes(
                    ("nagi-init: boot service package verified generation=123456\r\n"
                     f"{first} private fixture detail\r\n"
                     "nagi-init: release Identity recovery and live C3 continuation verified\r\n"
                     f"{later}").encode("utf-8"),
                )
                with self.assertRaises(GuestStartupFailure) as caught:
                    wait_for_ready(process, serial, timeout=1)
                self.assertEqual(caught.exception.reason, expected)
                self.assertEqual(caught.exception.last_pid1_checkpoint, "boot-service-verified")
                self.assertNotIn("private fixture detail", str(caught.exception))

    def test_pid1_startup_failure_reports_only_a_fixed_stage(self):
        serial = self.root / "serial.log"
        process = Mock()
        process.poll.return_value = None
        for prefix, stage in (
            ("nagi-init: release boot package inputs rejected (", "boot-package-inputs"),
            ("nagi-init: failed to mount devtmpfs (", "devtmpfs"),
            ("nagi-init: procfs/sysfs prerequisites failed (", "procfs-sysfs"),
            ("nagi-init: System boot stopped (", "system-mount"),
            ("nagi-init: Data mount stopped (", "data-mount"),
            ("nagi-init: release Data package store unavailable (", "data-package-store"),
            ("nagi-init: release System package admission failed (", "system-package-admission"),
            ("nagi-init: release Identity retirement unavailable (", "identity-retirement"),
        ):
            with self.subTest(stage=stage):
                serial.write_text(f"{prefix}synthetic detail not for export)",
                                  encoding="utf-8")
                with patch("run_system_ab_guest.time.sleep", side_effect=AssertionError("kept waiting")):
                    with self.assertRaises(GuestStartupFailure) as caught:
                        wait_for_ready(process, serial, timeout=1)
                self.assertEqual(str(caught.exception),
                                 f"System trial reported a Linux startup failure (pid1:{stage})")

    def test_development_package_store_failures_are_distinct(self):
        serial = self.root / "serial.log"
        process = Mock()
        process.poll.return_value = None
        for detail, stage in (
            ("boot package-store directory descriptor unavailable", "package-store-fd-missing"),
            ("cannot retain boot package directory (private detail)", "package-store-fd-retain"),
            ("package-store directory descriptor rejected (private detail)", "package-store-fd-rejected"),
            ("package-store restore/admission unavailable (private detail)", "package-store-restore"),
        ):
            with self.subTest(stage=stage):
                serial.write_text(
                    "nagi-init: devtmpfs mounted before service startup\r\n"
                    f"nagi-init: {detail}\r\n"
                    "nagi-init: startup failed (Unavailable); no service is ready\r\n",
                    encoding="utf-8",
                )
                with self.assertRaises(GuestStartupFailure) as caught:
                    wait_for_ready(process, serial, timeout=1)
                self.assertEqual(
                    str(caught.exception),
                    f"System trial reported a Linux startup failure (pid1:{stage})",
                )
                self.assertEqual(
                    caught.exception.__notes__,
                    ["Last PID 1 checkpoint before failure: devtmpfs-mounted"],
                )

    def test_ready_timeout_preserves_only_the_completed_checkpoint(self):
        serial = self.root / "serial.log"
        serial.write_text(
            "nagi-init: devtmpfs mounted before service startup\n"
            "nagi-init: boot service package verified generation=123456",
            encoding="utf-8",
        )
        process = Mock()
        process.poll.return_value = None

        with patch("run_system_ab_guest.time.monotonic", side_effect=(0, 0, 2)):
            with patch("run_system_ab_guest.time.sleep"):
                with self.assertRaises(TimeoutError) as caught:
                    wait_for_ready(process, serial, timeout=1)

        self.assertEqual(
            caught.exception.__notes__,
            ["Last PID 1 checkpoint before failure: devtmpfs-mounted"],
        )

    def test_guest_oom_before_reap_is_not_readiness(self):
        serial = self.root / "serial.log"
        process = Mock()
        process.poll.return_value = None
        for failure in ("Out of memory: Killed process", "oom-kill:", "OOM_REAPER:"):
            with self.subTest(failure=failure):
                serial.write_text(f"{DESKTOP_READY}\n{failure} synthetic detail",
                                  encoding="utf-8")
                with self.assertRaisesRegex(GuestStartupFailure, "out of memory"):
                    wait_for_ready(process, serial, timeout=1)

    def test_startup_failure_during_reap_prevents_health_confirmation(self):
        for label, failure in (
            ("pid1", "nagi-init: startup failed\n"),
            ("panic", "Kernel panic - not syncing: synthetic trace"),
            ("oom", "Out of memory: Killed process"),
        ):
            with self.subTest(label=label):
                directory = self.root / label
                serial = directory / "serial.log"
                process = Mock()
                process.poll.return_value = None

                def launch(*_args, **_kwargs):
                    serial.write_text(DESKTOP_READY + "\n", encoding="utf-8")
                    return process

                def finish(*, timeout):
                    with serial.open("a", encoding="utf-8") as log:
                        log.write(failure)
                    return 0

                process.wait.side_effect = finish
                with patch("run_system_ab_guest.subprocess.Popen", side_effect=launch) as starter:
                    with self.assertRaisesRegex(GuestStartupFailure, "startup failure"):
                        observe_guest(self.plan, directory)
                self.quit_command.assert_called_with(qmp_socket_from_launch(starter.call_args), "quit", 5)
                process.terminate.assert_not_called()
                process.wait.assert_called_once_with(timeout=20)

    def test_natural_exit_zero_before_requested_stop_prevents_health_confirmation(self):
        directory = self.root / "natural-exit-zero"
        process = Mock()
        process.poll.side_effect = [None, None, 0]

        def launch(*_args, **_kwargs):
            (directory / "serial.log").write_text(
                "nagi-init: devtmpfs mounted before service startup\n" + DESKTOP_READY + "\n",
                encoding="utf-8",
            )
            return process

        with patch("run_system_ab_guest.subprocess.Popen", side_effect=launch):
            with self.assertRaisesRegex(RuntimeError, "did not acknowledge the requested stop") as caught:
                observe_guest(self.plan, directory)
        self.assertEqual(caught.exception.last_pid1_checkpoint, "devtmpfs-mounted")
        process.terminate.assert_not_called()
        process.wait.assert_not_called()

    def test_exit_while_requesting_quit_prevents_health_confirmation(self):
        directory = self.root / "exit-at-quit"
        process = Mock()
        process.poll.side_effect = [None, None, None, 0]
        process.wait.return_value = 0

        def launch(*_args, **_kwargs):
            (directory / "serial.log").write_text(DESKTOP_READY + "\n", encoding="utf-8")
            return process

        self.quit_command.side_effect = ConnectionRefusedError
        with patch("run_system_ab_guest.subprocess.Popen", side_effect=launch) as starter:
            with self.assertRaisesRegex(RuntimeError, "did not acknowledge the requested stop"):
                observe_guest(self.plan, directory)
        self.quit_command.assert_called_once_with(qmp_socket_from_launch(starter.call_args), "quit", 5)

    def test_unsuccessful_exit_after_readiness_prevents_health_confirmation(self):
        for label, returncode, wait_results in (
            ("natural", 7, []),
            ("nonzero", None, [7]),
            ("unknown", None, [None]),
            ("forced", None, [TimeoutExpired("fixture", 20), TimeoutExpired("fixture", 20), 0]),
        ):
            with self.subTest(label=label):
                directory = self.root / label
                process = Mock()
                process.poll.side_effect = [None, None, returncode, None]
                process.wait.side_effect = wait_results

                def launch(*_args, **_kwargs):
                    (directory / "serial.log").write_text(DESKTOP_READY + "\n", encoding="utf-8")
                    return process

                with patch("run_system_ab_guest.subprocess.Popen", side_effect=launch):
                    with self.assertRaisesRegex(RuntimeError, "QEMU did not exit successfully"):
                        observe_guest(self.plan, directory)
                if label == "natural":
                    process.terminate.assert_not_called()
                    process.wait.assert_not_called()
                elif label == "forced":
                    process.kill.assert_called_once_with()

    def test_reap_failure_preserves_the_startup_failure(self):
        directory = self.root / "failed-startup"
        process = Mock()
        process.poll.return_value = None
        process.wait.side_effect = [TimeoutExpired("fixture", 20), TimeoutExpired("fixture", 20)]

        def launch(*_args, **_kwargs):
            (directory / "serial.log").write_text("nagi-init: startup failed\n", encoding="utf-8")
            return process

        with patch("run_system_ab_guest.subprocess.Popen", side_effect=launch):
            with self.assertRaisesRegex(GuestStartupFailure, "startup failure") as caught:
                observe_guest(self.plan, directory)
        self.assertIn("QEMU cleanup failed (TimeoutExpired)", caught.exception.__notes__)
        process.kill.assert_called_once_with()

    def test_exit_with_only_readiness_is_not_a_confirmed_boot(self):
        serial = self.root / "serial.log"
        serial.write_text(DESKTOP_READY + "\n", encoding="utf-8")
        process = Mock()
        process.poll.return_value = 1
        with self.assertRaisesRegex(RuntimeError, "QEMU exited before readiness") as caught:
            wait_for_ready(process, serial, timeout=1)
        self.assertNotIsInstance(caught.exception, GuestStartupFailure)
