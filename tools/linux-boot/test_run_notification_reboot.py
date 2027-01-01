import hashlib
import tempfile
import unittest
from itertools import product
from pathlib import Path
from unittest.mock import ANY, Mock, call, patch

from main_image_data import DataError
from notification_snapshot_receipt import (
    EXT4_MAGIC_OFFSET, EXT4_SUPERBLOCK_OFFSET, EXT4_UUID_OFFSET, pin_notification_data,
)
from run_main_image_flow import DISPLAY_READY, REGISTRATION_READY, Flow, FlowError, Guest
from run_notification_reboot import MARKER, run, wait_for_witness, witness


class GuestWitnessTests(unittest.TestCase):
    def test_one_exact_witness_is_required_for_each_phase(self):
        digest = "a" * 64
        first = f"{MARKER} phase=marked-read id_sha256={digest}"
        second = f"{MARKER} phase=reopened-dismissed id_sha256={digest}"
        self.assertEqual(witness(["boot log", first], "marked-read"), digest)
        self.assertEqual(witness([second], "reopened-dismissed"), digest)
        third = f"{MARKER} phase=verified-dismissed id_sha256={digest}"
        self.assertEqual(witness([third], "verified-dismissed"), digest)
        with self.assertRaises(DataError):
            witness([third], "reopened-dismissed")

        for lines in ([], [second], [first, first], [first + " additional=value"],
                      [first[:-1]], [first[:-1] + "A"]):
            with self.subTest(lines=lines), self.assertRaises(DataError):
                witness(lines, "marked-read")


    def test_live_wait_requires_a_complete_witness_for_this_phase(self):
        digest = "a" * 64
        answer = f"{MARKER} phase=marked-read id_sha256={digest}".encode()
        guest = Mock()
        guest.process.poll.return_value = None
        guest.serial.read_bytes.side_effect = [FileNotFoundError, answer, answer + b"\r", answer + b"\r\n"]
        with patch("run_notification_reboot.time.sleep") as sleep:
            observed = wait_for_witness(guest, "marked-read", 1)
        self.assertEqual(observed, (digest, answer + b"\r\n"))
        self.assertEqual(sleep.call_count, 3)

    def test_live_wait_respects_the_deadline_after_reading_the_witness(self):
        answer = f"{MARKER} phase=marked-read id_sha256={'a' * 64}\n".encode()
        for observed_at in (0.99, 1.0, 1.01):
            with self.subTest(observed_at=observed_at):
                now = 0.0
                guest = Mock()
                guest.process.poll.return_value = None

                def read_serial():
                    nonlocal now
                    now = observed_at
                    return answer

                guest.serial.read_bytes.side_effect = read_serial
                with patch("run_notification_reboot.time.monotonic", side_effect=lambda: now):
                    if observed_at < 1.0:
                        wait_for_witness(guest, "marked-read", 1)
                    else:
                        with self.assertRaisesRegex(DataError, "timed out while waiting"):
                            wait_for_witness(guest, "marked-read", 1)

    def test_live_wait_rejects_a_witness_read_as_the_guest_exits(self):
        guest = Mock()
        guest.process.poll.return_value = None

        def read_serial():
            guest.process.poll.return_value = 0
            return f"{MARKER} phase=marked-read id_sha256={'a' * 64}\n".encode()

        guest.serial.read_bytes.side_effect = read_serial
        with self.assertRaisesRegex(DataError, "guest exited while waiting"):
            wait_for_witness(guest, "marked-read", 1)

    def test_live_wait_stops_on_failure_even_with_a_complete_witness(self):
        answer = f"{MARKER} phase=marked-read id_sha256={'a' * 64}\n".encode()
        for serial, error in (
            (answer + b"Out of memory: fixture", "reported an OOM"),
            (answer + b"nagi-init: startup failed fixture", "reported a boot failure"),
            (answer.replace(b"marked-read", b"reopened-dismissed"), "unexpected notification phase"),
        ):
            with self.subTest(error=error):
                guest = Mock()
                guest.process.poll.return_value = None
                guest.serial.read_bytes.return_value = serial
                with self.assertRaisesRegex(DataError, error):
                    wait_for_witness(guest, "marked-read", 1)

    def test_same_path_data_replacement_before_input_prevents_input(self):
        # Only the identity fields are needed because stopped readback is mocked.
        magic = EXT4_SUPERBLOCK_OFFSET + EXT4_MAGIC_OFFSET
        filesystem_uuid = EXT4_SUPERBLOCK_OFFSET + EXT4_UUID_OFFSET
        template = bytearray(filesystem_uuid + 16)
        template[magic:magic + 2] = bytes.fromhex("53ef")
        template[filesystem_uuid:] = bytes(range(1, 17))
        digest = "a" * 64
        for stage, replaced_in_boot in product(("media", "ready"), (1, 2, 3)):
            with self.subTest(stage=stage, boot=replaced_in_boot), tempfile.TemporaryDirectory() as directory:
                scratch = Path(directory)
                bundle = scratch / "bundle"
                bundle.mkdir()
                (bundle / "data-template.raw").write_bytes(template)
                (bundle / "build.json").write_text('{"notification_reboot": true}')
                artifacts = {"data-template.raw": hashlib.sha256(template).hexdigest()}

                with (
                    patch("run_notification_reboot.input_acceptance_preflight",
                          return_value={"artifacts": artifacts}),
                    patch("run_notification_reboot.Guest") as guest_class,
                    patch("run_notification_reboot.wait_for_witness", return_value=(digest, b"")) as wait,
                    patch("run_notification_reboot.Flow") as flow_class,
                    patch("run_notification_reboot.observe_development_boot") as observe,
                    patch("run_notification_reboot.verify_development_reboot"),
                    patch("run_notification_reboot.verify_dismissal_reboot"),
                ):
                    guest = guest_class.return_value
                    guest.lines.return_value = []
                    guest.process.returncode = 0
                    guest.serial.read_bytes.side_effect = [
                        f"{MARKER} phase={phase} id_sha256={digest}\n".encode()
                        for phase in ("marked-read", "reopened-dismissed", "verified-dismissed")
                    ]

                    def replace_data_in_target_boot(*_args):
                        if guest_class.call_count == replaced_in_boot:
                            data = scratch / "data.raw"
                            data.rename(scratch / "original-data.raw")
                            data.write_bytes(template)
                        return ["system", "data"]

                    if stage == "media":
                        guest.boot_media.side_effect = replace_data_in_target_boot
                    else:
                        guest.wait_for.side_effect = replace_data_in_target_boot
                    with self.assertRaisesRegex(DataError, "notification Data image identity changed"):
                        run(bundle, scratch, "fixture", verify_dismissal=True)

                    flow = flow_class.return_value
                    self.assertEqual(flow.register_and_unlock.call_count, int(replaced_in_boot > 1))
                    self.assertEqual(flow.unlock.call_count, max(0, replaced_in_boot - 2))
                    self.assertEqual(wait.call_count, replaced_in_boot - 1)
                    self.assertEqual(observe.call_count, replaced_in_boot - 1)
                    self.assertEqual(guest_class.call_count, replaced_in_boot)
                    self.assertEqual(guest.stop.call_count, replaced_in_boot)

    def test_replaced_data_during_screen_wait_prevents_next_key(self):
        magic = EXT4_SUPERBLOCK_OFFSET + EXT4_MAGIC_OFFSET
        filesystem_uuid = EXT4_SUPERBLOCK_OFFSET + EXT4_UUID_OFFSET
        template = bytearray(filesystem_uuid + 16)
        template[magic:magic + 2] = bytes.fromhex("53ef")
        template[filesystem_uuid:] = bytes(range(1, 17))
        digest = "a" * 64
        for target_boot, target_screen in ((1, "language"), (1, "unlock"), (2, "unlock"), (3, "unlock")):
            with self.subTest(boot=target_boot, screen=target_screen), tempfile.TemporaryDirectory() as directory:
                scratch = Path(directory)
                bundle = scratch / "bundle"
                bundle.mkdir()
                (bundle / "data-template.raw").write_bytes(template)
                (bundle / "build.json").write_text('{"notification_reboot": true}')
                sent_after_wait = []
                changed = False

                def shot(_flow, guest, name, _description):
                    nonlocal changed
                    if (guest.boot, name) == (target_boot, target_screen):
                        data = scratch / "data.raw"
                        data.rename(scratch / "original-data.raw")
                        data.write_bytes(template)
                        changed = True

                def send_key(_socket, command, *_args, **_kwargs):
                    if changed:
                        sent_after_wait.append(command)

                def witness_for_boot(guest, phase, _timeout):
                    serial = f"{MARKER} phase={phase} id_sha256={digest}\n".encode()
                    guest.serial.write_bytes(serial)
                    return digest, serial

                def readback(data, _digest, *, boot):
                    data.verify()
                    return boot

                with (
                    patch("run_notification_reboot.input_acceptance_preflight", return_value={
                        "artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                    }),
                    patch.object(Guest, "launch_argv", return_value=["fixture", "-qmp", "unused"]),
                    patch("run_main_image_flow.subprocess.Popen") as launch,
                    patch.object(Guest, "boot_media", return_value=["system", "data"]),
                    patch.object(Guest, "wait_for"),
                    patch.object(Guest, "pause"),
                    patch.object(Guest, "stop", return_value=True) as stop,
                    patch.object(Flow, "shot", autospec=True, side_effect=shot),
                    patch("run_main_image_flow.qmp_command", side_effect=send_key),
                    patch("run_main_image_flow.time.sleep"),
                    patch("run_notification_reboot.wait_for_witness", side_effect=witness_for_boot) as wait,
                    patch("run_notification_reboot.observe_development_boot", side_effect=readback) as observe,
                    patch("run_notification_reboot.verify_development_reboot"),
                ):
                    launch.return_value.returncode = 0
                    with self.assertRaisesRegex(DataError, "notification Data image identity changed"):
                        run(bundle, scratch, "fixture", verify_dismissal=True)

                self.assertTrue(changed)
                self.assertEqual(sent_after_wait, [])
                self.assertEqual(wait.call_count, target_boot - 1)
                self.assertEqual(observe.call_count, target_boot - 1)
                self.assertEqual(launch.call_count, target_boot)
                self.assertEqual(stop.call_count, target_boot)

    def test_pinned_data_must_match_the_template_before_first_boot(self):
        magic = EXT4_SUPERBLOCK_OFFSET + EXT4_MAGIC_OFFSET
        filesystem_uuid = EXT4_SUPERBLOCK_OFFSET + EXT4_UUID_OFFSET
        template = bytearray(filesystem_uuid + 16)
        template[magic:magic + 2] = bytes.fromhex("53ef")
        template[filesystem_uuid:] = bytes(range(1, 17))

        with tempfile.TemporaryDirectory() as directory:
            scratch = Path(directory)
            bundle = scratch / "bundle"
            bundle.mkdir()
            (bundle / "data-template.raw").write_bytes(template)
            (bundle / "build.json").write_text('{"notification_reboot": true}')
            artifacts = {"data-template.raw": hashlib.sha256(template).hexdigest()}

            def pin_other_copy(image, **kwargs):
                image.rename(scratch / "original-data.raw")
                image.write_bytes(bytes(template) + b"different copy")
                return pin_notification_data(image, **kwargs)

            with (
                patch("run_notification_reboot.input_acceptance_preflight",
                      return_value={"artifacts": artifacts}),
                patch("run_notification_reboot.pin_notification_data", side_effect=pin_other_copy),
                patch("run_notification_reboot.Flow"),
                patch("run_notification_reboot.Guest", side_effect=DataError("guest was started")) as guest,
            ):
                with self.assertRaisesRegex(DataError, "notification Data copy differs from the verified template"):
                    run(bundle, scratch, "fixture", verify_dismissal=True)
                guest.assert_not_called()

    def test_oom_at_ready_prevents_registration_or_reboot_unlock(self):
        digest = "a" * 64
        template = b"synthetic Data template"
        phases = ("marked-read", "reopened-dismissed", "verified-dismissed")
        for failure in (1, 2, 3):
            with self.subTest(boot=failure), tempfile.TemporaryDirectory() as directory:
                scratch = Path(directory)
                bundle = scratch / "bundle"
                bundle.mkdir()
                (bundle / "data-template.raw").write_bytes(template)
                (bundle / "build.json").write_text('{"notification_reboot": true}')
                guests = [Mock() for _ in phases]
                for index, (guest, phase) in enumerate(zip(guests, phases)):
                    guest.process.returncode = 0
                    guest.lines.return_value = [REGISTRATION_READY if index == 0 else DISPLAY_READY]
                    guest.serial.read_bytes.return_value = (
                        f"{MARKER} phase={phase} id_sha256={digest}\n".encode()
                    )
                failed_guest = guests[failure - 1]
                failed_guest.lines.return_value.append("Out of memory: fixture")
                with (
                    patch("run_notification_reboot.input_acceptance_preflight", return_value={
                        "artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                    }),
                    patch("run_notification_reboot.Guest", side_effect=guests) as guest_class,
                    patch("run_notification_reboot.wait_for_witness", return_value=(digest, b"")) as wait,
                    patch("run_notification_reboot.Flow") as flow_class,
                    patch("run_notification_reboot.pin_notification_data"),
                    patch("run_notification_reboot.observe_development_boot") as observe,
                    patch("run_notification_reboot.verify_development_reboot"),
                    patch("run_notification_reboot.verify_dismissal_reboot") as dismissal,
                ):
                    context = "registration" if failure == 1 else "reboot unlock"
                    with self.assertRaisesRegex(DataError, f"reported an OOM before {context}"):
                        run(bundle, scratch, "fixture", verify_dismissal=True)

                ready = REGISTRATION_READY if failure == 1 else DISPLAY_READY
                failed_guest.wait_for.assert_called_once_with(ready, 120)
                failed_guest.stop.assert_called_once_with()
                failed_guest.serial.read_bytes.assert_not_called()
                self.assertEqual(guest_class.call_count, failure)
                flow = flow_class.return_value
                self.assertEqual(flow.register_and_unlock.call_count, int(failure > 1))
                self.assertEqual(flow.unlock.call_count, max(0, failure - 2))
                self.assertEqual(wait.call_count, failure - 1)
                self.assertEqual(observe.call_count, failure - 1)
                dismissal.assert_not_called()

    def test_third_boot_requires_successful_dismissal_on_the_second_boot(self):
        digest = "a" * 64
        with tempfile.TemporaryDirectory() as directory:
            scratch = Path(directory)
            bundle = scratch / "bundle"
            bundle.mkdir()
            template = b"synthetic Data template"
            (bundle / "data-template.raw").write_bytes(template)
            (bundle / "build.json").write_text('{"notification_reboot": true}')
            with (
                patch("run_notification_reboot.input_acceptance_preflight", return_value={
                    "artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                }),
                patch("run_notification_reboot.Guest") as guest_class,
                patch("run_notification_reboot.wait_for_witness", return_value=(digest, b"")),
                patch("run_notification_reboot.Flow"),
                patch("run_notification_reboot.pin_notification_data"),
                patch("run_notification_reboot.observe_development_boot", side_effect=[1, 2, 3]),
                patch("run_notification_reboot.verify_development_reboot",
                      side_effect=DataError("the second boot did not save the dismissal")) as reboot,
                patch("run_notification_reboot.verify_dismissal_reboot") as dismissal,
            ):
                guest = guest_class.return_value
                guest.lines.return_value = []
                guest.process.returncode = 0
                guest.serial.read_bytes.side_effect = [
                    f"{MARKER} phase={phase} id_sha256={digest}\r\n".encode()
                    for phase in ("marked-read", "reopened-dismissed", "verified-dismissed")
                ]
                with self.assertRaisesRegex(DataError, "second boot did not save"):
                    run(bundle, scratch, "fixture", verify_dismissal=True)
                self.assertEqual(guest_class.call_args_list,
                                 [call(bundle, scratch, boot, before_key=ANY) for boot in (1, 2)])
                self.assertEqual(guest.stop.call_count, 2)
                reboot.assert_called_once_with(1, 2)
                dismissal.assert_not_called()

    def test_an_unclean_guest_stop_prevents_data_readback_and_further_boots(self):
        digest = "a" * 64
        phases = ("marked-read", "reopened-dismissed", "verified-dismissed")
        template = b"synthetic Data template"
        cases = product((1, 2, 3), (
            (-9, "did not stop cleanly"),
            (0, "without an acknowledged QMP quit"),
        ))
        for failure, (exit_code, error) in cases:
            with self.subTest(boot=failure, exit_code=exit_code), tempfile.TemporaryDirectory() as directory:
                scratch = Path(directory)
                bundle = scratch / "bundle"
                bundle.mkdir()
                (bundle / "data-template.raw").write_bytes(template)
                (bundle / "build.json").write_text('{"notification_reboot": true}')
                with (
                    patch("run_notification_reboot.input_acceptance_preflight", return_value={
                        "artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                    }),
                    patch("run_notification_reboot.Guest") as guest_class,
                    patch("run_notification_reboot.wait_for_witness", return_value=(digest, b"")),
                    patch("run_notification_reboot.Flow"),
                    patch("run_notification_reboot.pin_notification_data"),
                    patch("run_notification_reboot.observe_development_boot") as observe,
                    patch("run_notification_reboot.verify_development_reboot"),
                    patch("run_notification_reboot.verify_dismissal_reboot") as dismissal,
                ):
                    guest = guest_class.return_value
                    guest.lines.return_value = []
                    guest.serial.read_bytes.side_effect = [
                        f"{MARKER} phase={phase} id_sha256={digest}\n".encode() for phase in phases
                    ]

                    def stop():
                        failed = guest.stop.call_count == failure
                        guest.process.returncode = exit_code if failed else 0
                        return not failed

                    guest.stop.side_effect = stop
                    with self.assertRaisesRegex(DataError, error):
                        run(bundle, scratch, "fixture", verify_dismissal=True)
                    self.assertEqual(guest_class.call_count, failure)
                    self.assertEqual(guest.stop.call_count, failure)
                    self.assertEqual(guest.serial.read_bytes.call_count, failure - 1)
                    self.assertEqual(observe.call_count, failure - 1)
                    dismissal.assert_not_called()

    def test_operation_and_stop_failures_do_not_hide_the_first_failure(self):
        template = b"synthetic Data template"
        for operation_fails, stop_fails in ((True, True), (True, False), (False, True)):
            with (
                self.subTest(operation_fails=operation_fails, stop_fails=stop_fails),
                tempfile.TemporaryDirectory() as directory,
            ):
                scratch = Path(directory)
                bundle = scratch / "bundle"
                bundle.mkdir()
                (bundle / "data-template.raw").write_bytes(template)
                (bundle / "build.json").write_text('{"notification_reboot": true}')
                primary = FlowError("notification witness wait failed")
                cleanup = OSError("serial copy failed during stop")
                with (
                    patch("run_notification_reboot.input_acceptance_preflight", return_value={
                        "artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()},
                    }),
                    patch("run_notification_reboot.Guest") as guest_class,
                    patch("run_notification_reboot.wait_for_witness", return_value=("a" * 64, b"")) as live_wait,
                    patch("run_notification_reboot.Flow"),
                    patch("run_notification_reboot.pin_notification_data"),
                    patch("run_notification_reboot.observe_development_boot") as observe,
                ):
                    guest = guest_class.return_value
                    guest.lines.return_value = []
                    if operation_fails:
                        live_wait.side_effect = primary
                    if stop_fails:
                        guest.stop.side_effect = cleanup

                    expected = primary if operation_fails else cleanup
                    with self.assertRaises(type(expected)) as caught:
                        run(bundle, scratch, "fixture", verify_dismissal=True)
                    self.assertIs(caught.exception, expected)
                    if operation_fails and stop_fails:
                        self.assertEqual(caught.exception.__notes__, [
                            "initial_boot: guest cleanup also failed: serial copy failed during stop",
                        ])
                    guest_class.assert_called_once_with(bundle, scratch, 1, before_key=ANY)
                    guest.stop.assert_called_once()
                    observe.assert_not_called()

    def test_stopped_notification_serial_preserves_the_live_witness_and_history(self):
        digest = "a" * 64
        phases = ("marked-read", "reopened-dismissed", "verified-dismissed")
        template = b"synthetic Data template"
        cases = [(None, None), *product((1, 2, 3), ("digest", "replace", "truncate"))]
        for change_in_boot, change in cases:
            with self.subTest(boot=change_in_boot, change=change), tempfile.TemporaryDirectory() as directory:
                scratch = Path(directory)
                bundle = scratch / "bundle"
                bundle.mkdir()
                (bundle / "data-template.raw").write_bytes(template)
                (bundle / "build.json").write_text('{"notification_reboot": true}')
                artifacts = {"data-template.raw": hashlib.sha256(template).hexdigest()}
                guests = [Mock() for _ in phases]
                for boot, (guest, phase) in enumerate(zip(guests, phases), start=1):
                    guest.lines.return_value = []
                    guest.process.returncode = 0
                    guest.process.poll.return_value = None
                    marker = f"{MARKER} phase={phase} id_sha256={digest}\r\n".encode()
                    initial = b"initial serial\xff\n" + marker + b"progress"
                    stopped = initial + b" finished\nclean shutdown\n"
                    if boot == change_in_boot:
                        if change == "digest":
                            stopped = stopped.replace(digest.encode(), b"b" * 64)
                        elif change == "replace":
                            stopped = stopped.replace(b"serial\xff", b"serial\xfe")
                        elif change == "truncate":
                            stopped = initial[:-len(b"progress")]
                    guest.serial.read_bytes.side_effect = [initial, stopped]
                with (
                    patch("run_notification_reboot.input_acceptance_preflight",
                          return_value={"artifacts": artifacts}),
                    patch("run_notification_reboot.Guest", side_effect=guests) as guest_class,
                    patch("run_notification_reboot.Flow"),
                    patch("run_notification_reboot.pin_notification_data"),
                    patch("run_notification_reboot.observe_development_boot", side_effect=[1, 2, 3]) as observe,
                    patch("run_notification_reboot.verify_development_reboot", return_value={}),
                    patch("run_notification_reboot.verify_dismissal_reboot", return_value={}) as verify,
                ):
                    if change_in_boot is None:
                        self.assertTrue(run(bundle, scratch, "fixture", verify_dismissal=True)["passed"])
                        self.assertEqual(observe.call_count, 3)
                        verify.assert_called_once_with(1, 2, 3)
                    else:
                        error = ("notification phase witness changed after shutdown" if change == "digest"
                                 else "notification serial changed after shutdown")
                        with self.assertRaisesRegex(DataError, error):
                            run(bundle, scratch, "fixture", verify_dismissal=True)
                        self.assertEqual(guest_class.call_count, change_in_boot)
                        self.assertEqual(observe.call_count, change_in_boot - 1)
                        guests[change_in_boot - 1].stop.assert_called_once_with()
                        verify.assert_not_called()

    def test_late_duplicate_witness_prevents_saved_data_readback_and_next_boot(self):
        digest = "a" * 64
        first = f"{MARKER} phase=marked-read id_sha256={digest}"
        with tempfile.TemporaryDirectory() as directory:
            scratch = Path(directory)
            bundle = scratch / "bundle"
            bundle.mkdir()
            template = b"synthetic Data template"
            (bundle / "data-template.raw").write_bytes(template)
            (bundle / "build.json").write_text('{"notification_reboot": true}')
            artifacts = {"data-template.raw": hashlib.sha256(template).hexdigest()}
            with (
                patch("run_notification_reboot.input_acceptance_preflight",
                      return_value={"artifacts": artifacts}),
                patch("run_notification_reboot.Guest") as guest_class,
                patch("run_notification_reboot.wait_for_witness", return_value=(digest, b"")),
                patch("run_notification_reboot.Flow"),
                patch("run_notification_reboot.pin_notification_data"),
                patch("run_notification_reboot.observe_development_boot") as observe,
            ):
                guest = guest_class.return_value
                guest.lines.return_value = []
                guest.process.returncode = 0
                guest.serial.read_bytes.side_effect = lambda: (f"{first}\n" * (2 if guest.stop.called else 1)).encode()

                with self.assertRaisesRegex(DataError, "expected one notification phase witness"):
                    run(bundle, scratch, "fixture", verify_dismissal=True)
                guest_class.assert_called_once_with(bundle, scratch, 1, before_key=ANY)
                guest.stop.assert_called_once()
                observe.assert_not_called()

    def test_bad_final_serial_prevents_saved_data_readback_and_next_boot(self):
        digest = "a" * 64
        first = f"{MARKER} phase=marked-read id_sha256={digest}"
        for serial, error in (
            (f"{first}\n[  4.2] Kernel panic - not syncing: fixture", "reported a boot failure"),
            (f"{first}\nnagi-init: startup failed fixture", "reported a boot failure"),
            (f"{first}\n[ 4.2] Out of memory: fixture", "reported an OOM"),
            (f"{first}\n[ 4.2] oom-kill: fixture", "reported an OOM"),
            (f"{first}\n[ 4.2] oom_reaper: fixture", "reported an OOM"),
            (first, "incomplete notification phase witness"),
            (f"{first}\r", "incomplete notification phase witness"),
            (f"{first}\n{first}", "incomplete notification phase witness"),
        ):
            with self.subTest(serial=serial), tempfile.TemporaryDirectory() as directory:
                scratch = Path(directory)
                bundle = scratch / "bundle"
                bundle.mkdir()
                template = b"synthetic Data template"
                (bundle / "data-template.raw").write_bytes(template)
                (bundle / "build.json").write_text('{"notification_reboot": true}')
                artifacts = {"data-template.raw": hashlib.sha256(template).hexdigest()}
                with (
                    patch("run_notification_reboot.input_acceptance_preflight",
                          return_value={"artifacts": artifacts}),
                    patch("run_notification_reboot.Guest") as guest_class,
                    patch("run_notification_reboot.wait_for_witness", return_value=(digest, b"")),
                    patch("run_notification_reboot.Flow"),
                    patch("run_notification_reboot.pin_notification_data"),
                    patch("run_notification_reboot.observe_development_boot") as observe,
                ):
                    guest = guest_class.return_value
                    guest.lines.return_value = []
                    guest.process.returncode = 0
                    guest.serial.read_bytes.return_value = serial.encode()

                    with self.assertRaises(DataError) as raised:
                        run(bundle, scratch, "fixture", verify_dismissal=True)
                    observe.assert_not_called()
                    guest_class.assert_called_once_with(bundle, scratch, 1, before_key=ANY)
                    guest.stop.assert_called_once()
                    self.assertIn(error, str(raised.exception))

    def test_run_uses_two_boots_by_default_and_checks_third_only_when_requested(self):
        digest = "a" * 64
        phases = ("marked-read", "reopened-dismissed", "verified-dismissed")
        for verify, count in ((False, 2), (True, 3)):
            with self.subTest(verify_dismissal=verify), tempfile.TemporaryDirectory() as directory:
                bundle = Path(directory) / "bundle"
                bundle.mkdir()
                template = b"synthetic Data template"
                (bundle / "data-template.raw").write_bytes(template)
                (bundle / "build.json").write_text('{"notification_reboot": true}')
                artifacts = {"data-template.raw": hashlib.sha256(template).hexdigest()}
                with (
                    patch("run_notification_reboot.input_acceptance_preflight",
                          return_value={"artifacts": artifacts}),
                    patch("run_notification_reboot.Guest") as guest_class,
                    patch("run_notification_reboot.wait_for_witness") as live_wait,
                    patch("run_notification_reboot.Flow") as flow_class,
                    patch("run_notification_reboot.pin_notification_data") as pin,
                    patch("run_notification_reboot.observe_development_boot") as observe,
                    patch("run_notification_reboot.verify_development_reboot", return_value={}) as reboot,
                    patch("run_notification_reboot.verify_dismissal_reboot",
                          return_value={"dismissed_after_reboot": True}) as dismissal,
                ):
                    guest = guest_class.return_value
                    guest.lines.return_value = []
                    guest.process.returncode = 0
                    live_frames = [
                        f"{MARKER} phase={phase} id_sha256={digest}\n".encode() for phase in phases[:count]
                    ]
                    live_wait.side_effect = [(digest, frame) for frame in live_frames]
                    guest.serial.read_bytes.side_effect = [frame + b"stopped\n" for frame in live_frames]
                    data = pin.return_value.__enter__.return_value

                    def read_after_stop(*_, boot):
                        self.assertEqual(guest.stop.call_count, boot)
                        return boot

                    observe.side_effect = read_after_stop
                    scratch = Path(directory)
                    result = run(bundle, scratch, "fixture", verify_dismissal=verify)
                    self.assertEqual(guest_class.call_args_list,
                                     [call(bundle, scratch, boot, before_key=data.verify) for boot in range(1, count + 1)])
                    self.assertEqual(observe.call_args_list,
                                     [call(data, digest, boot=boot) for boot in range(1, count + 1)])
                    self.assertEqual(live_wait.call_args_list,
                                     [call(guest, phase, 30) for phase in phases[:count]])
                    flow = flow_class.return_value
                    flow.register_and_unlock.assert_called_once_with(guest)
                    self.assertEqual(flow.unlock.call_count, count - 1)
                    labels = ["initial_boot", "same_data_reboot"]
                    reboot.assert_called_once_with(1, 2)
                    if verify:
                        labels.append("dismissal_reboot")
                        dismissal.assert_called_once_with(1, 2, 3)
                        self.assertTrue(result["dismissed_after_reboot"])
                        self.assertEqual(result["scope"], "development_notification_dismissal_reboot")
                    else:
                        dismissal.assert_not_called()
                        self.assertEqual(result["scope"], "development_notification_reboot")
                    self.assertEqual(list(result["boot_media"]), labels)
                    self.assertFalse(result["release_accepted"])
