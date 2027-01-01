from functools import partial
import hashlib
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import ANY, Mock, call, patch

from home_search_fixture import (
    DIRECTORY, FILE_BODIES, NOTE_BODY, NOTE_TITLE, SECOND_PROFILE_NOTE_BODY, SECOND_PROFILE_NOTE_TITLE,
    require_profile_note_witnesses, seed_home_search_files,
)
from home_search_receipt import verify_stopped_profile_data
from main_image_data import DataError, PROFILE_NOTES_MAGIC, SNAPSHOT_HEADER, SNAPSHOT_MAGIC, read_data_tree
from run_main_image_scenarios import FlowError, debugfs
from test_run_main_audit_checks import profile_record


OBSERVED_SERIAL = b"development display ready\n"


def paragraph(text):
    return b"<!--nagi:block-id=0000000000000002-->\n" + text.encode("ascii") + b"\n"


class HomeSearchSetupScenarioTest(unittest.TestCase):
    def test_inputs_use_normal_notes_and_files_then_seed_a_stopped_copy(self):
        from run_main_image_scenarios import SCENARIOS

        with tempfile.TemporaryDirectory() as root:
            scenario = Mock(run=Path(root), data=Path(root) / "data.raw", locale="en")
            guest = scenario.boot.return_value
            guest.boot_media.return_value = ["system", "data"]
            guest.process.returncode = 0
            guest.process.poll.return_value = None
            guest.lines.return_value = []
            guest.serial.read_bytes.return_value = OBSERVED_SERIAL
            scenario.info = {}

            def seed(source, destination):
                self.assertEqual(source, scenario.data)
                self.assertNotEqual(source, destination)
                self.assertTrue(destination.parent.is_relative_to(scenario.run))
                guest.stop.assert_called_once_with()
                destination.touch()

            with (patch("home_search_fixture.seed_home_search_files", side_effect=seed) as prepare,
                  patch("run_main_image_scenarios.exercise_home_search_seeded_files") as index,
                  patch("home_search_receipt.require_bundle_home_manifest", return_value="fixture") as manifest):
                checks = SCENARIOS["home-search-setup"](scenario)
                manifest.assert_called_once_with(scenario.bundle, "search")
                self.assertEqual(index.call_args.args, (scenario, prepare.call_args.args[1].parent,
                                                        (DIRECTORY, "crosscheck.txt")))
                self.assertEqual(index.call_args.kwargs, {"control": False})

        self.assertEqual(checks, {
            "Home search fixture prepared from stopped Data": True,
            "Files search returned both fixture targets on the seeded Data copy": True,
            "Home displayed no fixture rows before consent": True,
            "Home showed distinct Notes and Files consent prompts and returned after Cancel": True,
            "Home rendered the Notes fixture and then all three fixture rows after the two grants": True,
            "Home opened the matching Notes title and body": True,
            "Home opened the matching Files preview and the folder first page": True,
            "Home visibly retained only the other provider's rows after each revocation": True,
            "Home no longer displayed either fixture provider after signing out and back in": True,
            "After reboot, Home showed neither fixture provider until separate new grants restored both": True,
        })
        scenario.register.assert_called_once_with(guest, before_input=ANY)
        scenario.unlock.assert_called_once_with(guest, "unlock", before_input=ANY)
        scenario.note.assert_called_once_with(guest, NOTE_TITLE, NOTE_BODY, first=True, before_input=ANY)
        self.assertEqual(scenario.info["Home search setup media"], ["system", "data"])
        self.assertEqual(scenario.info["Home search manifest sha256"], "fixture")
        actions = [event for event in guest.mock_calls
                   if event[0] not in ("lines", "process.poll", "serial.read_bytes")]
        self.assertEqual(actions, [
            call.boot_media(scenario.bundle),
            call.keys("ret"), call.keys("esc"), call.pause(),
            call.keys("tab"), call.pause(), call.keys("ret"),
            call.keys("esc"), call.pause(),
            call.keys("tab"), call.pause(), call.keys("ret"),
            call.keys("n"), call.pause(), call.type(DIRECTORY), call.keys("ret"), call.stop(),
        ])
        self.assertEqual(scenario.verify_data_identity.call_args_list, [call(), call()])
        prepare.assert_called_once()

    def test_first_boot_rechecks_data_after_observing_boot_media(self):
        from run_main_image_scenarios import SCENARIOS, Scenario

        for name in ("home-search-setup", "home-search-control"):
            with self.subTest(scenario=name), tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch)
                scenario = Scenario(root, root, "en", run=root)
                scenario.data.write_bytes(b"original Data")
                scenario.data_identity = scenario.data.stat()
                guest = Mock()
                guest.process.returncode = 0
                guest.lines.return_value = []

                def observe_media(_bundle):
                    scenario.data.rename(root / "original.raw")
                    scenario.data.write_bytes(b"replacement Data")
                    return ["system", "data"]

                guest.boot_media.side_effect = observe_media
                with (patch.object(scenario, "boot", return_value=guest),
                      patch.object(scenario, "register") as register,
                      patch.object(scenario, "unlock"), patch.object(scenario, "shot"),
                      patch.object(scenario, "note"),
                      patch("home_search_receipt.require_bundle_home_manifest"),
                      patch("home_search_fixture.seed_home_search_files") as prepare):
                    with self.assertRaisesRegex(DataError, "the original Data copy was replaced"):
                        SCENARIOS[name](scenario)
                    register.assert_not_called()
                    guest.stop.assert_called_once_with()
                    prepare.assert_not_called()

    def test_boot_interruption_before_home_input_stops_both_modes(self):
        from run_main_image_scenarios import SCENARIOS, exercise_home_search_seeded_files

        for control in (False, True):
            for marker in ("Kernel panic - not syncing:", "oom-kill"):
                with self.subTest(control=control, marker=marker, boot=1), tempfile.TemporaryDirectory() as scratch:
                    root = Path(scratch)
                    scenario = Mock(run=root, output=root, info={}, locale="en")
                    (root / "data.raw").touch()
                    guest = scenario.boot.return_value
                    guest.process.returncode = 0
                    guest.lines.return_value = [marker]
                    name = "home-search-control" if control else "home-search-setup"
                    with (patch("home_search_receipt.require_bundle_home_manifest"),
                          patch("home_search_fixture.seed_home_search_files") as prepare):
                        with self.assertRaisesRegex(FlowError, "Home search setup guest reported"):
                            SCENARIOS[name](scenario)
                        scenario.register.assert_not_called()
                        scenario.unlock.assert_not_called()
                        guest.keys.assert_not_called()
                        guest.stop.assert_called_once_with()
                        prepare.assert_not_called()

                with self.subTest(control=control, marker=marker, boot=2), tempfile.TemporaryDirectory() as scratch:
                    root = Path(scratch)
                    scenario = Mock(run=root, output=root, info={}, locale="en")
                    (root / "data.raw").touch()
                    with (patch("run_main_image_scenarios.Guest") as make_guest,
                          patch("run_main_image_scenarios.exercise_home_search_prompt_targets") as search):
                        guest = make_guest.return_value
                        guest.process.returncode = 0
                        guest.lines.return_value = [marker]
                        with self.assertRaisesRegex(FlowError, "Home search seeded Files guest reported"):
                            exercise_home_search_seeded_files(
                                scenario, root, (DIRECTORY, "crosscheck.txt"), control=control,
                            )
                        scenario.unlock.assert_not_called()
                        guest.keys.assert_not_called()
                        guest.stop.assert_called_once_with()
                        search.assert_not_called()

    def test_home_boot_stops_before_input_if_oom_arrives_during_readiness_or_screen_capture(self):
        from run_main_image_scenarios import SCENARIOS, Scenario, exercise_home_search_seeded_files
        from run_main_image_flow import REGISTRATION_READY

        for control in (False, True):
            for phase in ("registration-ready", "language-screen", "unlock-screen"):
                with self.subTest(control=control, phase=phase), tempfile.TemporaryDirectory() as scratch:
                    root = Path(scratch)
                    scenario = Scenario(root, root, "en", run=root)
                    scenario.data.write_bytes(b"fixture Data")
                    guest = Mock()
                    guest.process.returncode = 0
                    serial = []
                    guest.lines.side_effect = lambda: serial[:]

                    def wait_for(marker, _timeout):
                        if phase == "registration-ready" and marker == REGISTRATION_READY:
                            serial.append("oom-kill: synthetic")

                    def capture(_guest, name, _step, **_options):
                        if (phase, name) in (("language-screen", "language"), ("unlock-screen", "seeded-unlock")):
                            serial.append("oom-kill: synthetic")

                    guest.wait_for.side_effect = wait_for
                    with (
                        patch.object(scenario, "boot", return_value=guest),
                        patch.object(scenario, "shot", side_effect=capture),
                        patch("run_main_image_scenarios.Guest", return_value=guest),
                        patch("run_main_image_scenarios.exercise_home_search_prompt_targets") as search,
                        patch("home_search_receipt.require_bundle_home_manifest"),
                        patch("home_search_fixture.seed_home_search_files") as prepare,
                    ):
                        with self.assertRaisesRegex(FlowError, "guest reported an OOM"):
                            if phase == "unlock-screen":
                                exercise_home_search_seeded_files(
                                    scenario, root, (DIRECTORY, "crosscheck.txt"), control=control,
                                )
                            else:
                                name = "home-search-control" if control else "home-search-setup"
                                SCENARIOS[name](scenario)
                        guest.keys.assert_not_called()
                        guest.type.assert_not_called()
                        guest.stop.assert_called_once_with()
                        prepare.assert_not_called()
                        search.assert_not_called()

    def test_home_boot_rechecks_guest_health_between_registration_and_unlock_inputs(self):
        from run_main_image_scenarios import SCENARIOS, Scenario, exercise_home_search_seeded_files

        for control in (False, True):
            for phase in ("registration-pause", "unlock-health-read"):
                with self.subTest(control=control, phase=phase), tempfile.TemporaryDirectory() as scratch:
                    root = Path(scratch)
                    scenario = Scenario(root, root, "en", run=root)
                    scenario.data.write_bytes(b"fixture Data")
                    guest = Mock()
                    guest.process.poll.return_value = None
                    guest.process.returncode = 0
                    serial = []
                    unlock_captured = False

                    def pause():
                        if phase == "registration-pause":
                            serial.append("oom-kill: synthetic")

                    def capture(_guest, name, _step, **_options):
                        nonlocal unlock_captured
                        if name == "seeded-unlock":
                            unlock_captured = True

                    def read_serial():
                        if unlock_captured:
                            guest.process.poll.return_value = 0
                        return serial[:]

                    guest.pause.side_effect = pause
                    guest.lines.side_effect = read_serial
                    with (
                        patch.object(scenario, "boot", return_value=guest),
                        patch.object(scenario, "shot", side_effect=capture),
                        patch("run_main_image_scenarios.Guest", return_value=guest),
                        patch("run_main_image_scenarios.exercise_home_search_prompt_targets") as search,
                        patch("home_search_receipt.require_bundle_home_manifest"),
                        patch("home_search_fixture.seed_home_search_files") as prepare,
                    ):
                        if phase == "registration-pause":
                            name = "home-search-control" if control else "home-search-setup"
                            with self.assertRaisesRegex(FlowError, "guest reported an OOM"):
                                SCENARIOS[name](scenario)
                            guest.keys.assert_called_once_with("ret")
                        else:
                            with self.assertRaisesRegex(FlowError, "guest exited before input"):
                                exercise_home_search_seeded_files(
                                    scenario, root, (DIRECTORY, "crosscheck.txt"), control=control,
                                )
                            guest.keys.assert_not_called()
                        guest.type.assert_not_called()
                        guest.stop.assert_called_once_with()
                        prepare.assert_not_called()
                        search.assert_not_called()

    def test_desktop_capture_failure_blocks_first_notes_or_files_input(self):
        from run_main_image_scenarios import SCENARIOS, Scenario, exercise_home_search_seeded_files

        for control in (False, True):
            for boot in ("setup", "seeded"):
                for fault, error in (("oom", "guest reported an OOM"), ("exit", "guest exited before input")):
                    with self.subTest(control=control, boot=boot, fault=fault), tempfile.TemporaryDirectory() as scratch:
                        root = Path(scratch)
                        scenario = Scenario(root, root, "en", run=root)
                        scenario.data.write_bytes(b"fixture Data")
                        guest = Mock()
                        guest.process.returncode = 0
                        guest.process.poll.return_value = None
                        guest.lines.return_value = []
                        desktop = "unlock-desktop" if boot == "setup" else "seeded-unlock-desktop"

                        def capture(_guest, name, _step, **_options):
                            if name == desktop:
                                if fault == "oom":
                                    guest.lines.return_value = ["oom-kill: synthetic"]
                                else:
                                    guest.process.poll.return_value = 0

                        with (
                            patch.object(scenario, "boot", return_value=guest),
                            patch.object(scenario, "shot", side_effect=capture),
                            patch.object(scenario, "note") as note,
                            patch("run_main_image_scenarios.Guest", return_value=guest),
                            patch("run_main_image_scenarios.exercise_home_search_prompt_targets") as search,
                            patch("run_main_image_scenarios.exercise_home_search_seeded_files") as seeded,
                            patch("home_search_receipt.require_bundle_home_manifest"),
                            patch("home_search_fixture.seed_home_search_files") as prepare,
                        ):
                            with self.assertRaisesRegex(FlowError, error):
                                if boot == "setup":
                                    name = "home-search-control" if control else "home-search-setup"
                                    SCENARIOS[name](scenario)
                                else:
                                    exercise_home_search_seeded_files(
                                        scenario, root, (DIRECTORY, "crosscheck.txt"), control=control,
                                    )
                            registered = [call("ret"), call("tab"), call("tab"), call("ret")]
                            self.assertEqual(guest.keys.call_args_list,
                                             registered + [call("ret")] if boot == "setup" else [call("ret")])
                            self.assertEqual(guest.type.call_count, 4 if boot == "setup" else 1)
                            note.assert_not_called()
                            prepare.assert_not_called()
                            search.assert_not_called()
                            seeded.assert_not_called()
                            guest.stop.assert_called_once_with()

    def test_first_boot_aborts_fixture_writes_after_unhealthy_capture_or_input_wait(self):
        from run_main_image_scenarios import SCENARIOS, Scenario

        for control in (False, True):
            for stage in ("notes", "note-title-pause", "calendar-focus-pause", "files", "files-created"):
                for fault in ("OOM", "exited"):
                    with (self.subTest(control=control, stage=stage, fault=fault),
                          tempfile.TemporaryDirectory() as scratch):
                        root = Path(scratch)
                        scenario = Scenario(root, root, "en", run=root)
                        scenario.data.write_bytes(b"fixture Data")
                        guest = Mock()
                        guest.process.returncode = 0
                        guest.process.poll.return_value = None
                        guest.lines.return_value = []
                        captures = []
                        actions_at_fault = []

                        def action_counts():
                            return guest.keys.call_count, guest.type.call_count

                        def lose_health():
                            actions_at_fault.append(action_counts())
                            if fault == "OOM":
                                guest.lines.return_value = ["oom-kill: synthetic"]
                            else:
                                guest.process.poll.return_value = 0

                        def capture(_guest, name, _description):
                            captures.append(name)
                            if name == stage:
                                lose_health()

                        def pause():
                            if ((stage == "note-title-pause" and captures[-1] == "notes"
                                 and guest.type.call_count == 0)
                                    or (stage == "calendar-focus-pause" and captures[-1] == "notes-saved"
                                        and guest.keys.call_args == call("tab"))):
                                lose_health()

                        guest.pause.side_effect = pause
                        name = "home-search-control" if control else "home-search-setup"
                        with (
                            patch.object(scenario, "boot", return_value=guest),
                            patch.object(scenario, "register"),
                            patch.object(scenario, "unlock"),
                            patch.object(scenario, "shot", side_effect=capture),
                            patch("run_main_image_scenarios.exercise_home_search_seeded_files") as seeded,
                            patch("home_search_receipt.require_bundle_home_manifest"),
                            patch("home_search_fixture.seed_home_search_files") as prepare,
                        ):
                            with self.assertRaisesRegex(FlowError, fault):
                                SCENARIOS[name](scenario)
                        self.assertEqual(actions_at_fault, [action_counts()])
                        prepare.assert_not_called()
                        seeded.assert_not_called()
                        guest.stop.assert_called_once_with()

    def test_failed_guest_stop_skips_offline_preparation(self):
        from run_main_image_scenarios import SCENARIOS

        scenario = Mock(locale="en", info={})
        guest = scenario.boot.return_value
        guest.process.poll.return_value = None
        guest.lines.return_value = []
        guest.serial.read_bytes.return_value = OBSERVED_SERIAL

        def stop():
            guest.process.returncode = 1

        guest.stop.side_effect = stop
        with (patch("home_search_fixture.seed_home_search_files") as prepare,
              patch("home_search_receipt.require_bundle_home_manifest")):
            with self.assertRaisesRegex(FlowError, "Home search setup guest did not stop cleanly"):
                SCENARIOS["home-search-setup"](scenario)

        guest.stop.assert_called_once_with()
        prepare.assert_not_called()

    def test_home_search_rejects_boot_failure_or_oom_even_if_qemu_stops_cleanly(self):
        from run_main_image_scenarios import SCENARIOS, exercise_home_search_seeded_files

        for marker in ("Kernel panic - not syncing:", "nagi-init: startup failed",
                       "Out of memory", "oom-kill", "oom_reaper"):
            with self.subTest(marker=marker, boot=1), tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch)
                scenario = Mock(run=root, output=root, info={}, locale="en")
                with (patch("home_search_receipt.require_bundle_home_manifest"),
                      patch("home_search_fixture.seed_home_search_files") as prepare,
                      patch("run_main_image_scenarios.exercise_home_search_seeded_files") as next_boot):
                    guest = scenario.boot.return_value
                    guest.process.returncode = 0
                    guest.process.poll.return_value = None
                    guest.lines.return_value = []
                    guest.serial.read_bytes.return_value = OBSERVED_SERIAL

                    def stop():
                        guest.serial.read_bytes.return_value += (marker + " synthetic detail\n").encode()

                    guest.stop.side_effect = stop
                    with self.assertRaisesRegex(FlowError, "Home search setup guest reported"):
                        SCENARIOS["home-search-setup"](scenario)
                    guest.stop.assert_called_once_with()
                    prepare.assert_not_called()
                    next_boot.assert_not_called()

            with self.subTest(marker=marker, boot=2), tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch)
                scenario = Mock(run=root, output=root, info={}, locale="en")
                (root / "data.raw").touch()
                with (patch("run_main_image_scenarios.Guest") as make_guest,
                      patch("run_main_image_scenarios.exercise_home_search_prompt_targets")):
                    guest = make_guest.return_value
                    guest.process.returncode = 0
                    guest.process.poll.return_value = None
                    guest.lines.return_value = []
                    guest.serial.read_bytes.return_value = OBSERVED_SERIAL

                    def stop():
                        guest.serial.read_bytes.return_value += (marker + " synthetic detail\n").encode()

                    guest.stop.side_effect = stop
                    with self.assertRaisesRegex(FlowError, "Home search seeded Files guest reported"):
                        exercise_home_search_seeded_files(scenario, root, (DIRECTORY, "crosscheck.txt"))
                    guest.stop.assert_called_once_with()
                    self.assertNotIn("Home search seeded Files media", scenario.info)

    def test_both_boots_require_the_observed_serial_after_clean_stop(self):
        from run_main_image_scenarios import SCENARIOS, exercise_home_search_seeded_files

        ready = OBSERVED_SERIAL
        observed = b"earlier startup output\r\n" + ready
        for boot in (1, 2):
            for label, initial, final, exit_at_sample, error in (
                ("append", observed, observed + b"clean shutdown\n", None, None),
                ("lost", observed, b"", None, "did not preserve observed serial"),
                ("truncated", observed, ready, None, "did not preserve observed serial"),
                ("rewritten", observed, b"changed startup output\r\n" + ready,
                 None, "did not preserve observed serial"),
                ("empty before stop", b"", observed, None, "did not record serial before stopping"),
                ("exited before stop", observed, observed, 0, "guest exited before stop"),
            ):
                with self.subTest(boot=boot, scenario=label), tempfile.TemporaryDirectory() as scratch:
                    root = Path(scratch)
                    data = root / "data.raw"
                    data.touch()
                    scenario = Mock(run=root, data=data, info={}, locale="en")
                    guest = scenario.boot.return_value
                    serial = root / "serial.log"
                    serial.write_bytes(initial)
                    guest.serial = Mock(wraps=serial)
                    guest.process.poll.side_effect = lambda: (
                        exit_at_sample if guest.serial.read_bytes.called else None
                    )
                    guest.process.returncode = 0
                    guest.lines.side_effect = lambda: serial.read_text().splitlines()
                    guest.stop.side_effect = lambda: serial.write_bytes(final)

                    with (
                        patch("home_search_receipt.require_bundle_home_manifest"),
                        patch("home_search_fixture.seed_home_search_files") as prepare,
                        patch("run_main_image_scenarios.exercise_home_search_seeded_files") as seeded,
                        patch("run_main_image_scenarios.Guest", return_value=guest),
                        patch("run_main_image_scenarios.exercise_home_search_prompt_targets"),
                    ):
                        if boot == 1:
                            exercise = partial(SCENARIOS["home-search-setup"], scenario)
                            media = "Home search setup media"
                        else:
                            exercise = partial(exercise_home_search_seeded_files,
                                               scenario, root, (DIRECTORY, "crosscheck.txt"), control=True)
                            media = "Home search seeded Files media"
                        if error is None:
                            exercise()
                            self.assertIn(media, scenario.info)
                            self.assertEqual(prepare.call_count, int(boot == 1))
                            self.assertEqual(seeded.call_count, int(boot == 1))
                        else:
                            with self.assertRaisesRegex(FlowError, error):
                                exercise()
                            prepare.assert_not_called()
                            seeded.assert_not_called()
                            self.assertNotIn(media, scenario.info)
                        guest.stop.assert_called_once_with()

    def test_seeded_files_rejects_a_different_data_file_at_the_same_path(self):
        from run_main_image_scenarios import exercise_home_search_seeded_files

        for stage in ("media", "stop"):
            with self.subTest(stage=stage), tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch)
                scenario = Mock(run=root, output=root, info={}, locale="en")
                data = root / "data.raw"
                data.write_bytes(b"seeded Data")

                def replace_data(*_args):
                    data.rename(root / "original.raw")
                    data.write_bytes(b"other Data")

                with (patch("run_main_image_scenarios.Guest") as make_guest,
                      patch("run_main_image_scenarios.exercise_home_search_prompt_targets")):
                    guest = make_guest.return_value
                    guest.process.returncode = 0
                    guest.process.poll.return_value = None
                    guest.lines.return_value = []
                    if stage == "media":
                        guest.boot_media.side_effect = replace_data
                    else:
                        guest.stop.side_effect = replace_data
                    with self.assertRaisesRegex(DataError, "seeded Home search Data was replaced"):
                        exercise_home_search_seeded_files(scenario, root, (DIRECTORY, "crosscheck.txt"))
                    guest.stop.assert_called_once_with()
                    if stage == "media":
                        scenario.unlock.assert_not_called()
                    self.assertNotIn("Home search seeded Files media", scenario.info)

    def test_wrong_manifest_fails_before_guest_boot(self):
        from run_main_image_scenarios import SCENARIOS

        scenario = Mock(locale="en")
        with patch("home_search_receipt.require_bundle_home_manifest",
                   side_effect=ValueError("search build does not identify its Home manifest")):
            with self.assertRaisesRegex(ValueError, "search build does not identify its Home manifest"):
                SCENARIOS["home-search-setup"](scenario)
        scenario.boot.assert_not_called()

    def test_seeded_files_stops_input_when_focus_wait_detects_guest_failure(self):
        from run_main_image_scenarios import exercise_home_search_seeded_files

        for control in (False, True):
            for failed_wait in (1, 2):
                for fault, error in (("oom", "guest reported an OOM"), ("exit", "guest exited before input")):
                    with self.subTest(control=control, wait=failed_wait, fault=fault), tempfile.TemporaryDirectory() as scratch:
                        root = Path(scratch)
                        (root / "data.raw").touch()
                        scenario = Mock(run=root, info={})
                        guest = Mock()
                        guest.process.returncode = 0
                        guest.process.poll.return_value = None
                        guest.lines.return_value = []

                        def pause():
                            if guest.pause.call_count == failed_wait:
                                if fault == "oom":
                                    guest.lines.return_value = ["oom-kill: synthetic"]
                                else:
                                    guest.process.poll.return_value = 0

                        guest.pause.side_effect = pause
                        with (
                            patch("run_main_image_scenarios.Guest", return_value=guest),
                            patch("run_main_image_scenarios.exercise_home_search_prompt_targets") as search,
                        ):
                            with self.assertRaisesRegex(FlowError, error):
                                exercise_home_search_seeded_files(
                                    scenario, root, (DIRECTORY, "crosscheck.txt"), control=control,
                                )
                        self.assertEqual(guest.keys.call_args_list, [call("tab")] * failed_wait)
                        guest.type.assert_not_called()
                        guest.stop.assert_called_once_with()
                        scenario.shot.assert_not_called()
                        search.assert_not_called()
                        self.assertNotIn("Home search seeded Files media", scenario.info)

    def test_seeded_files_checks_health_through_consent_and_search(self):
        from run_main_image_scenarios import exercise_home_search_seeded_files

        progress = [
            ("seeded-files", 3, 0),
            (3, 4, 0),
            (4, 4, 1),
            ("seeded-files-consent", 5, 1),
            ("seeded-files-allow", 6, 1),
            ("seeded-files-consent-closed", 7, 1),
            ("seeded-files-hit-1", 9, 2),
            ("seeded-files-hit-2", 11, 3),
            ("seeded-files-results-dismissed", 12, 3),
        ]
        keys = ["tab", "tab", "ret", "f3", "ret", "tab", "ret", "f3", "ret", "f3", "ret", "esc"]
        targets = (DIRECTORY, "crosscheck.txt")
        typed = [targets[0], *targets]
        for control in (False, True):
            for wait, keys_sent, inputs_sent in progress:
                for fault, error in (("oom", "guest reported an OOM"), ("exit", "guest exited before input")):
                    with self.subTest(control=control, wait=wait, fault=fault), tempfile.TemporaryDirectory() as scratch:
                        root = Path(scratch)
                        (root / "data.raw").touch()
                        scenario = Mock(run=root, info={})
                        guest = Mock()
                        guest.process.returncode = 0
                        guest.process.poll.return_value = None
                        guest.lines.return_value = []

                        def fail_at(step):
                            if step == wait:
                                if fault == "oom":
                                    guest.lines.return_value = ["oom-kill: synthetic"]
                                else:
                                    guest.process.poll.return_value = 0

                        scenario.shot.side_effect = lambda _guest, name, _step, **_kw: fail_at(name)
                        guest.pause.side_effect = lambda: fail_at(guest.pause.call_count)
                        with (
                            patch("run_main_image_scenarios.Guest", return_value=guest),
                            patch("run_main_image_scenarios.exercise_home_search_prompt_targets") as search,
                        ):
                            with self.assertRaisesRegex(FlowError, error):
                                exercise_home_search_seeded_files(scenario, root, targets, control=control)
                        self.assertEqual(guest.keys.call_args_list, [call(key) for key in keys[:keys_sent]])
                        self.assertEqual(guest.type.call_args_list, [call(value) for value in typed[:inputs_sent]])
                        guest.stop.assert_called_once_with()
                        search.assert_not_called()
                        self.assertNotIn("Home search seeded Files media", scenario.info)

    def test_third_boot_requires_qmp_quit_acknowledgment_even_after_exit_zero(self):
        from run_main_image_scenarios import exercise_home_search_seeded_files

        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            (root / "data.raw").touch()
            scenario = Mock(run=root, info={})
            seeded, rebooted = Mock(), Mock()
            for boot in (seeded, rebooted):
                boot.boot_media.return_value = ["system", "data"]
                boot.process.returncode = 0
                boot.process.poll.return_value = None
                boot.lines.return_value = []
                boot.serial.read_bytes.return_value = OBSERVED_SERIAL
            rebooted.stop.return_value = False
            with (
                patch("run_main_image_scenarios.Guest", side_effect=[seeded, rebooted]),
                patch("run_main_image_scenarios.exercise_home_search_prompt_targets"),
            ):
                with self.assertRaisesRegex(FlowError, "did not acknowledge QMP quit"):
                    exercise_home_search_seeded_files(scenario, root, (DIRECTORY, "crosscheck.txt"))
            rebooted.stop.assert_called_once_with()
            self.assertNotIn("Home search after relogin reboot media", scenario.info)

    def test_seeded_files_uses_regular_consent_and_checks_each_exact_result(self):
        from home_search_fixture import QUERY
        from run_main_image_scenarios import exercise_home_search_seeded_files

        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            scenario = Mock(run=root, output=root, steps=[], locale="en", info={})
            private = root / "copy"
            private.mkdir()
            (private / "data.raw").touch()
            with (patch("run_main_image_scenarios.Guest") as make_guest,
                  patch("home_search_destinations.select_fixture_destination",
                        return_value=("a" * 64, "b" * 64)) as destination):
                guest, rebooted = Mock(run=private), Mock(run=private)

                def launch(_bundle, _directory, boot_number):
                    if boot_number == 2:
                        return guest
                    guest.stop.assert_called_once_with()
                    self.assertEqual(boot_number, 3)
                    return rebooted

                make_guest.side_effect = launch
                for boot in (guest, rebooted):
                    boot.stop.return_value = True
                    boot.boot_media.return_value = ["system", "data"]
                    boot.process.returncode = 0
                    boot.process.poll.return_value = None
                    boot.lines.return_value = []
                    boot.serial.read_bytes.return_value = OBSERVED_SERIAL
                exercise_home_search_seeded_files(scenario, private, (DIRECTORY, "crosscheck.txt"))

            self.assertEqual(make_guest.call_args_list, [
                call(scenario.bundle, private, 2), call(scenario.bundle, private, 3),
            ])
            guest.stop.assert_called_once_with()
            rebooted.stop.assert_called_once_with()
            self.assertEqual(rebooted.type.call_args_list, [call(QUERY)] * 3)
            self.assertEqual(scenario.info["Home search after relogin reboot media"], ["system", "data"])
            self.assertEqual(destination.call_args_list, [
                call(guest, root / "01-home-note-selection.ppm", root / "02-home-note-destination.ppm", "en", "note"),
                call(guest, root / "03-home-file-selection.ppm", root / "04-home-file-destination.ppm", "en", "file_preview"),
                call(guest, root / "05-home-folder-selection.ppm", root / "06-home-folder-destination.ppm", "en", "folder_first_page"),
            ])
            self.assertEqual([step["sha256"] for step in scenario.steps], ["a" * 64, "b" * 64] * 3)
            self.assertEqual(scenario.unlock.call_args_list, [
                call(guest, "seeded-unlock", before_input=ANY), call(guest, "home-relogin-unlock", before_input=ANY),
                call(rebooted, "home-after-reboot-unlock", before_input=ANY),
            ])
            self.assertEqual(scenario.info["Home search seeded Files media"], ["system", "data"])
            self.assertEqual(guest.keys.call_args_list, [
                call("tab"), call("tab"), call("ret"),
                call("f3"), call("ret"), call("tab"), call("ret"),
                call("f3"), call("ret"), call("f3"), call("ret"),
                call("esc"), call("esc"), call("tab"),
                call("f7"), call("tab"), call("esc"), call("f7"), call("tab"), call("ret"), call("tab"),
                call("f8"), call("tab"), call("esc"), call("f8"), call("tab"), call("ret"), call("tab"),
                call("esc"), call("tab"), call("esc"), call("tab"),
                call("esc"), call("tab"),
                call("f8"), call("tab"), call("ret"), call("tab"),
                call("f8"), call("tab"), call("ret"), call("tab"),
                call("f7"), call("tab"), call("ret"), call("tab"),
                call("f7"), call("tab"), call("ret"), call("tab"),
                call("esc"), call("esc"), call("tab"), call("ret"), call("tab"),
            ])
            self.assertEqual(guest.move_pointer.call_args_list, [call(56, 139)] * 11)
            self.assertEqual(guest.click_pointer.call_args_list, [call()] * 11)
            self.assertEqual(guest.type.call_args_list, [
                call(DIRECTORY), call(DIRECTORY), call("crosscheck.txt"), *([call("crosscheck")] * 11),
            ])
            self.assertEqual([args.args[1] for args in scenario.shot.call_args_list], [
                "seeded-files", "seeded-files-consent", "seeded-files-allow",
                "seeded-files-consent-closed", "seeded-files-hit-1", "seeded-files-hit-2",
                "seeded-files-results-dismissed", "home-launcher", "home-open", "home-initial-results",
                "home-notes-consent", "home-notes-allow", "home-notes-cancelled",
                "home-notes-requested", "home-notes-confirm", "home-notes-launcher",
                "home-notes-reopened", "home-notes-results",
                "home-files-consent", "home-files-allow", "home-files-cancelled",
                "home-files-requested", "home-files-confirm", "home-files-launcher",
                "home-files-reopened", "home-files-results",
                "home-file-launcher", "home-file-reopened", "home-file-results",
                "home-folder-launcher", "home-folder-reopened", "home-folder-results",
                "home-before-revoke-launcher", "home-before-revoke-reopened", "home-before-revoke-results",
                "home-files-revoked-consent", "home-files-revoked-confirm",
                "home-files-revoked-launcher", "home-files-revoked-reopened", "home-files-revoked-results",
                "home-files-restored-consent", "home-files-restored-confirm",
                "home-files-restored-launcher", "home-files-restored-reopened", "home-files-restored-results",
                "home-notes-revoked-consent", "home-notes-revoked-confirm",
                "home-notes-revoked-launcher", "home-notes-revoked-reopened", "home-notes-revoked-results",
                "home-notes-restored-consent", "home-notes-restored-confirm",
                "home-notes-restored-launcher", "home-notes-restored-reopened", "home-notes-restored-results",
                "home-signout-launcher", "home-signout-focused", "home-signed-out",
                "home-relogin-launcher", "home-relogin-reopened", "home-relogin-results",
                "reboot-home-launcher", "reboot-home-open", "reboot-home-initial-results",
                "reboot-home-notes-requested", "reboot-home-notes-confirm", "reboot-home-notes-launcher",
                "reboot-home-notes-reopened", "reboot-home-notes-results",
                "reboot-home-files-requested", "reboot-home-files-confirm", "reboot-home-files-launcher",
                "reboot-home-files-reopened", "reboot-home-files-results",
            ])
            signout_focused = next(args.kwargs["expected_frame"]
                                   for args in scenario.shot.call_args_list
                                   if args.args[1] == "home-signout-focused")
            focus_samples = ((244, 1, (0, 116, 108)), (317, 18, (0, 116, 108)))
            self.assertTrue(signout_focused(self.launcher_frame(focus_samples)))
            self.assertFalse(signout_focused(self.launcher_frame()))
            self.assertFalse(signout_focused(self.launcher_frame(focus_samples[:1])))
            self.assertFalse(signout_focused(self.launcher_frame((*focus_samples, (91, 112, (0, 0, 0))))))
            witnesses = {args.args[1]: args.kwargs["expected_frame"]
                         for args in scenario.shot.call_args_list if args.args[1].endswith("-consent")}
            notes = self.permission_frame("Let Home search note titles?")
            files = self.permission_frame("Let Home search file names?")
            self.assertTrue(witnesses["home-notes-consent"](notes))
            self.assertFalse(witnesses["home-notes-consent"](files))
            self.assertTrue(witnesses["home-files-consent"](files))
            self.assertFalse(witnesses["home-files-consent"](notes))
            from test_home_search_frames import FILE, FOLDER, NOTE, HomeSearchFramesTest

            needed_captions = {
                "home-files-revoked-consent": "Stop Home from searching file names?",
                "home-files-restored-consent": "Let Home search file names?",
                "home-notes-revoked-consent": "Stop Home from searching note titles?",
            }
            for stage, caption in needed_captions.items():
                self.assertTrue(witnesses[stage](self.permission_frame(caption)))
                for wrong in set(needed_captions.values()) - {caption}:
                    self.assertFalse(witnesses[stage](self.permission_frame(wrong)))
            visible = {args.args[1]: args.kwargs["expected_frame"]
                       for args in scenario.shot.call_args_list if args.args[1].endswith("-results")}
            removed_files = HomeSearchFramesTest.frame((NOTE,), unavailable=("Files",))
            removed_notes = HomeSearchFramesTest.frame((FILE, FOLDER), unavailable=("Notes",))
            both = HomeSearchFramesTest.frame((FILE, FOLDER, NOTE))
            for stage, expected in (
                ("home-files-revoked-results", removed_files), ("home-notes-revoked-results", removed_notes)
            ):
                self.assertTrue(visible[stage](expected))
                self.assertFalse(visible[stage](both))
            relogin = HomeSearchFramesTest.frame((), unavailable=("Files", "Notes"))
            self.assertTrue(visible["home-initial-results"](relogin))
            self.assertFalse(visible["home-initial-results"](both))
            self.assertTrue(visible["home-relogin-results"](relogin))
            self.assertFalse(visible["home-relogin-results"](both))
            guest.stop.assert_called_once_with()

    @staticmethod
    def permission_frame(caption, *, allow=False):
        from run_main_image_scenarios import desktop_ascii_glyphs

        glyphs = desktop_ascii_glyphs()
        pixels = bytearray(b"\xff" * (320 * 200 * 3))

        def paint(x, y, color):
            start = (y * 320 + x) * 3
            pixels[start:start + 3] = bytes(color)

        left = 156 if allow else 28
        for x in range(left, left + 116):
            for y in range(105, 129):
                if y in (105, 128) or x in (left, left + 115):
                    paint(x, y, (0, 116, 108))
        paint(28, 82, (25, 37, 43))
        for index, character in enumerate(caption):
            for row, bits in enumerate(glyphs[character]):
                for column in range(6):
                    if bits & (32 >> column):
                        paint(28 + index * 7 + column, 49 + row, (25, 37, 43))
        return b"P6\n320 200\n255\n" + pixels

    @staticmethod
    def launcher_frame(additional_pixels=()):
        pixels = bytearray(320 * 200 * 3)
        for x, y, color in ((91, 112, (8, 119, 110)), (197, 32, (8, 119, 110)),
                            (0, 195, (243, 247, 247)), (319, 195, (243, 247, 247)),
                            *additional_pixels):
            position = (y * 320 + x) * 3
            pixels[position:position + 3] = bytes(color)
        return b"P6\n320 200\n255\n" + pixels

    def test_home_search_does_not_publish_a_matching_frame_after_guest_exit(self):
        from run_main_image_scenarios import Scenario, exercise_home_search_prompt_targets

        frame = self.launcher_frame()
        guest = Mock()
        guest.lines.return_value = []
        guest.process.poll.side_effect = [None, 1]

        def capture(path, *, accept_unchanged, expected_frame):
            self.assertTrue(accept_unchanged)
            path.write_bytes(frame)
            self.assertTrue(expected_frame(frame))
            return frame

        guest.settle.side_effect = capture
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            output = root / "evidence"
            output.mkdir()
            scenario = Scenario(root, output, "en")
            with self.assertRaisesRegex(FlowError, "home-launcher guest exited before input"):
                exercise_home_search_prompt_targets(scenario, guest)
            self.assertEqual(scenario.steps, [])
            self.assertEqual(list(output.iterdir()), [])
            self.assertEqual(list(root.iterdir()), [output])
            guest.click_pointer.assert_not_called()

    def test_home_launcher_and_sign_out_check_health_before_the_next_action(self):
        from run_main_image_scenarios import exercise_home_search_prompt_targets

        for stage, shot_name, settle_number, expected_moves, expected_clicks in (
            ("launcher frame", "home-launcher", None, 0, 0),
            ("launcher hover", None, 1, 1, 0),
            ("opened Home frame", "home-open", None, 1, 1),
            ("sign out launcher frame", "home-signout-launcher", None, 10, 10),
            ("sign out focused frame", "home-signout-focused", None, 10, 10),
            ("signed out frame", "home-signed-out", None, 10, 10),
        ):
            for reason in ("OOM", "exited"):
                with self.subTest(stage=stage, reason=reason):
                    guest = Mock(run=Path("private"))
                    guest.lines.return_value = []
                    guest.process.poll.return_value = None
                    scenario = Mock(locale="en", steps=[], output=Path("report"))

                    def lose_health():
                        if reason == "OOM":
                            guest.lines.return_value = ["Out of memory"]
                        else:
                            guest.process.poll.return_value = 0

                    def shot(_guest, name, _description, *, expected_frame, before_publish):
                        if name == shot_name:
                            lose_health()
                        before_publish()

                    def settle(*_args, **_kwargs):
                        if guest.settle.call_count == settle_number:
                            lose_health()

                    scenario.shot.side_effect = shot
                    guest.settle.side_effect = settle
                    with patch("home_search_destinations.select_fixture_destination",
                               return_value=("a" * 64, "b" * 64)):
                        with self.assertRaisesRegex(FlowError, reason):
                            exercise_home_search_prompt_targets(scenario, guest)
                    self.assertEqual(guest.move_pointer.call_count, expected_moves)
                    self.assertEqual(guest.click_pointer.call_count, expected_clicks)
                    scenario.unlock.assert_not_called()
                    if shot_name == "home-signout-focused":
                        self.assertEqual(guest.keys.call_args_list[-3:], [call("esc"), call("esc"), call("tab")])
                    if expected_moves < 10:
                        guest.type.assert_not_called()

    def test_home_search_rejects_unhealthy_consent_control_and_final_frames(self):
        from run_main_image_scenarios import exercise_home_search_prompt_targets

        for stage, control in (
            ("home-initial-results", False),
            ("home-notes-allow", False),
            ("home-files-confirm", False),
            ("home-files-revoked-confirm", False),
            ("home-relogin-results", False),
            ("home-control-notes-results", True),
            ("home-control-notes-app", True),
            ("home-control-notes-open", True),
        ):
            for reason in ("OOM", "exited"):
                with self.subTest(stage=stage, reason=reason):
                    guest = Mock(run=Path("private"))
                    guest.lines.return_value = []
                    guest.process.poll.return_value = None
                    scenario = Mock(locale="en", steps=[], output=Path("report"))
                    actions_at_fault = []

                    def action_counts():
                        return (guest.keys.call_count, guest.type.call_count, guest.click_pointer.call_count,
                                scenario.replace.call_count, scenario.unlock.call_count)

                    def shot(_guest, name, _description, *, expected_frame, before_publish):
                        if name == stage:
                            actions_at_fault.append(action_counts())
                            if reason == "OOM":
                                guest.lines.return_value = ["Out of memory"]
                            else:
                                guest.process.poll.return_value = 0
                        before_publish()

                    scenario.shot.side_effect = shot
                    with patch("home_search_destinations.select_fixture_destination",
                               return_value=("a" * 64, "b" * 64)):
                        with self.assertRaisesRegex(FlowError, reason):
                            exercise_home_search_prompt_targets(scenario, guest, control=control)
                    self.assertEqual(actions_at_fault, [action_counts()])

    def test_home_search_does_not_type_query_after_failed_focus_pause(self):
        from run_main_image_scenarios import exercise_home_search_prompt_targets

        guest = Mock(run=Path("private"))
        guest.lines.return_value = []
        guest.process.poll.return_value = None
        scenario = Mock(locale="en", steps=[])

        def pause():
            guest.process.poll.return_value = 0

        guest.pause.side_effect = pause
        with self.assertRaisesRegex(FlowError, "exited"):
            exercise_home_search_prompt_targets(scenario, guest, control=True)
        guest.type.assert_not_called()

    def test_standard_control_does_not_type_replacement_if_guest_exits_during_erase(self):
        from home_search_fixture import QUERY
        from run_main_image_scenarios import Scenario, exercise_home_search_prompt_targets

        guest = Mock(run=Path("private"))
        guest.lines.return_value = []
        guest.process.poll.return_value = None
        scenario = Mock(locale="en", steps=[])
        scenario.replace.side_effect = lambda *args, **kwargs: Scenario.replace(scenario, *args, **kwargs)

        def send_keys(*keys):
            if "backspace" in keys:
                guest.process.poll.return_value = 0

        guest.keys.side_effect = send_keys
        with self.assertRaisesRegex(FlowError, "exited"):
            exercise_home_search_prompt_targets(scenario, guest, control=True)
        self.assertEqual(guest.type.call_args_list, [call(QUERY)])
        self.assertNotIn(call("f8"), guest.keys.call_args_list)

    def test_home_approval_reopens_from_launcher_and_types_the_query_for_each_result_state(self):
        from home_search_fixture import QUERY
        from run_main_image_scenarios import exercise_home_search_prompt_targets

        log = Mock()
        guest = log.guest
        guest.run = Path("private")
        guest.process.poll.return_value = None
        guest.lines.return_value = []
        scenario = log.scenario
        scenario.locale = "en"
        scenario.steps = []
        scenario.output = Path("report")
        with patch("home_search_destinations.select_fixture_destination", return_value=("a" * 64, "b" * 64)):
            exercise_home_search_prompt_targets(scenario, guest)
        filtered = [item for item in log.mock_calls
                    if item[0] in ("guest.keys", "guest.type", "guest.click_pointer", "scenario.shot")]
        events = [(item[0], item.args[1] if item[0] == "scenario.shot"
                   else item.args[0] if item.args else None) for item in filtered]
        for provider, previous, phase in (
            ("notes", "home-initial-results", "notes_enabled"),
            ("files", "home-notes-results", "both_enabled"),
        ):
            with self.subTest(provider=provider):
                after = events[events.index(("scenario.shot", previous)) + 1:]
                start = after.index(("scenario.shot", f"home-{provider}-confirm"))
                self.assertEqual(after[start:start + 8], [
                    ("scenario.shot", f"home-{provider}-confirm"),
                    ("guest.keys", "ret"),
                    ("scenario.shot", f"home-{provider}-launcher"),
                    ("guest.click_pointer", None),
                    ("scenario.shot", f"home-{provider}-reopened"),
                    ("guest.keys", "tab"),
                    ("guest.type", QUERY),
                    ("scenario.shot", f"home-{provider}-results"),
                ])
                from test_home_search_frames import FILE, FOLDER, NOTE, HomeSearchFramesTest

                notes = HomeSearchFramesTest.frame((NOTE,), unavailable=("Files",))
                both = HomeSearchFramesTest.frame((FILE, FOLDER, NOTE))
                captures = {item.args[1]: item.kwargs["expected_frame"]
                            for item in log.mock_calls if item[0] == "scenario.shot"}
                expected, wrong = (notes, both) if phase == "notes_enabled" else (both, notes)
                self.assertTrue(captures[f"home-{provider}-results"](expected))
                self.assertFalse(captures[f"home-{provider}-results"](wrong))

    def test_standard_manifest_control_runs_the_resource_negative_path(self):
        from run_main_image_scenarios import SCENARIOS

        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            scenario = Mock(run=root, data=root / "data.raw", locale="en", info={})
            scenario.boot.return_value.process.returncode = 0
            scenario.boot.return_value.process.poll.return_value = None
            scenario.boot.return_value.lines.return_value = []
            scenario.boot.return_value.serial.read_bytes.return_value = OBSERVED_SERIAL
            with (patch("home_search_fixture.seed_home_search_files"),
                  patch("home_search_receipt.require_bundle_home_manifest", return_value="control") as manifest,
                  patch("run_main_image_scenarios.exercise_home_search_seeded_files") as seeded):
                checks = SCENARIOS["home-search-control"](scenario)
            manifest.assert_called_once_with(scenario.bundle, "control")
            self.assertEqual(seeded.call_args.kwargs, {"control": True})
            self.assertEqual(scenario.info["Home search manifest sha256"], "control")
            self.assertTrue(checks["Standard Home displayed no fixture rows or consent dialog after either shortcut"])
            self.assertTrue(checks["Standard Home opened Notes from the Apps result"])
            self.assertNotIn("Home showed distinct Notes and Files consent prompts and returned after Cancel", checks)

    def test_resource_negative_control_waits_for_changed_query_after_each_shortcut(self):
        from home_search_fixture import QUERY, SECOND_PROFILE_QUERY
        from run_main_image_scenarios import exercise_home_search_prompt_targets
        from test_home_search_frames import NOTE, HomeSearchFramesTest

        guest = Mock(run=Path("private"))
        guest.process.poll.return_value = None
        guest.lines.return_value = []
        scenario = Mock(locale="en", steps=[])
        with patch("home_search_destinations.select_fixture_destination") as opened:
            exercise_home_search_prompt_targets(scenario, guest, control=True)
        opened.assert_not_called()
        self.assertEqual(guest.keys.call_args_list, [call("esc"), call("tab"), call("f7"), call("f8"), call("down"), call("ret")])
        self.assertEqual(scenario.replace.call_args_list, [
            call(guest, QUERY, SECOND_PROFILE_QUERY, before_input=ANY),
            call(guest, SECOND_PROFILE_QUERY, QUERY, before_input=ANY),
            call(guest, QUERY, "notes", before_input=ANY),
        ])
        empty = {query: HomeSearchFramesTest.frame((), query=query, unavailable=("Files", "Notes"))
                 for query in (QUERY, SECOND_PROFILE_QUERY)}
        for provider, old, new in (("notes", QUERY, SECOND_PROFILE_QUERY),
                                   ("files", SECOND_PROFILE_QUERY, QUERY)):
            with self.subTest(provider=provider):
                witness = next(shot.kwargs["expected_frame"] for shot in scenario.shot.call_args_list
                               if shot.args[1] == f"home-control-{provider}-results")
                self.assertFalse(witness(empty[old]))
                self.assertTrue(witness(empty[new]))
                self.assertFalse(witness(HomeSearchFramesTest.frame((NOTE,), query=new, unavailable=("Files",))))

    def test_standard_home_requires_the_selected_app_and_the_matching_notes_fixture(self):
        from home_search_frames import CANVAS, PRIMARY, SURFACE
        from run_main_image_scenarios import exercise_home_search_prompt_targets
        from test_home_search_destinations import synthetic_frame
        from test_home_search_frames import HomeSearchFramesTest

        guest = Mock(run=Path("private"))
        guest.process.poll.return_value = None
        guest.lines.return_value = []
        scenario = Mock(locale="en", steps=[])
        exercise_home_search_prompt_targets(scenario, guest, control=True)

        captures = {shot.args[1]: shot.kwargs["expected_frame"] for shot in scenario.shot.call_args_list}
        app = captures["home-control-notes-app"]
        self.assertTrue(app(HomeSearchFramesTest.frame((("Notes", "Apps"),), query="notes")))
        self.assertFalse(app(HomeSearchFramesTest.frame((("Notes", "Notes"),), query="notes")))
        self.assertFalse(app(HomeSearchFramesTest.frame((("Notes", "Apps"),), query="crosscheck")))
        self.assertFalse(app(HomeSearchFramesTest.frame((("Notes", "Apps"),), query="notesx")))
        self.assertFalse(app(HomeSearchFramesTest.frame((("Files", "Apps"),), query="notes")))

        arrival = captures["home-control-notes-open"]
        heading = (12, 12, "Minagi Notes", PRIMARY, CANVAS, 296)
        title = (28, 88, NOTE_TITLE, PRIMARY, SURFACE, 264)
        body = (28, 120, NOTE_BODY, PRIMARY, SURFACE, 264)
        self.assertTrue(arrival(synthetic_frame(heading, title, body)))
        self.assertFalse(arrival(synthetic_frame(heading, title)))

    def test_resource_negative_control_fails_when_a_dialog_arrives_after_stale_frames(self):
        from home_search_fixture import QUERY, SECOND_PROFILE_QUERY
        from run_main_image_scenarios import exercise_home_search_prompt_targets
        from test_home_search_frames import HomeSearchFramesTest

        empty = {query: HomeSearchFramesTest.frame((), query=query, unavailable=("Files", "Notes"))
                 for query in (QUERY, SECOND_PROFILE_QUERY)}
        for provider, old in (("notes", QUERY), ("files", SECOND_PROFILE_QUERY)):
            with self.subTest(provider=provider):
                guest = Mock(run=Path("private"))
                guest.process.poll.return_value = None
                guest.lines.return_value = []
                scenario = Mock(locale="en", steps=[])
                failed_stage = f"home-control-{provider}-results"
                caption = ("Let Home search note titles?" if provider == "notes"
                           else "Let Home search file names?")

                def shot(_guest, name, _description, *, expected_frame, before_publish):
                    if name != failed_stage:
                        return
                    for frame in (empty[old], empty[old], empty[old], self.permission_frame(caption)):
                        if expected_frame(frame):
                            return
                    raise FlowError("no expected picture after delayed dialog")

                scenario.shot.side_effect = shot
                with self.assertRaisesRegex(FlowError, "delayed dialog"):
                    exercise_home_search_prompt_targets(scenario, guest, control=True)
                if provider == "notes":
                    self.assertNotIn(call("f8"), guest.keys.call_args_list)

    def test_home_consent_checks_exact_provider_and_focus(self):
        from run_main_image_scenarios import desktop_ascii_glyphs, home_search_permission_prompt

        expected = "Let Home search note titles?"
        glyphs = desktop_ascii_glyphs()
        allow = self.permission_frame(expected, allow=True)
        self.assertTrue(home_search_permission_prompt(allow, glyphs, expected, allow_focused=True))
        self.assertFalse(home_search_permission_prompt(allow, glyphs, expected))
        for caption in ("Files", expected + " More"):
            self.assertFalse(home_search_permission_prompt(self.permission_frame(caption), glyphs, expected))




@unittest.skipUnless(
    all(shutil.which(tool) for tool in ("mke2fs", "e2fsck", "debugfs")),
    "requires ext4 host tools",
)
class HomeSearchFixtureTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        self.tree = self.scratch / "tree"
        self.relative_root = Path("profile-files-v1/profile_fixture/root")
        self.files = self.tree / self.relative_root
        self.files.mkdir(parents=True)
        (self.files / DIRECTORY).mkdir()
        self.files_reservation = self.files.parent / "files-root.v2"
        self.files_reservation.write_text(
            "NAGI-FILES-PROFILE-2\n0000000000000001\nprofile_fixture\nprincipal_fixture\n"
            "000000000000000a\n" + "1" * 64 + "\n", encoding="ascii")
        self.files_reservation.chmod(0o600)
        self.notes = self.tree / "profile-notes-v1/profile_fixture/objects"
        self.notes.mkdir(parents=True)
        self.note_directories = (self.notes, self.notes.parent, self.notes.parent.parent)
        for directory in self.note_directories:
            directory.chmod(0o700)
        self.index_name = "0123456789abcdef"
        self.reservation = self.notes.parent / "reservation.v1"
        self.reservation.write_text(
            f"NAGI-NOTES-PROFILE-2\n0000000000000001\nprofile_fixture\n"
            f"principal_fixture\n{self.index_name}\n", encoding="ascii")
        self.reservation.chmod(0o600)
        self.marker = self.notes / ".notes-index-initialized-v1"
        self.marker.write_text(self.index_name, encoding="ascii")
        self.save_notes(profile_record(1, 1, NOTE_TITLE, paragraph("draft")),
                        profile_record(1, 2, NOTE_TITLE, paragraph(NOTE_BODY)))
        self.source = self.scratch / "original.raw"
        self.output = self.scratch / "seeded.raw"

    def save_notes(self, *records, directory=None):
        index = PROFILE_NOTES_MAGIC + struct.pack(">I", len(records)) + b"".join(records)
        wrapped = SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, 3, len(index)) + index
        ((self.notes if directory is None else directory) / self.index_name).write_bytes(wrapped)

    def image(self):
        subprocess.run(
            ["mke2fs", "-q", "-F", "-t", "ext4", "-d", str(self.tree), str(self.source), "8M"],
            check=True, capture_output=True,
        )
        folder = f"/{self.relative_root}/{DIRECTORY}"
        commands = [f"sif {folder} uid 1101", f"sif {folder} gid 1201"]
        for protected in (*self.note_directories, self.reservation, self.files_reservation):
            if protected.exists():
                commands.append(f"sif /{protected.relative_to(self.tree)} uid 0")
        debugfs(self.source, *commands, write=True)

    def digest(self):
        return hashlib.sha256(self.source.read_bytes()).digest()

    def test_readback_checks_the_current_note_in_each_distinct_profile(self):
        other = self.notes.parent.parent / "profile_second" / "objects"
        other.mkdir(parents=True)
        other.chmod(0o700)
        other.parent.chmod(0o700)
        reservation = other.parent / "reservation.v1"
        reservation.write_text(
            f"NAGI-NOTES-PROFILE-2\n0000000000000001\nprofile_second\n"
            f"principal_fixture\n{self.index_name}\n", encoding="ascii",
        )
        reservation.chmod(0o600)
        self.note_directories += (other.parent, other, reservation)
        (other / self.marker.name).write_text(self.index_name, encoding="ascii")
        first = profile_record(1, 1, SECOND_PROFILE_NOTE_TITLE, paragraph(SECOND_PROFILE_NOTE_BODY))
        self.save_notes(first, directory=other)
        self.image()
        before = self.digest()
        require_profile_note_witnesses(self.source, "profile_fixture", "profile_second")
        report = {"sha256": before.hex(), "profile_a": "profile_fixture", "profile_b": "profile_second"}
        self.assertEqual(verify_stopped_profile_data(self.source, report), before.hex())
        with self.assertRaisesRegex(ValueError, "digest differs"):
            verify_stopped_profile_data(self.source, {**report, "sha256": "0" * 64})
        with self.assertRaisesRegex(DataError, "distinct Home Search Profiles"):
            verify_stopped_profile_data(self.source, {**report, "profile_b": report["profile_a"]})
        with self.assertRaisesRegex(ValueError, "stopped Profile Data evidence"):
            verify_stopped_profile_data(self.source, {"sha256": before.hex()})
        self.assertEqual(self.digest(), before)

        with self.assertRaisesRegex(DataError, "distinct Home Search Profiles"):
            require_profile_note_witnesses(self.source, "profile_fixture", "profile_fixture")
        with self.assertRaisesRegex(DataError, "missing Files fixture directory"):
            require_profile_note_witnesses(self.source, "profile_second", "profile_fixture")

        reservation_a = self.files_reservation.read_text(encoding="ascii")
        for mismatched in (
            reservation_a.replace("principal_fixture", "principal_different"),
            reservation_a.replace("0000000000000001", "0000000000000002", 1),
        ):
            self.files_reservation.write_text(mismatched, encoding="ascii")
            self.image()
            before = self.digest()
            with self.assertRaisesRegex(DataError, "Files and Notes owner scope differs"):
                require_profile_note_witnesses(self.source, "profile_fixture", "profile_second")
            self.assertEqual(self.digest(), before)
        self.files_reservation.write_text(reservation_a, encoding="ascii")

        self.save_notes(
            first, profile_record(1, 2, SECOND_PROFILE_NOTE_TITLE, paragraph("changed")),
            directory=other,
        )
        self.image()
        before = self.digest()
        with self.assertRaisesRegex(DataError, "one live Notes fixture"):
            verify_stopped_profile_data(self.source, {**report, "sha256": before.hex()})
        self.assertEqual(self.digest(), before)

    def test_positive_index_matches_the_rust_notes_store_writer(self):
        # Real ProfileNotesObjectStore::commit created the two revisions.
        expected = "40367518b8b2baf94b7255ccf61a972dbeed2973892a1a80623c5a3e09e9d45e"
        snapshot = (self.notes / self.index_name).read_bytes()
        self.assertEqual(hashlib.sha256(snapshot[SNAPSHOT_HEADER.size:]).hexdigest(), expected)

    def test_adds_both_witnesses_without_changing_input_or_owner_record(self):
        self.image()
        before = self.digest()
        seed_home_search_files(self.source, self.output)
        self.assertEqual(self.digest(), before)
        self.assertEqual(self.output.stat().st_mode & 0o777, 0o600)
        with read_data_tree(self.output) as (tree, _, repairs):
            self.assertFalse(repairs)
            for note_file in (*self.notes.iterdir(), self.reservation):
                self.assertEqual(
                    (tree / note_file.relative_to(self.tree)).read_bytes(), note_file.read_bytes())
            files = tree / self.relative_root
            for path, body in FILE_BODIES.items():
                witness = files / path
                self.assertEqual(witness.read_bytes(), body)
                self.assertEqual(witness.stat().st_mode & 0o777, 0o600)
                stat = debugfs(self.output, f"stat /{self.relative_root}/{path}")
                self.assertRegex(stat, r"User:\s+1101\s+Group:\s+1201\b")
                attributes = debugfs(self.output, f"ea_list /{self.relative_root}/{path}")
                self.assertNotIn("trusted.nagi.files.identity", attributes)
            self.assertEqual((files.parent / "files-root.v2").read_bytes(),
                             self.files_reservation.read_bytes())

    def test_rejects_a_nonempty_folder_before_writing_a_seeded_copy(self):
        (self.files / DIRECTORY / "existing.txt").write_bytes(b"preserve")
        self.image()
        before = self.digest()
        with self.assertRaisesRegex(DataError, "empty Files folder"):
            seed_home_search_files(self.source, self.output)
        self.assertEqual(self.digest(), before)
        self.assertFalse(self.output.exists())

    def test_rejects_a_preexisting_preview_file(self):
        preview = next(path for path in FILE_BODIES if "/" not in path)
        (self.files / preview).write_bytes(b"original file")
        self.image()
        before = self.digest()
        with self.assertRaisesRegex(DataError, "preview fixture already exists"):
            seed_home_search_files(self.source, self.output)
        self.assertEqual(self.digest(), before)
        self.assertFalse(self.output.exists())

    def test_a_failed_second_write_leaves_input_and_output_untouched(self):
        self.image()
        before = self.digest()
        writes = []

        def fail_second_write(image, *commands, write=False):
            if write:
                writes.append(commands[0])
                if len(writes) == 2:
                    preview = next(path for path in FILE_BODIES if "/" not in path)
                    contents = debugfs(image, f"cat /{self.relative_root}/{preview}")
                    self.assertIn(FILE_BODIES[preview].decode("ascii"), contents)
                    raise DataError("second fixture write failed")
            return debugfs(image, *commands, write=write)

        with patch("home_search_fixture.debugfs", side_effect=fail_second_write):
            with self.assertRaisesRegex(DataError, "second fixture write failed"):
                seed_home_search_files(self.source, self.output)
        self.assertEqual(len(writes), 2)
        self.assertEqual(self.digest(), before)
        self.assertFalse(self.output.exists())

    def test_rejects_note_found_only_in_an_older_revision(self):
        self.save_notes(profile_record(1, 1, NOTE_TITLE, paragraph(NOTE_BODY)),
                        profile_record(1, 2, NOTE_TITLE, paragraph("changed")))
        self.image()
        with self.assertRaisesRegex(DataError, "one live Notes fixture"):
            seed_home_search_files(self.source, self.output)
        self.assertFalse(self.output.exists())

    def test_rejects_duplicate_live_witnesses(self):
        self.save_notes(profile_record(1, 1, NOTE_TITLE, paragraph(NOTE_BODY)),
                        profile_record(2, 1, NOTE_TITLE, paragraph(NOTE_BODY)))
        self.image()
        with self.assertRaisesRegex(DataError, "one live Notes fixture"):
            seed_home_search_files(self.source, self.output)
        self.assertFalse(self.output.exists())

    def test_rejects_the_witness_on_a_different_profile(self):
        self.notes.parent.rename(self.notes.parent.with_name("profile_other"))
        self.image()
        before = self.digest()
        with self.assertRaisesRegex(DataError, "same-profile Notes"):
            seed_home_search_files(self.source, self.output)
        self.assertEqual(self.digest(), before)
        self.assertFalse(self.output.exists())

    def test_rejects_a_snapshot_the_current_store_does_not_point_to(self):
        self.marker.write_text("0123456789abcdee", encoding="ascii")
        self.image()
        with self.assertRaisesRegex(DataError, "same-profile Notes"):
            seed_home_search_files(self.source, self.output)
        self.assertFalse(self.output.exists())

    def test_rejects_mismatched_reservation_profile_even_when_the_note_is_present(self):
        reservation = self.reservation.read_text()
        self.reservation.write_text(reservation.replace("profile_fixture", "profile_other"))
        self.image()
        with self.assertRaisesRegex(DataError, "same-profile Notes owner reservation"):
            seed_home_search_files(self.source, self.output)
        self.assertFalse(self.output.exists())

    def test_rejects_notes_scope_that_differs_from_the_files_owner(self):
        exact = self.reservation.read_text()
        for original, foreign in (
            ("0000000000000001", "0000000000000002"),
            ("principal_fixture", "principal_other"),
        ):
            with self.subTest(field=original):
                self.reservation.write_text(exact.replace(original, foreign))
                self.image()
                with self.assertRaisesRegex(DataError, "Files and Notes owner scope"):
                    seed_home_search_files(self.source, self.output)
                self.assertFalse(self.output.exists())

    def test_rejects_a_notes_directory_with_public_permissions(self):
        self.notes.chmod(0o755)
        self.image()
        with self.assertRaisesRegex(DataError, "private Notes directory"):
            seed_home_search_files(self.source, self.output)
        self.assertFalse(self.output.exists())

    def test_rejects_a_hard_linked_notes_reservation(self):
        self.image()
        reservation = self.reservation.relative_to(self.tree)
        debugfs(self.source, f"ln /{reservation} /{reservation}.alias",
                f"sif /{reservation} links_count 2", write=True)
        with self.assertRaisesRegex(DataError, "single-link Notes owner reservation"):
            seed_home_search_files(self.source, self.output)
        self.assertFalse(self.output.exists())

    def test_rejects_another_profile_root_and_existing_output(self):
        (self.files.parent.parent / "profile_other" / "root").mkdir(parents=True)
        self.image()
        before = self.digest()
        with self.assertRaisesRegex(DataError, "one Files profile"):
            seed_home_search_files(self.source, self.output)
        self.assertEqual(self.digest(), before)
        self.assertFalse(self.output.exists())
        self.output.write_bytes(b"existing output")
        with self.assertRaises(FileExistsError):
            seed_home_search_files(self.source, self.output)
        self.assertEqual(self.output.read_bytes(), b"existing output")
