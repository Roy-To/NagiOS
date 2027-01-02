"""Host checks for development image input sequences without booting a guest."""

import json
from pathlib import Path
import re
import shutil
import socket
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, call, patch

import run_main_image_flow as flow
from home_focus_frames import (
    _focus_glyphs,
    _pid1_ascii_glyphs,
    focus_label_bitmap,
    focus_label_text,
    has_focus_setting,
)
from home_search_frames import load_glyphs, text_pixels
from main_image_data import DataError, ProfileSettings, SettingsReadback, profile_settings_from_tree
from main_image_evidence import BUNDLE_FILES, INPUT_ACCEPTANCE_APPS, REQUIRED_CRITERIA, require_input_acceptance


class PointerLaunchTests(unittest.TestCase):
    def test_relative_input_reaches_home_from_any_desktop_corner(self):
        guest = object.__new__(flow.Guest)
        guest.socket = Path("fixture.qmp")
        with patch.object(flow, "qmp_command") as qmp, patch.object(flow.time, "sleep"):
            guest.move_pointer(*flow.DESKTOP_TILES["home"])
            guest.click_pointer()
        events = [event for invocation in qmp.call_args_list
                  for event in invocation.kwargs["arguments"]["events"]]
        for invocation in qmp.call_args_list:
            self.assertEqual(invocation.args, (guest.socket, "input-send-event", 5))
        for x, y in ((0, 0), (319, 0), (319, 199), (0, 199)):
            for event in events[:-2]:
                self.assertEqual(event["type"], "rel")
                axis, delta = event["data"]["axis"], event["data"]["value"]
                self.assertLessEqual(abs(delta), 100)
                if axis == "x":
                    x = max(0, min(319, x + delta))
                else:
                    y = max(0, min(199, y + delta))
            self.assertEqual((x, y), flow.DESKTOP_TILES["home"])
        for invocation, down in zip(qmp.call_args_list[-2:], (True, False)):
            self.assertEqual(invocation.kwargs["arguments"]["events"],
                             [{"type": "btn", "data": {"button": "left", "down": down}}])

    def test_pointer_launch_compares_with_the_focused_desktop_before_clicking(self):
        guest = Mock(run=Path("fixture"))
        guest.settle.return_value = b"app frame"
        runner = flow.Flow(Path("bundle"), Path("report"), "ja", pointer_launch=True)
        self.assertEqual(
            runner.opened_app(guest, "files", "files", "Files opened", advance=True),
            b"app frame",
        )
        self.assertEqual(guest.mock_calls, [
            call.keys("tab"),
            call.pause(),
            call.move_pointer(*flow.DESKTOP_TILES["files"]),
            call.settle(Path("fixture/pending.png"), require_stable=True, accept_unchanged=True),
            call.click_pointer(),
            call.settle(Path("report/01-files.png"), require_stable=True),
        ])

    def test_failed_pointer_baseline_does_not_click_or_fall_back_to_enter(self):
        guest = Mock(run=Path("fixture"))
        guest.settle.side_effect = flow.FlowError("Desktop did not settle")
        runner = flow.Flow(Path("bundle"), Path("report"), "en", pointer_launch=True)
        with self.assertRaisesRegex(flow.FlowError, "Desktop did not settle"):
            runner.opened_app(guest, "home", "home", "Home opened")
        guest.click_pointer.assert_not_called()
        guest.keys.assert_not_called()

    def test_keyboard_launch_remains_the_default(self):
        guest = Mock()
        runner = flow.Flow(Path("bundle"), Path("report"), "en")
        runner.open_app(guest, "calendar", advance=True)
        self.assertEqual(guest.mock_calls, [call.keys("tab"), call.pause(), call.keys("ret")])


    def test_settings_pointer_path_selects_dark_and_closes_without_keyboard(self):
        guest = Mock(run=Path("fixture"))
        guest.settle.return_value = b"guest frame"
        runner = flow.Flow(Path("bundle"), Path("report"), "ja", pointer_launch=True)
        runner.exercise_settings(guest)
        baseline = call.settle(Path("fixture/pending.png"),
                               require_stable=True, accept_unchanged=True)
        self.assertEqual(guest.mock_calls, [
            call.move_pointer(12, 86), baseline, call.click_pointer(),
            call.settle(Path("report/01-settings-dark.png"), require_stable=True),
            call.move_pointer(12, 146), baseline, call.click_pointer(),
            call.settle(Path("report/02-settings-closed.png"), require_stable=True),
        ])

    def test_settings_keyboard_path_keeps_its_previous_actions(self):
        guest = Mock()
        guest.settle.return_value = b"guest frame"
        runner = flow.Flow(Path("bundle"), Path("report"), "en")
        runner.exercise_settings(guest)
        self.assertEqual(guest.mock_calls, [
            call.keys("down", "down", "down", "ret"),
            call.settle(Path("report/01-settings-dark.png"), require_stable=False),
            call.keys("esc"), call.pause(),
        ])

    def test_calendar_pointer_path_opens_editor_saves_goes_back_and_closes(self):
        guest = Mock(run=Path("fixture"))
        guest.settle.return_value = b"guest frame"
        runner = flow.Flow(Path("bundle"), Path("report"), "ja", pointer_launch=True)
        runner.exercise_calendar(guest)
        runner.close_to_desktop(guest, "calendar")
        baseline = call.settle(Path("fixture/pending.png"),
                               require_stable=True, accept_unchanged=True)
        self.assertEqual(guest.mock_calls, [
            call.move_pointer(198, 190), baseline, call.click_pointer(),
            call.settle(Path("report/01-calendar-editor.png"), require_stable=True),
            call.type(flow.EVENT_TITLE),
            call.settle(Path("report/02-calendar-new.png"), require_stable=True),
            call.move_pointer(274, 190), baseline, call.click_pointer(),
            call.settle(Path("report/03-calendar-saved.png"), require_stable=True),
            call.move_pointer(46, 190), baseline, call.click_pointer(),
            call.settle(Path("report/04-calendar-agenda.png"), require_stable=True),
            call.move_pointer(274, 190), baseline, call.click_pointer(),
            call.settle(Path("report/05-calendar-closed.png"), require_stable=True),
        ])

    def test_files_pointer_path_creates_a_folder_and_closes(self):
        guest = Mock(run=Path("fixture"))
        guest.settle.return_value = b"guest frame"
        runner = flow.Flow(Path("bundle"), Path("report"), "ja", pointer_launch=True)
        runner.exercise_files(guest)
        runner.close_to_desktop(guest, "files")
        baseline = call.settle(Path("fixture/pending.png"),
                               require_stable=True, accept_unchanged=True)
        self.assertEqual(guest.mock_calls, [
            call.move_pointer(202, 190), baseline, call.click_pointer(),
            call.settle(Path("report/01-files-folder-form.png"), require_stable=True),
            call.type(flow.FOLDER),
            call.settle(Path("report/02-files-folder-name.png"), require_stable=True),
            call.move_pointer(235, 190), baseline, call.click_pointer(),
            call.settle(Path("report/03-files-created.png"), require_stable=True),
            call.move_pointer(290, 190), baseline, call.click_pointer(),
            call.settle(Path("report/04-files-closed.png"), require_stable=True),
        ])

    def test_notes_pointer_path_saves_title_and_body_and_closes_in_both_locales(self):
        for locale, close_x in (("en", 225), ("ja", 195)):
            with self.subTest(locale=locale):
                guest = Mock(run=Path("fixture"))
                guest.settle.return_value = b"guest frame"
                runner = flow.Flow(Path("bundle"), Path("report"), locale, pointer_launch=True)
                runner.exercise_notes(guest)
                runner.close_to_desktop(guest, "notes")
                baseline = call.settle(Path("fixture/pending.png"),
                                       require_stable=True, accept_unchanged=True)
                self.assertEqual(guest.mock_calls, [
                    call.move_pointer(40, 55), baseline, call.click_pointer(),
                    call.settle(Path("report/01-notes-title-form.png"), require_stable=True),
                    call.type(flow.NOTE_TITLE),
                    call.settle(Path("report/02-notes-title.png"), require_stable=True),
                    call.move_pointer(40, 55), baseline, call.click_pointer(),
                    call.settle(Path("report/03-notes-title-saved.png"), require_stable=True),
                    call.move_pointer(105, 55), baseline, call.click_pointer(),
                    call.settle(Path("report/04-notes-body-form.png"), require_stable=True),
                    call.type(flow.NOTE_BODY),
                    call.settle(Path("report/05-notes-body.png"), require_stable=True),
                    call.move_pointer(40, 6), baseline, call.click_pointer(),
                    call.settle(Path("report/06-notes-saved.png"), require_stable=True),
                    call.move_pointer(close_x, 55), baseline, call.click_pointer(),
                    call.settle(Path("report/07-notes-closed.png"), require_stable=True),
                ])


class SignOutTests(unittest.TestCase):
    @staticmethod
    def frame(canvas, pixels):
        raster = bytearray(bytes(canvas) * (320 * 200))
        for (x, y), color in pixels.items():
            offset = 3 * (320 * y + x)
            raster[offset:offset + 3] = bytes(color)
        return b"P6\n320 200\n255\n" + bytes(raster)

    def desktop(self, theme):
        canvas, top_bar, accent = {
            "light": ((243, 247, 247), (232, 239, 239), (8, 119, 110)),
            "dark": ((17, 25, 36), (11, 17, 26), (48, 157, 145)),
        }[theme]
        return self.frame(canvas, {
            (7, 6): top_bar, (312, 9): accent, (197, 32): accent,
        })

    def unlock(self, *, password_field=True):
        pixels = {
            (42, 35): (8, 119, 110), (250, 35): (8, 119, 110),
            (60, 100): (255, 255, 255), (210, 150): (255, 255, 255),
            (100, 93): (255, 255, 255),
        }
        if password_field:
            pixels.update(dict.fromkeys(((60, 77), (259, 77), (60, 92)), (0, 116, 108)))
        return self.frame((243, 247, 247), pixels)

    def test_first_boot_pointer_requires_desktop_then_unlock_without_keyboard(self):
        for locale, theme in (("en", "light"), ("ja", "dark")):
            with self.subTest(locale=locale, theme=theme), tempfile.TemporaryDirectory() as tmp:
                output = Path(tmp)
                runner = flow.Flow(Path("bundle"), output, locale, pointer_launch=True)
                guest = Mock(run=output)
                desktop, unlock = self.desktop(theme), self.unlock()

                def settle(path, *, require_stable, expected_frame=None):
                    if expected_frame is None:
                        return b"initial desktop PNG"
                    self.assertTrue(require_stable)
                    self.assertEqual(path.name, "evidence-frame.ppm")
                    before_click = guest.click_pointer.call_count == 0
                    accepted, rejected = (desktop, unlock) if before_click else (unlock, desktop)
                    self.assertTrue(expected_frame(accepted))
                    self.assertFalse(expected_frame(rejected))
                    self.assertFalse(expected_frame(self.unlock(password_field=False)))
                    self.assertFalse(expected_frame(b"malformed PPM"))
                    return accepted

                guest.settle.side_effect = settle
                with patch.multiple(
                    runner, register_and_unlock=Mock(), opened_app=Mock(), exercise_notes=Mock(),
                    exercise_calendar=Mock(), exercise_files=Mock(), exercise_settings=Mock(),
                    reopen=Mock(),
                ):
                    runner.first_boot(guest)

                self.assertEqual([entry[0] for entry in guest.mock_calls], [
                    "settle", "move_pointer", "settle", "click_pointer", "settle",
                ])
                guest.move_pointer.assert_called_once_with(281, 10)
                self.assertEqual((output / "02-sign-out-pointer-ready.ppm").read_bytes(), desktop)
                self.assertEqual((output / "03-unlock-after-sign-out.ppm").read_bytes(), unlock)
                self.assertEqual([entry["screen"] for entry in runner.steps], [
                    "01-desktop.png", "02-sign-out-pointer-ready.ppm",
                    "03-unlock-after-sign-out.ppm",
                ])

    def test_pointer_sign_out_fails_closed_when_either_frame_is_missing(self):
        for clicked in (False, True):
            with self.subTest(clicked=clicked), tempfile.TemporaryDirectory() as tmp:
                runner = flow.Flow(Path("bundle"), Path(tmp), "en", pointer_launch=True)
                guest = Mock(run=Path(tmp))
                failure = flow.FlowError("screen did not settle")
                guest.settle.side_effect = [self.desktop("dark"), failure] if clicked else [failure]
                with self.assertRaisesRegex(flow.FlowError, "screen did not settle"):
                    runner.sign_out(guest)
                self.assertEqual(guest.click_pointer.call_count, int(clicked))
                guest.keys.assert_not_called()
                self.assertFalse(list(Path(tmp).glob("*unlock-after-sign-out*")))

    def test_keyboard_sign_out_keeps_its_previous_actions(self):
        runner = flow.Flow(Path("bundle"), Path("report"), "en")
        guest = Mock(run=Path("fixture"))
        guest.settle.return_value = b"frame"
        runner.sign_out(guest)
        self.assertEqual(guest.mock_calls, [
            call.keys("tab"),
            call.settle(Path("report/01-sign-out-focused.png"), require_stable=False),
            call.keys("ret"),
            call.settle(Path("report/02-unlock-after-sign-out.png"), require_stable=False),
        ])


class GuestStopTests(unittest.TestCase):
    def test_deep_run_uses_the_same_short_socket_to_launch_and_stop(self):
        with tempfile.TemporaryDirectory() as tmp:
            run = Path(tmp) / ("deep-" * 30)
            run.mkdir()
            with patch.object(flow.subprocess, "Popen") as launch, patch.object(flow, "qmp_command") as command:
                launch.return_value.poll.return_value = None
                launch.return_value.wait.return_value = 0
                guest = flow.Guest(run, run, 1)
                (run / "serial.log").write_bytes(b"ready")
                argv = launch.call_args.args[0]
                address = argv[argv.index("-qmp") + 1]
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
                    listener.bind(str(guest.socket))

                def reap(*, timeout):
                    self.assertTrue(guest.socket.is_socket())
                    return 0

                launch.return_value.wait.side_effect = reap
                self.assertTrue(guest.stop())
                self.assertEqual(launch.call_args.kwargs["cwd"], run)
                self.assertEqual(address, f"unix:{guest.socket},server=on,wait=off")
                self.assertLess(len(flow.os.fsencode(guest.socket)), 104)
                self.assertFalse(guest.socket.parent.exists())
                command.assert_called_once_with(guest.socket, "quit", 5)
                self.assertEqual((run / "serial-boot1.log").read_bytes(), b"ready")

    def test_short_run_keeps_the_relative_socket_and_artifacts_in_the_run(self):
        with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
            run = Path(tmp)
            with patch.object(flow.subprocess, "Popen") as launch, patch.object(flow, "qmp_command"):
                guest = flow.Guest(run, run, 1)
                guest.serial.write_bytes(b"ready")
                argv = launch.call_args.args[0]
                self.assertEqual(argv[argv.index("-qmp") + 1], "unix:qmp.sock,server=on,wait=off")
                self.assertEqual(guest.socket, run / "qmp.sock")
                guest.stop()
                self.assertEqual((run / "serial-boot1.log").read_bytes(), b"ready")

    def test_deep_run_removes_short_socket_directory_when_start_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            run = Path(tmp) / ("deep-" * 30)
            run.mkdir()

            def reject_launch(argv, **kwargs):
                address = argv[argv.index("-qmp") + 1]
                socket_path = Path(address.removeprefix("unix:").split(",")[0])
                self.assertTrue(socket_path.is_absolute())
                self.assertTrue(socket_path.parent.is_dir())
                socket_dir.append(socket_path.parent)
                raise OSError("synthetic launch failure")

            socket_dir = []
            with patch.object(flow.subprocess, "Popen", side_effect=reject_launch):
                with self.assertRaisesRegex(OSError, "synthetic launch failure"):
                    flow.Guest(run, run, 1)
            self.assertFalse(socket_dir[0].exists())
            self.assertTrue(run.is_dir())

    def test_clean_stop_requires_qmp_quit_and_exit_zero(self):
        for outcome in ("clean", "already exited", "quit rejected", "nonzero exit"):
            with self.subTest(outcome=outcome):
                guest = object.__new__(flow.Guest)
                guest.run = Path("fixture")
                guest.serial = guest.run / "serial.log"
                guest.socket = guest.run / "qmp.sock"
                guest._qmp_directory = None
                guest.boot = 1
                guest.process = Mock()
                guest.process.wait.return_value = 1 if outcome == "nonzero exit" else 0
                if outcome == "already exited":
                    guest.process.poll.side_effect = (None, 0)
                    self.assertIsNone(guest.process.poll())
                else:
                    guest.process.poll.return_value = None
                with patch.object(flow, "qmp_command") as command, patch.object(shutil, "copyfile") as copy:
                    if outcome == "quit rejected":
                        command.side_effect = OSError("quit was not acknowledged")
                    self.assertIs(guest.stop(), outcome == "clean")
                copy.assert_called_once_with(guest.serial, guest.run / "serial-boot1.log")
                if outcome == "already exited":
                    command.assert_not_called()
                else:
                    command.assert_called_once_with(guest.socket, "quit", 5)
                self.assertEqual(guest.process.kill.call_count, int(outcome == "quit rejected"))


class GuestBootMediaTests(unittest.TestCase):
    def test_query_reads_the_block_reply_after_capabilities_and_events(self):
        connection = Mock()
        connection.connect.side_effect = [FileNotFoundError, None]
        connection.recv.side_effect = [
            b'{"QMP":{}}\r\n{"return":{}}\r\n',
            b'{"event":"RESET"}\r\n{"return":[{"device":"systemdisk"}]}\r\n',
        ]
        with patch.object(flow.socket, "socket") as make_socket:
            make_socket.return_value.__enter__.return_value = connection
            self.assertEqual(flow.query_block_devices(Path("fixture.qmp")), [{"device": "systemdisk"}])
        self.assertEqual(connection.connect.call_count, 2)
        self.assertEqual([json.loads(invocation.args[0]) for invocation in connection.sendall.call_args_list],
                         [{"execute": "qmp_capabilities"}, {"execute": "query-block"}])
        make_socket.return_value.__exit__.assert_called_once()

    def test_query_refuses_a_failed_block_reply(self):
        connection = Mock()
        connection.recv.return_value = b'{"QMP":{}}\n{"return":{}}\n{"error":{"class":"GenericError"}}\n'
        with patch.object(flow.socket, "socket") as make_socket:
            make_socket.return_value.__enter__.return_value = connection
            with self.assertRaisesRegex(flow.FlowError, "query-block"):
                flow.query_block_devices(Path("fixture.qmp"))

    def test_media_matches_the_system_and_copied_data_images(self):
        system = {
            "device": "systemdisk", "qdev": "/machine/system",
            "inserted": {"file": "/bundle/system.raw", "ro": True, "drv": "raw", "backing_file_depth": 0},
        }
        data = {
            "device": "datadisk", "qdev": "/machine/data",
            "inserted": {"file": "data.raw", "ro": False, "drv": "raw", "backing_file_depth": 0},
        }
        media = [system, data, {"device": "empty-cdrom", "removable": True}]
        guest = object.__new__(flow.Guest)
        guest.run = Path("/run")
        guest.socket = Path("/run/qmp.sock")
        with patch.object(flow, "query_block_devices", return_value=media) as qmp:
            self.assertEqual(guest.boot_media(Path("/bundle")), ["system", "data"])
        qmp.assert_called_once_with(guest.socket)
        bad = [
            [*media, {"device": "modeldisk", "inserted": {"file": "model.raw"}}],
            [system, dict(data, inserted=dict(data["inserted"], file="other.raw"))],
            [dict(system, inserted=dict(system["inserted"], ro=False)), data],
            [dict(system, inserted=dict(system["inserted"], backing_file_depth=1)), data],
            [system, system, data],
            [system, media[2]],
            {"return": media},
        ]
        for observed in bad:
            with self.subTest(observed=observed), patch.object(flow, "query_block_devices", return_value=observed):
                with self.assertRaisesRegex(flow.FlowError, "boot media"):
                    guest.boot_media(Path("/bundle"))


class BothInputsTests(unittest.TestCase):
    def run_pair(self, pointer_result, *, include_home=False, profile_settings=False,
                 home_focus_cycle=False):
        source = "a" * 40
        artifacts = {name: "b" * 64 for name in (*BUNDLE_FILES, "init")}
        criteria = {name: True for name in REQUIRED_CRITERIA}
        keyboard = {"scope": "development_guest", "locale": "ja", "passed": True,
                    "boot_exit_codes": [0, 0],
                    "launch_input": "keyboard", "source": source,
                    "artifacts": artifacts, "criteria": criteria}
        if include_home:
            keyboard["home_search_observed"] = True
            keyboard["home_close_input"] = "escape"
            keyboard["boot_media"] = {
                "initial_boot": ["system", "data"],
                "same_data_reboot": ["system", "data"],
            }
            keyboard["app_inputs"] = {
                app: {"opened": True, "acted": True, "returned": True}
                for app in INPUT_ACCEPTANCE_APPS
            }
        if profile_settings:
            keyboard["profile_settings"] = {
                "language": "ja-JP", "notifications": True, "model": "standard",
                "theme": "dark", "revision": 3, "same_data_reboot": True,
            }
        if home_focus_cycle:
            keyboard.update(home_notification_display=True, home_focus_cycle=True)
        pointer = {**keyboard, "launch_input": "pointer", **pointer_result}
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp)
            with patch.object(flow.Flow, "run", autospec=True, side_effect=[keyboard, pointer]) as run:
                result = flow.run_both_inputs(Path("bundle"), output, "ja", include_home=include_home,
                                              profile_settings=profile_settings,
                                              home_notification_display=home_focus_cycle,
                                              home_focus_cycle=home_focus_cycle)
                self.assertEqual([(c.args[0].output.name, c.args[0].pointer_launch)
                                  for c in run.call_args_list],
                                 [("keyboard", False), ("pointer", True)])
            self.assertTrue((output / "keyboard").is_dir())
            self.assertTrue((output / "pointer").is_dir())
            self.assertEqual(json.loads((output / "result.json").read_text()), result)
        return result

    def test_profile_settings_readback_requires_both_routes(self):
        result = self.run_pair({}, include_home=True, profile_settings=True)
        self.assertTrue(result["passed"])
        self.assertEqual(set(result["profile_settings"]), {"keyboard", "pointer"})
        denied = self.run_pair({"profile_settings": None}, include_home=True, profile_settings=True)
        self.assertFalse(denied["passed"])
        self.assertIn("Profile Settings", denied["routes"]["pointer"]["error"])

    def test_home_focus_cycle_receipt_requires_both_routes(self):
        options = dict(include_home=True, profile_settings=True, home_focus_cycle=True)
        self.assertEqual(self.run_pair({}, **options)["home_focus_cycle"],
                         {"keyboard": True, "pointer": True})
        invalid = self.run_pair({"home_focus_cycle": False}, **options)
        self.assertFalse(invalid["passed"])
        self.assertIn("Focus cycle", invalid["routes"]["pointer"]["error"])

    def test_five_app_runner_writes_a_receipt_accepted_by_the_fixed_bundle_verifier(self):
        result = self.run_pair({}, include_home=True)
        identity = {"source": "a" * 40, "artifacts": {name: "b" * 64 for name in (*BUNDLE_FILES, "init")}}
        require_input_acceptance(result, identity)
        self.assertEqual(set(result["criteria"]), set(INPUT_ACCEPTANCE_APPS))
        self.assertEqual(result["home_close_inputs"], {"keyboard": "escape", "pointer": "escape"})

    def test_five_app_runner_requires_media_on_both_boots_of_each_route(self):
        valid = self.run_pair({}, include_home=True)
        self.assertEqual(set(valid["boot_media"]), {"keyboard", "pointer"})
        invalid = self.run_pair(
            {"boot_media": {"initial_boot": ["system", "data"]}}, include_home=True,
        )
        self.assertFalse(invalid["passed"])
        self.assertIn("boot media", invalid["routes"]["pointer"]["error"])

    def test_five_app_runner_rejects_a_missing_pointer_action(self):
        app_inputs = {app: {"opened": True, "acted": True, "returned": True}
                      for app in INPUT_ACCEPTANCE_APPS}
        app_inputs["settings"]["acted"] = False
        result = self.run_pair({"app_inputs": app_inputs}, include_home=True)
        self.assertFalse(result["passed"])
        self.assertIn("settings", result["routes"]["pointer"]["error"])

    def test_five_app_runner_rejects_an_unobserved_home_close(self):
        result = self.run_pair({"home_close_input": None}, include_home=True)
        self.assertFalse(result["passed"])
        self.assertIn("Home close", result["routes"]["pointer"]["error"])

    def test_five_app_capture_rejects_a_repeated_frame_and_an_early_return(self):
        captures = [
            {"screen": "01-settings.png", "sha256": "a" * 64},
            {"screen": "02-settings-dark.png", "sha256": "a" * 64},
            {"screen": "03-settings-closed.png", "sha256": "b" * 64},
        ]
        observed = flow.app_input_observations(captures)
        self.assertEqual(observed["settings"], {"opened": True, "acted": False, "returned": False})
        captures[1]["sha256"] = "c" * 64
        self.assertEqual(flow.app_input_observations(captures)["settings"],
                         {"opened": True, "acted": True, "returned": True})
        captures[1], captures[2] = captures[2], captures[1]
        self.assertFalse(flow.app_input_observations(captures)["settings"]["returned"])

    def test_pair_passes_only_with_two_successful_routes_on_one_bundle(self):
        result = self.run_pair({})
        self.assertTrue(result["passed"])
        self.assertEqual(result["scope"], "development_guest_input_pair")
        self.assertEqual(set(result["routes"]), {"keyboard", "pointer"})

    def test_pair_rejects_different_artifacts_missing_checks_and_wrong_route(self):
        for bad in ({"artifacts": {}}, {"criteria": {}}, {"launch_input": "keyboard"},
                    {"locale": "en"}, {"scope": "input_acceptance_preflight"}, {"passed": False}):
            with self.subTest(bad=bad):
                self.assertFalse(self.run_pair(bad)["passed"])


class HomeInputTests(unittest.TestCase):
    def test_footer_uses_the_centered_rendered_button_and_refuses_ambiguous_targets(self):
        width, height = 640, 480
        pixel = flow.HOME_FOOTER_BORDER
        frame = bytearray(width * height * 3)

        def rectangle(left, right):
            for y in (184, 196):
                start = ((140 + y) * width + 160 + left) * 3
                frame[start:start + (right - left) * 3] = pixel * (right - left)

        def ppm():
            return b"P6\n640 480\n255\n" + frame

        with self.assertRaisesRegex(flow.FlowError, "exactly one"):
            flow.home_footer_point(ppm())
        rectangle(110, 144)
        self.assertEqual(flow.home_footer_point(ppm()), (127, 190))
        rectangle(180, 216)
        with self.assertRaisesRegex(flow.FlowError, "exactly one"):
            flow.home_footer_point(ppm())

    def test_footer_finds_the_short_home_surface_and_rejects_both_heights(self):
        width = 320
        frame = bytearray(width * 200 * 3)
        border = flow.HOME_FOOTER_BORDER

        def add_button(top):
            for y in (top, top + 12):
                start = (y * width + 104) * 3
                frame[start:start + 30 * 3] = border * 30

        def ppm():
            return b"P6\n320 200\n255\n" + frame

        add_button(160)
        self.assertEqual(flow.home_footer_point(ppm()), (119, 166))
        add_button(184)
        with self.assertRaisesRegex(flow.FlowError, "exactly one"):
            flow.home_footer_point(ppm())

    def test_home_pointer_uses_the_drawn_controls_to_visit_and_leave_search(self):
        guest = Mock(run=Path("fixture"))
        guest.home_footer.side_effect = [(108, 190), (128, 190)]
        guest.settle.side_effect = [b"home", b"search", b"search", b"home", b"desktop"]
        runner = flow.Flow(Path("bundle"), Path("report"), "ja", pointer_launch=True, include_home=True)
        with patch.object(runner, "opened_app", return_value=b"home") as opened:
            runner.exercise_home(guest)
        opened.assert_called_once_with(guest, "home", "home", "Home opened", advance=True,
                                      require_stable=True)
        self.assertEqual(guest.move_pointer.call_args_list, [call(108, 190), call(128, 190)])
        self.assertEqual(guest.click_pointer.call_count, 2)
        self.assertEqual(guest.keys.call_args_list, [call("esc")])
        self.assertTrue(runner.home_search_observed)
        self.assertEqual(runner.home_close_input, "escape")

    def test_home_keyboard_returns_from_search_before_closing_home(self):
        guest = Mock(run=Path("fixture"))
        guest.home_footer.side_effect = [(108, 190), (128, 190)]
        guest.settle.side_effect = [b"search", b"home", b"desktop"]
        runner = flow.Flow(Path("bundle"), Path("report"), "en", include_home=True)
        with patch.object(runner, "opened_app", return_value=b"home"):
            runner.exercise_home(guest)
        self.assertEqual(guest.keys.call_args_list, [call("tab"), call("esc"), call("esc")])
        guest.click_pointer.assert_not_called()
        self.assertTrue(runner.home_search_observed)
        self.assertEqual(runner.home_close_input, "escape")

    def test_suppression_requires_full_home_and_visible_notice_requires_short_home(self):
        canvas = bytes((243, 247, 247))
        ink = bytes((25, 37, 43))
        strip = bytes((28, 36, 46))

        def frame(locale, height, *, title=True, notice=False, clipped=False, with_strip=True):
            pixels = bytearray(canvas * (320 * 200))

            def set_pixel(x, y, rgb):
                start = (y * 320 + x) * 3
                pixels[start:start + 3] = rgb

            if title:
                label = {"en": "Home", "ja": "ホーム"}[locale]
                _, title_pixels = text_pixels(load_glyphs(), label)
                for x, y in title_pixels:
                    set_pixel(8 + x, 7 + y, ink)
            if clipped:
                set_pixel(319, 179, strip)
            if notice:
                if with_strip:
                    for y in range(176, 200):
                        set_pixel(319, y, strip)
                for (top, rgb), rows in zip(flow.HOME_NOTIFICATION_INK, flow.HOME_NOTIFICATION_ROWS[locale]):
                    for y, row in enumerate(rows, top):
                        for x in range(row.bit_length()):
                            if row & (1 << x):
                                set_pixel(4 + x, y, rgb)
            for y in (height - 16, height - 4):
                for x in range(104, 134):
                    set_pixel(x, y, flow.HOME_FOOTER_BORDER)
            return b"P6\n320 200\n255\n" + pixels

        for locale, other in (("en", "ja"), ("ja", "en")):
            with self.subTest(locale=locale):
                full = frame(locale, 200)
                short = frame(locale, 176, notice=True)
                self.assertTrue(flow.home_focus_frame(full, locale, focus_enabled=True))
                self.assertTrue(flow.home_focus_frame(short, locale, focus_enabled=False))
                for wrong in (short, frame(locale, 176), frame(locale, 200, title=False),
                              frame(locale, 200, notice=True), frame(locale, 200, clipped=True),
                              frame(locale, 200, notice=True, with_strip=False), full[:20]):
                    self.assertFalse(flow.home_focus_frame(wrong, locale, focus_enabled=True))
                for wrong in (full, frame(locale, 200, notice=True), frame(locale, 176),
                              frame(locale, 176, title=False, notice=True), frame(other, 176, notice=True)):
                    self.assertFalse(flow.home_focus_frame(wrong, locale, focus_enabled=False))

    def test_profile_settings_focus_compares_the_complete_displayed_label(self):
        self.assertEqual(focus_label_text("ja", True), "ホームの通知を隠す: オン")
        self.assertEqual(focus_label_text("ja", False), "ホームの通知を隠す: オフ")
        for locale in ("en", "ja"):
            for enabled in (False, True):
                with self.subTest(locale=locale, enabled=enabled):
                    pixels = bytearray(bytes((28, 39, 52)) * 320 * 200)
                    header = (4 * 320 + 315) * 3
                    pixels[header:header + 3] = bytes((11, 17, 26))
                    width, rows = focus_label_bitmap(locale, enabled)
                    for y, row in enumerate(rows, 68):
                        for x in range(width):
                            if row & (1 << x):
                                start = (y * 320 + 14 + x) * 3
                                pixels[start:start + 3] = bytes((237, 243, 246))
                    header_ppm = b"P6\n320 200\n255\n"
                    self.assertTrue(has_focus_setting(header_ppm + pixels, locale, enabled))
                    self.assertFalse(has_focus_setting(header_ppm + pixels, locale, not enabled))
                    pixels[header:header + 3] = bytes((28, 39, 52))
                    self.assertFalse(has_focus_setting(header_ppm + pixels, locale, enabled))

    def test_focus_glyph_parser_reads_pid1_initializer_and_fails_closed(self):
        glyphs = _focus_glyphs()
        self.assertEqual(glyphs["F"], (6, 7, (0x3e, 0x20, 0x20, 0x3c, 0x20, 0x20, 0x20, 0, 0)))
        self.assertEqual(glyphs[":"], (6, 7, (0, 0x08, 0x08, 0, 0x08, 0x08, 0, 0, 0)))
        self.assertEqual(glyphs[" "], (6, 7, (0, 0, 0, 0, 0, 0, 0, 0, 0)))
        with self.assertRaisesRegex(ValueError, "missing PID 1 ASCII glyph initializer"):
            _pid1_ascii_glyphs(
                "const GLYPH_COUNT: usize = 1; "
                "static NAGI_FONT_GLYPHS: [[u8; 8]; GLYPH_COUNT] = [];\n"
            )
        with self.assertRaisesRegex(ValueError, "incomplete PID 1 ASCII glyph table"):
            _pid1_ascii_glyphs(
                "const GLYPH_COUNT: usize = 1; "
                "static NAGI_FONT_GLYPHS: [[u8; 8]; GLYPH_COUNT] = [\n];\n"
            )

    def test_profile_focus_matches_independent_fixed_english_and_japanese_frames(self):
        # These fixed rasters are independent of focus_label_bitmap(), which is
        # the recognizer under test. They lock both localized labels and the
        # ASCII cells that PID 1 actually paints in each label.
        fixed_rasters = {
            ("en", False): (
                105,
                (
                    0x3060E00000100000000000001F,
                    0x811100107101C6C01E2238701,
                    0x8111001089622540012244881,
                    0x3C7910000F99225400E220488F,
                    0x8111001009122540102204881,
                    0x8111001089122540103244881,
                    0x810E000071E1C4400F2C38701,
                    0,
                    0,
                ),
            ),
            ("en", True): (
                98,
                (
                    0xE00000100000000000001F,
                    0x69100107101C6C01E2238701,
                    0x991001089622540012244881,
                    0x8910000F99225400E220488F,
                    0x891001009122540102204881,
                    0x891001089122540103244881,
                    0x88E000071E1C4400F2C38701,
                    0,
                    0,
                ),
            ),
            ("ja", False): (
                124,
                (
                    0,
                    0x100020000008000000000000,
                    0x200010203F808388F20401000010,
                    0x3F8FE0000FE2D83E2B8701F008000FE,
                    0x300B00010303D88C294E82480800010,
                    0x100300010383D87E2FCFF248483F854,
                    0x1802C0000283F83A290FC2284C00096,
                    0xC026000038398082B0AC238E400092,
                    0x7030000018268483C88E190BE00018,
                ),
            ),
            ("ja", True): (
                124,
                (
                    0,
                    0x100020000008000000000000,
                    0x200010203F808388F20401000010,
                    0x30FE0000FE2D83E2B8701F008000FE,
                    0x220B00010303D88C294E82480800010,
                    0x200300010383D87E2FCFF248483F854,
                    0x1802C0000283F83A290FC2284C00096,
                    0xC026000038398082B0AC238E400092,
                    0x3830000018268483C88E190BE00018,
                ),
            ),
        }
        for (locale, enabled), (width, rows) in fixed_rasters.items():
            with self.subTest(locale=locale, enabled=enabled):
                pixels = bytearray(bytes((28, 39, 52)) * 320 * 200)
                header = (4 * 320 + 315) * 3
                pixels[header:header + 3] = bytes((11, 17, 26))
                for y, row in enumerate(rows, 68):
                    for x in range(width):
                        if row & (1 << x):
                            start = (y * 320 + 14 + x) * 3
                            pixels[start:start + 3] = bytes((237, 243, 246))
                fixed_frame = b"P6\n320 200\n255\n" + pixels
                self.assertTrue(has_focus_setting(fixed_frame, locale, enabled))
                self.assertFalse(has_focus_setting(fixed_frame, locale, not enabled))

    def test_focus_witness_uses_a_private_serial_window(self):
        from notification_snapshot_receipt import FOCUS_PAINT_MARKER, read_focus_paint, redact_focus_paint

        good = b"1" * 64
        other = b"2" * 64
        marker = FOCUS_PAINT_MARKER
        before = marker + other + b"\n"
        with tempfile.TemporaryDirectory() as directory:
            serial = Path(directory) / "serial.log"
            for content, expected in (
                (b"ready\n", None),
                (marker + good + b"\n", good.decode("ascii")),
                (marker + good + b"\n" + marker + good + b"\n", good.decode("ascii")),
            ):
                serial.write_bytes(before + content)
                self.assertEqual(read_focus_paint(serial, len(before)), expected)
            for bad in (
                marker + good + b"\n" + marker + other + b"\n",
                marker + good[:8],
            ):
                serial.write_bytes(before + bad)
                with self.assertRaises(DataError):
                    read_focus_paint(serial, len(before))
            serial.write_bytes(b"boot\r\n" + before + b"existing status\n" + marker + good[:8])
            self.assertEqual(redact_focus_paint(serial.read_bytes()), b"boot\r\nexisting status\n")

    def test_focus_cycle_requires_the_positive_notification_control(self):
        with self.assertRaisesRegex(ValueError, "requires Home notification display"):
            flow.Flow(Path("bundle"), Path("report"), "en", include_home=True,
                      profile_settings=True, home_focus_cycle=True)

    def test_focus_cycle_reopens_home_on_both_input_routes(self):
        for pointer in (False, True):
            with self.subTest(pointer=pointer):
                guest = Mock(run=Path("fixture"))
                guest.serial.stat.return_value.st_size = 10
                runner = flow.Flow(Path("bundle"), Path("report"), "en", pointer_launch=pointer,
                                   include_home=True, profile_settings=True,
                                   home_notification_display=True, home_focus_cycle=True)
                runner.focus_notice = "1" * 64
                with patch.object(flow, "read_focus_paint", side_effect=[None, runner.focus_notice]) as read, \
                     patch.object(runner, "open_app") as open_app, \
                     patch.object(runner, "shot") as shot, \
                     patch.object(runner, "open_profile_settings") as open_profile, \
                     patch.object(runner, "click_after_stable_frame") as click:
                    runner.exercise_home_focus_cycle(guest)
                self.assertEqual(open_app.call_args_list, [
                    call(guest, "settings"), call(guest, "home", advance=True),
                    call(guest, "settings"), call(guest, "home", advance=True),
                ])
                self.assertEqual(read.call_args_list, [call(guest.serial, 10)] * 2)
                self.assertEqual(open_profile.call_count, 2)
                self.assertEqual([inv.args[1] for inv in shot.call_args_list], [
                    "focus-settings-before-on", "focus-settings-on",
                    "focus-settings-back-on", "focus-home-suppressed", "focus-home-closed-on",
                    "focus-settings-before-off", "focus-settings-off",
                    "focus-settings-back-off", "focus-home-restored", "focus-home-closed-off",
                ])
                if pointer:
                    self.assertEqual(click.call_args_list, [call(guest, (12, 66)), call(guest, (12, 86))] * 2)
                    self.assertEqual(guest.keys.call_args_list, [call("esc")] * 4)
                else:
                    self.assertEqual(guest.keys.call_args_list, [
                        call("up"), call("down", "down", "ret"), call("down", "ret"),
                        call("esc"), call("esc"),
                    ] * 2)

    def test_focus_cycle_rejects_a_commit_while_suppressed_or_a_different_notice(self):
        initial = "1" * 64
        for observed, phase in (([initial], "on"), ([None, "2" * 64], "off"), ([None, None], "off")):
            with self.subTest(phase=phase, observed=observed):
                runner = flow.Flow(Path("bundle"), Path("report"), "en", pointer_launch=True,
                                   include_home=True, profile_settings=True,
                                   home_notification_display=True, home_focus_cycle=True)
                runner.focus_notice = initial
                guest = Mock(run=Path("fixture"))
                guest.serial.stat.return_value.st_size = 10
                with patch.object(flow, "read_focus_paint", side_effect=observed), \
                     patch.object(runner, "open_app"), patch.object(runner, "shot"), \
                     patch.object(runner, "open_profile_settings"), \
                     patch.object(runner, "click_after_stable_frame"):
                    with self.assertRaisesRegex(flow.FlowError, f"differs during {phase}"):
                        runner.exercise_home_focus_cycle(guest)

    def test_notification_witness_must_be_the_recognized_stable_frame(self):
        def notification_frame(locale):
            width, height = 320, 200
            pixels = bytearray(width * height * 3)

            def pixel(x, y, color):
                start = (y * width + x) * 3
                pixels[start:start + 3] = color

            for y in range(176, 200):
                pixel(319, y, bytes((28, 36, 46)))
            for (top, ink), rows in zip(flow.HOME_NOTIFICATION_INK, flow.HOME_NOTIFICATION_ROWS[locale]):
                for y, row in enumerate(rows, top):
                    for x in range(4, 316):
                        if row & (1 << (x - 4)):
                            pixel(x, y, ink)
            return b"P6\n320 200\n255\n" + pixels

        for locale in ("en", "ja"):
            correct = notification_frame(locale)
            wrong = notification_frame("ja" if locale == "en" else "en")
            for pointer in (False, True):
                for stable in (correct, wrong):
                    with self.subTest(locale=locale, pointer=pointer, expected=stable == correct), \
                         tempfile.TemporaryDirectory() as directory:
                        output = Path(directory)
                        guest = Mock(run=output, last=b"desktop")
                        guest.wait_for_home_notification.return_value = None
                        runner = flow.Flow(Path("bundle"), output, locale, include_home=True,
                                           pointer_launch=pointer, profile_settings=True,
                                           home_notification_display=True)

                        def settle(path, **options):
                            if path.suffix == ".png":
                                guest.last = b"home PNG"
                                return guest.last
                            frames = iter((correct, *([stable] * 25)))

                            def screen(frame_path):
                                frame = next(frames)
                                frame_path.write_bytes(frame)
                                return frame

                            guest.screen = screen
                            with patch.object(flow.time, "sleep"), \
                                 patch.object(flow.time, "monotonic", side_effect=range(25)):
                                return flow.Guest.settle(guest, path, **options)

                        guest.settle.side_effect = settle
                        evidence = output / "02-home-notification.ppm"
                        with patch.object(runner, "open_app"):
                            if stable != correct:
                                with self.assertRaisesRegex(flow.FlowError, "screen did not settle"):
                                    runner.opened_app(guest, "home", "home", "Home opened")
                                self.assertFalse(evidence.exists())
                                self.assertEqual(len(runner.steps), 1)
                            else:
                                self.assertEqual(runner.opened_app(guest, "home", "home", "Home opened"),
                                                 b"home PNG")
                                self.assertEqual(evidence.read_bytes(), stable)
                                self.assertEqual(runner.steps[-1]["sha256"],
                                                 flow.hashlib.sha256(stable).hexdigest())
                        self.assertEqual(guest.last, b"home PNG")
                        self.assertFalse((output / "evidence-frame.ppm").exists())

    def test_notification_mode_does_not_change_other_application_screens(self):
        guest = Mock()
        guest.settle.return_value = b"notes PNG"
        runner = flow.Flow(Path("bundle"), Path("report"), "ja", include_home=True,
                           profile_settings=True, home_notification_display=True)
        with patch.object(runner, "open_app"):
            self.assertEqual(runner.opened_app(guest, "notes", "notes", "Notes opened"), b"notes PNG")
        guest.settle.assert_called_once_with(Path("report/01-notes.png"), require_stable=True)

    def test_selected_search_result_requires_a_complete_and_unambiguous_focus_outline(self):
        width = 320
        pixels = bytearray(width * 200 * 3)

        def outline(top, height):
            ink = bytes((0, 116, 108))
            for y in range(top, top + height):
                for x in range(8, 312):
                    if y in (top, top + height - 1) or x in (8, 311):
                        offset = (y * width + x) * 3
                        pixels[offset:offset + 3] = ink

        def frame():
            return b"P6\n320 200\n255\n" + pixels

        outline(20, 18)
        with self.assertRaisesRegex(flow.FlowError, "exactly one selected"):
            flow.selected_search_result_point(frame())
        outline(70, 25)
        self.assertEqual(flow.selected_search_result_point(frame()), (160, 82))
        outline(106, 25)
        with self.assertRaisesRegex(flow.FlowError, "exactly one selected"):
            flow.selected_search_result_point(frame())

    def test_registry_launch_requires_the_same_notes_screen_for_each_route(self):
        for pointer in (False, True):
            with self.subTest(pointer=pointer):
                guest = Mock(run=Path("fixture"))
                guest.home_footer.return_value = (120, 190)
                runner = flow.Flow(Path("bundle"), Path("report"), "ja", pointer_launch=pointer,
                                   include_home=True, home_registry_open=True)
                with patch.object(runner, "opened_app") as opened, patch.object(runner, "shot"), \
                     patch.object(runner, "click_after_stable_frame") as click, \
                     patch.object(flow, "selected_search_result_point", return_value=(160, 82)), \
                     patch.object(runner, "notes_reference_frame", side_effect=[b"notes", b"files"]):
                    runner.open_notes_from_registry(guest, b"notes")
                    guest.type.assert_called_once_with("notes")
                    opened.assert_called_once_with(guest, "home", "registry-home",
                                                   "Home opened for registry search", advance=True)
                    if pointer:
                        self.assertEqual(click.call_args_list, [call(guest, (120, 190)),
                                                                call(guest, (160, 82))])
                        self.assertEqual(guest.keys.call_args_list, [call("down")])
                    else:
                        click.assert_not_called()
                        self.assertEqual(guest.keys.call_args_list, [call("tab"), call("down"), call("ret")])
                    with self.assertRaisesRegex(flow.FlowError, "did not open the Notes screen"):
                        runner.open_notes_from_registry(guest, b"notes")

    def test_home_mode_preflights_before_starting_a_guest(self):
        with tempfile.TemporaryDirectory() as output:
            runner = flow.Flow(Path("bundle"), Path(output), "ja", include_home=True)
            with patch.object(flow, "input_acceptance_preflight",
                              side_effect=ValueError("missing Home package")) as preflight, \
                 patch.object(flow, "Guest") as guest:
                result = runner.run()
            preflight.assert_called_once()
            guest.assert_not_called()
            self.assertFalse(result["passed"])
            self.assertIn("missing Home package", result["error"])

    def test_ordinary_home_flow_rejects_a_focus_witness_before_guest_start(self):
        from build_main_image import newc
        from notification_snapshot_receipt import FOCUS_PAINT_MARKER

        with tempfile.TemporaryDirectory() as directory:
            bundle = Path(directory)
            source = "a" * 40
            build = {"source": source, "home_notification_display": True,
                     "home_focus_witness": True,
                     "init": flow.hashlib.sha256(FOCUS_PAINT_MARKER).hexdigest()}
            for name in BUNDLE_FILES:
                content = (newc([("init", 0o100755, FOCUS_PAINT_MARKER)], {})
                           if name == "initramfs.cpio" else name.encode())
                (bundle / name).write_bytes(content)
                build[name] = flow.hashlib.sha256(content).hexdigest()
            (bundle / "build.json").write_text(json.dumps(build))
            runner = flow.Flow(bundle, bundle / "result", "ja", include_home=True,
                               source=source, profile_settings=True)
            with patch("main_image_evidence.system_app_packages",
                       return_value={f"{app}.xapp" for app in INPUT_ACCEPTANCE_APPS}), \
                 patch.object(flow, "Guest") as guest, \
                 patch.object(runner, "first_boot", side_effect=flow.FlowError("unexpected guest")):
                result = runner.run()
            guest.assert_not_called()
            self.assertFalse(result["passed"])
            self.assertIn("enabled together", result["error"])
            self.assertFalse((runner.output / "serial-boot1.log").exists())

    def test_failed_ordinary_flow_still_redacts_exported_focus_markers(self):
        from notification_snapshot_receipt import FOCUS_PAINT_MARKER

        with tempfile.TemporaryDirectory() as directory:
            bundle = Path(directory)
            source = "a" * 40
            template = b"synthetic Data"
            (bundle / "data-template.raw").write_bytes(template)
            identity = {"source": source, "artifacts": {
                "data-template.raw": flow.hashlib.sha256(template).hexdigest(),
            }}
            runner = flow.Flow(bundle, bundle / "result", "ja", source=source)
            logs = b"boot\r\n" + FOCUS_PAINT_MARKER + b"a" * 64 + b"\nordinary receipt\n"

            def stop():
                (runner.output / "run" / "serial-boot1.log").write_bytes(logs)

            with patch.object(flow, "evidence", return_value=identity), \
                 patch.object(flow, "Guest") as guest, \
                 patch.object(runner, "first_boot", side_effect=flow.FlowError("synthetic failure")):
                guest.return_value.stop.side_effect = stop
                guest.return_value.process.returncode = 0
                result = runner.run()
            self.assertFalse(result["passed"])
            self.assertEqual(result["error"], "synthetic failure")
            self.assertEqual((runner.output / "serial-boot1.log").read_bytes(),
                             b"boot\r\nordinary receipt\n")
            self.assertFalse((runner.output / "run" / "serial-boot1.log").exists())

    def test_focus_flow_rejects_in_place_data_uuid_change_since_before_boot(self):
        from notification_snapshot_receipt import EXT4_MAGIC_OFFSET, EXT4_SUPERBLOCK_OFFSET, EXT4_UUID_OFFSET

        with tempfile.TemporaryDirectory() as directory:
            bundle = Path(directory)
            source = "a" * 40
            uuid_at = EXT4_SUPERBLOCK_OFFSET + EXT4_UUID_OFFSET
            magic_at = EXT4_SUPERBLOCK_OFFSET + EXT4_MAGIC_OFFSET
            template = bytearray(uuid_at + 16)
            template[uuid_at:] = b"a" * 16
            template[magic_at:magic_at + 2] = b"\x53\xef"
            (bundle / "data-template.raw").write_bytes(template)
            (bundle / "build.json").write_text('{"home_notification_display": true}')
            identity = {"source": source, "artifacts": {
                "data-template.raw": flow.hashlib.sha256(template).hexdigest(),
            }}
            runner = flow.Flow(bundle, bundle / "result", "ja", source=source, include_home=True,
                               profile_settings=True, home_notification_display=True, home_focus_cycle=True)
            runner.focus_notice = "a" * 64

            def change_uuid():
                with (runner.output / "run" / "data.raw").open("r+b") as stream:
                    stream.seek(uuid_at)
                    stream.write(b"b" * 16)

            with patch.object(flow, "input_acceptance_preflight", return_value=identity), \
                 patch.object(flow, "Guest") as guest, patch.object(runner, "first_boot"), \
                 patch.object(runner, "second_boot", side_effect=flow.FlowError("unexpected second boot")), \
                 patch.object(flow, "read_profile_settings") as readback, \
                 patch.object(flow, "require_focus_notices") as observe:
                guest.return_value.process.returncode = 0
                guest.return_value.stop.side_effect = change_uuid
                result = runner.run()
            self.assertFalse(result["passed"])
            self.assertIn("notification Data image identity changed", result["error"])
            guest.assert_called_once()
            readback.assert_not_called()
            observe.assert_not_called()


class SettingsInputEvidenceTests(unittest.TestCase):
    # Inner records emitted by the product Settings codec, in S4 envelopes.
    LEGACY = bytes.fromhex(
        "4e4147534e50303101000000000000004c00000000000000"
        "4e4147492d53455454494e475300000101000000000000002c000000bdebe2c2"
    ) + b'{"locale":"ja-JP","schema":1,"theme":"dark"}'
    CHOICES = bytes.fromhex(
        "4e4147534e50303103000000000000008700000000000000"
        "4e4147492d53455454494e47530000010300000000000000670000002de952fc"
    ) + b'{"locale":"ja-JP","model_preference":"standard","notifications_enabled":true,"schema":1,"theme":"dark"}'

    FOCUS_ENVELOPES = {
        "true": bytes.fromhex(
            "4e4147534e5030310300000000000000a100000000000000"
            "4e4147492d53455454494e475300000103000000000000008100000088c4d632"
        ),
        "false": bytes.fromhex(
            "4e4147534e5030310300000000000000a200000000000000"
            "4e4147492d53455454494e4753000001030000000000000082000000ccc2f098"
        ),
        "1": bytes.fromhex(
            "4e4147534e50303103000000000000009e00000000000000"
            "4e4147492d53455454494e475300000103000000000000007e000000ed915745"
        ),
        "null": bytes.fromhex(
            "4e4147534e5030310300000000000000a100000000000000"
            "4e4147492d53455454494e475300000103000000000000008100000068da6971"
        ),
    }

    def focus_record(self, value):
        return self.FOCUS_ENVELOPES[value] + (
            b'{"locale":"ja-JP","model_preference":"standard","notification_focus":'
            + value.encode()
            + b',"notifications_enabled":true,"schema":1,"theme":"dark"}'
        )

    def settings_fixture(self, tree):
        profile = tree / "profile-settings-v1" / "profile_apps"
        objects = profile / "objects"
        objects.mkdir(parents=True)
        (profile / "app-root.v2").write_text(
            "NAGI-SETTINGS-APP-ROOT-2\n0000000000000001\nprofile_apps\nprincipal_apps\n"
            "org.nagi.settings\n0000fffa\n0000fffa\n0000000000000007\n"
            "0000000000000001\n" + "0" * 64 + "\n"
        )
        (profile / "reservation.v1").write_bytes(
            b"NAGI-SETTINGS-PROFILE-1\n0000000000000001\nprofile_apps\nprincipal_apps\n"
            b"0000000000000007\n"
        )
        return objects / "snapshot-0000000000000007"

    def test_settings_readback_follows_owner_binding_and_checks_the_persisted_values(self):
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory)
            snapshot = self.settings_fixture(tree)
            snapshot.write_bytes(self.CHOICES)
            snapshot.with_name("snapshot-0000000000000008").write_bytes(self.LEGACY)
            self.assertEqual(
                profile_settings_from_tree(tree).choices, ProfileSettings(3, "ja-JP", True, "standard", "dark")
            )
            snapshot.write_bytes(self.LEGACY)
            self.assertEqual(
                profile_settings_from_tree(tree).choices, ProfileSettings(1, "ja-JP", False, "automatic", "dark")
            )

    def test_settings_focus_readback_defaults_legacy_off_and_requires_bool(self):
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory)
            snapshot = self.settings_fixture(tree)
            for record, expected in ((self.CHOICES, False), (self.focus_record("false"), False),
                                     (self.focus_record("true"), True)):
                snapshot.write_bytes(record)
                choices = profile_settings_from_tree(tree).choices
                self.assertIs(choices.notification_focus, expected)
                self.assertTrue(choices.notifications)
            for value in ("1", "null"):
                with self.subTest(value=value):
                    snapshot.write_bytes(self.focus_record(value))
                    with self.assertRaisesRegex(DataError, "invalid Settings choice values"):
                        profile_settings_from_tree(tree)

    def test_profile_back_receipt_requires_focus_to_remain_off(self):
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory)
            snapshot = self.settings_fixture(tree)
            snapshot.write_bytes(self.focus_record("false"))
            off = profile_settings_from_tree(tree)
            snapshot.write_bytes(self.focus_record("true"))
            on = profile_settings_from_tree(tree)
            with self.assertRaisesRegex(flow.FlowError, "Settings across reboot"):
                flow.profile_settings_receipt(off, on, "ja")
            with self.assertRaisesRegex(flow.FlowError, "Notification Focus to remain off"):
                flow.profile_settings_receipt(on, on, "ja")
            self.assertTrue(flow.profile_settings_receipt(off, off, "ja")["same_data_reboot"])

    def test_same_values_and_revision_do_not_accept_a_different_settings_reservation(self):
        for changed_binding in ("profile", "object"):
            with self.subTest(changed_binding=changed_binding), tempfile.TemporaryDirectory() as directory:
                tree = Path(directory)
                original = self.settings_fixture(tree)
                original.write_bytes(self.CHOICES)
                saved = profile_settings_from_tree(tree)
                self.assertEqual(flow.profile_settings_receipt(saved, saved, "ja"), {
                    "language": "ja-JP", "notifications": True, "model": "standard",
                    "theme": "dark", "revision": 3, "same_data_reboot": True,
                })
                profile = original.parent.parent
                marker = profile / "app-root.v2"
                reservation = profile / "reservation.v1"
                if changed_binding == "object":
                    original.rename(original.with_name("snapshot-0000000000000008"))
                    for record in (marker, reservation):
                        record.write_bytes(record.read_bytes().replace(b"0000000000000007", b"0000000000000008"))
                else:
                    for record in (marker, reservation):
                        record.write_bytes(record.read_bytes().replace(b"profile_apps", b"profile_later"))
                    profile.rename(profile.with_name("profile_later"))
                reopened = profile_settings_from_tree(tree)
                self.assertEqual(saved.choices, reopened.choices)
                with self.assertRaisesRegex(flow.FlowError, "owner binding changed"):
                    flow.profile_settings_receipt(saved, reopened, "ja")

    def settings_data_result(
        self, *, stopped_readback=None, final_readback=None, uuid=b"1" * 16,
        mismatched_boot=None, focus_cycle=False, failed_boot=None,
    ):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            template = root / "data-template.raw"
            superblock = bytearray(0x78)
            superblock[0x38:0x3a] = b"\x53\xef"
            superblock[0x68:] = uuid
            template.write_bytes(bytes(1024) + superblock + bytes(64 * 1024))
            source = "a" * 40
            pins = dict.fromkeys((*BUNDLE_FILES, "init"), "b" * 64)
            pins["data-template.raw"] = flow.hashlib.sha256(template.read_bytes()).hexdigest()
            identity = {"source": source, "artifacts": pins}
            if focus_cycle:
                (root / "build.json").write_text('{"home_notification_display": true}')
            report = flow.Flow(
                root, root / "result", "ja", source=source, profile_settings=True,
                include_home=focus_cycle, home_notification_display=focus_cycle,
                home_focus_cycle=focus_cycle,
            )
            report.home_search_observed = focus_cycle
            report.focus_notice = "a" * 64 if focus_cycle else None
            if focus_cycle:
                for opening, action, closing in flow.APP_INPUT_CAPTURES.values():
                    for screen, digest_byte in zip((opening, action, closing), "abc"):
                        report.steps.append({"screen": f"01-{screen}.png", "sha256": digest_byte * 64})
            # The pinned development image runs a release-profile PID 1.
            expected_binding = (
                b"nagi-notes-app-root-selected-release-data-v1\0"
                b"\x24\0\0\0\0\0\0\0"
                b"31313131-3131-3131-3131-313131313131"
            )
            digest = flow.hashlib.sha256(expected_binding).hexdigest().encode("ascii")
            choices = ProfileSettings(3, "ja-JP", True, "standard", "dark")
            persisted = {"notes": True, "calendar": True, "files": True}

            def read_settings(data):
                if stopped_readback:
                    stopped_readback(data)
                observed = b"0" * 64 if guest.call_count == mismatched_boot else digest
                return SettingsReadback(choices, (b"fixture owner binding", b"1", b"2", b"3", observed))

            def read_saved_text(data):
                if final_readback:
                    final_readback(data)
                return persisted

            with patch.object(flow, "evidence", return_value=identity), \
                 patch.object(flow, "input_acceptance_preflight", return_value=identity), \
                 patch.object(flow, "Guest") as guest, patch.object(report, "first_boot"), \
                 patch.object(report, "second_boot", return_value=persisted), \
                 patch.object(flow, "read_profile_settings", side_effect=read_settings), \
                 patch.object(flow, "require_focus_notices") as observe, \
                 patch.object(flow, "saved_text", side_effect=read_saved_text):
                guest.return_value.boot_media.return_value = ["system", "data"]
                guest.return_value.stop.side_effect = lambda: setattr(
                    guest.return_value.process, "returncode", 29 if guest.call_count == failed_boot else 0,
                )
                result = report.run()
            if focus_cycle and mismatched_boot != 1 and failed_boot != 1:
                observe.assert_called_once()
                self.assertEqual(observe.call_args.args[1], {(b"1", b"2", b"3"): "a" * 64})
            if focus_cycle and (mismatched_boot == 1 or failed_boot == 1):
                observe.assert_not_called()
            return result, guest.call_count

    def test_profile_result_rejects_data_replaced_during_the_last_readback(self):
        def replace_after_read(data):
            replacement = data.with_name("replacement.raw")
            replacement.write_bytes(data.read_bytes())
            replacement.replace(data)

        result, boots = self.settings_data_result(final_readback=replace_after_read)
        self.assertEqual(boots, 2)
        self.assertFalse(result["passed"])
        self.assertIn("original Data copy was replaced", result["error"])
        self.assertNotIn("profile_settings", result)

    def test_profile_result_keeps_the_pinned_data_uuid(self):
        result, boots = self.settings_data_result()
        self.assertEqual(boots, 2)
        self.assertTrue(result["passed"], result.get("error"))
        self.assertTrue(result["profile_settings"]["same_data_reboot"])

    def test_profile_result_rejects_owner_data_binding_mismatch_on_either_boot(self):
        for focus_cycle in (False, True):
            for boot in (1, 2):
                with self.subTest(boot=boot, focus_cycle=focus_cycle):
                    result, boots = self.settings_data_result(mismatched_boot=boot, focus_cycle=focus_cycle)
                    self.assertEqual(boots, boot)
                    self.assertFalse(result["passed"])
                    self.assertIn("Settings owner binding does not match the selected Data", result["error"])
                    self.assertNotIn("profile_settings", result)
                    self.assertNotIn("home_focus_cycle", result)

    def test_profile_result_checks_clean_exit_before_stopped_readback(self):
        for focus_cycle in (False, True):
            for boot in (1, 2):
                with self.subTest(boot=boot, focus_cycle=focus_cycle):
                    readback = Mock()
                    result, boots = self.settings_data_result(
                        stopped_readback=readback, focus_cycle=focus_cycle, failed_boot=boot,
                    )
                    self.assertEqual(boots, boot)
                    self.assertEqual(readback.call_count, boot - 1)
                    self.assertFalse(result["passed"])
                    self.assertEqual(result["boot_exit_codes"], [0] * (boot - 1) + [29])
                    self.assertIn(f"QEMU boot {boot} exited unsuccessfully", result["error"])
                    self.assertNotIn("profile_settings", result)
                    self.assertNotIn("home_focus_cycle", result)

    def test_focus_cycle_keeps_the_pinned_settings_owner(self):
        result, boots = self.settings_data_result(focus_cycle=True)
        self.assertEqual(boots, 2)
        self.assertTrue(result["passed"], result.get("error"))
        self.assertTrue(result["profile_settings"]["same_data_reboot"])
        self.assertTrue(result["home_focus_cycle"])

    def test_profile_result_rejects_an_invalid_initial_data_uuid_before_boot(self):
        result, boots = self.settings_data_result(uuid=bytes(16))
        self.assertEqual(boots, 0)
        self.assertFalse(result["passed"])
        self.assertIn("valid ext4 identity", result["error"])
        self.assertNotIn("profile_settings", result)

    def test_profile_result_rejects_an_in_place_data_uuid_change(self):
        def change_uuid(data):
            with data.open("r+b") as stream:
                stream.seek(1024 + 0x68)
                stream.write(b"2" * 16)

        for phase, expected_boots in (("stopped_readback", 1), ("final_readback", 2)):
            with self.subTest(phase=phase):
                result, boots = self.settings_data_result(**{phase: change_uuid})
                self.assertEqual(boots, expected_boots)
                self.assertFalse(result["passed"])
                self.assertIn("Settings Data filesystem UUID changed", result["error"])
                self.assertNotIn("profile_settings", result)

    def test_settings_readback_requires_the_separate_object_reservation(self):
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory)
            snapshot = self.settings_fixture(tree)
            snapshot.write_bytes(self.CHOICES)
            reservation = snapshot.parent.parent / "reservation.v1"
            expected = (
                b"NAGI-SETTINGS-PROFILE-1\n0000000000000001\nprofile_apps\nprincipal_apps\n"
                b"0000000000000007\n"
            )
            reservation.write_bytes(expected)
            self.assertEqual(profile_settings_from_tree(tree).choices.revision, 3)
            for original, replacement in (
                (b"NAGI-SETTINGS-PROFILE-1", b"NAGI-CALENDAR-PROFILE-1"),
                (b"0000000000000001", b"0000000000000002"),
                (b"profile_apps", b"profile_later"),
                (b"principal_apps", b"principal_other"),
                (b"0000000000000007", b"0000000000000008"),
            ):
                with self.subTest(field=original):
                    reservation.write_bytes(expected.replace(original, replacement))
                    with self.assertRaisesRegex(DataError, "Settings object reservation"):
                        profile_settings_from_tree(tree)
            reservation.unlink()
            with self.assertRaisesRegex(DataError, "Settings object reservation"):
                profile_settings_from_tree(tree)

    def test_settings_readback_rejects_noncanonical_owner_reservations(self):
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory)
            snapshot = self.settings_fixture(tree)
            snapshot.write_bytes(self.CHOICES)
            marker = snapshot.parent.parent / "app-root.v2"
            original = marker.read_bytes().replace(b"principal_apps", b"principal.apps:dev")
            marker.write_bytes(original)
            reservation = marker.with_name("reservation.v1")
            reservation.write_bytes(reservation.read_bytes().replace(b"principal_apps", b"principal.apps:dev"))
            self.assertEqual(profile_settings_from_tree(tree).choices.model, "standard")
            for field, value in (
                (1, b"0" * 16),
                (1, b"000000000000000Z"),
                (3, b"invalid principal"),
                (3, b"p" * 129),
                (5, b"0000fffb"),
                (6, b"0000fffb"),
                (8, b"0" * 16),
                (9, b"Z" * 64),
            ):
                with self.subTest(field=field, value=value):
                    fields = original.split(b"\n")
                    fields[field] = value
                    marker.write_bytes(b"\n".join(fields))
                    with self.assertRaisesRegex(DataError, "invalid Settings owner binding"):
                        profile_settings_from_tree(tree)

            for record in (original.rstrip(b"\n"), original.replace(b"\n", b"\r\n")):
                with self.subTest(record=record):
                    marker.write_bytes(record)
                    with self.assertRaisesRegex(DataError, "invalid Settings owner binding"):
                        profile_settings_from_tree(tree)

    @unittest.skipUnless(
        all(shutil.which(tool) for tool in ("mke2fs", "e2fsck", "debugfs")),
        "ext4 host tools are required",
    )
    def test_settings_owner_reservation_matches_the_app_root_inode_on_disk(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            tree = root / "tree"
            snapshot = self.settings_fixture(tree)
            snapshot.write_bytes(self.CHOICES)
            marker = snapshot.parent.parent / "app-root.v2"
            record = marker.read_bytes().split(b"\n")
            marker.unlink()
            (marker.parent / "app-root").mkdir()
            image = root / "data.raw"
            subprocess.run(
                ["mke2fs", "-q", "-F", "-t", "ext4", "-d", str(tree), str(image), "8M"],
                check=True, capture_output=True,
            )
            guest_profile = "/profile-settings-v1/profile_apps"

            def debugfs(command, *, write=False):
                flags = ["-w"] if write else []
                return subprocess.run(
                    ["debugfs", *flags, "-R", command, str(image)],
                    check=True, capture_output=True, text=True,
                ).stdout

            app_root = f"{guest_profile}/app-root"
            attributes = {"mode": "040700", "uid": "65530", "gid": "65530"}
            for name, value in attributes.items():
                debugfs(f"set_inode_field {app_root} {name} {value}", write=True)
            listing = debugfs(f"stat {app_root}")
            inode = int(re.search(r"^Inode: (\d+) ", listing).group(1))

            marker_in_image = f"{guest_profile}/app-root.v2"
            reservation_in_image = f"{guest_profile}/reservation.v1"

            def make_private(path):
                debugfs(f"set_inode_field {path} uid 0", write=True)
                debugfs(f"set_inode_field {path} mode 0100600", write=True)

            def reserve_app_root(bound_inode):
                record[8] = f"{bound_inode:016x}".encode()
                marker.write_bytes(b"\n".join(record))
                debugfs(f"write {marker} {marker_in_image}", write=True)
                make_private(marker_in_image)

            make_private(reservation_in_image)
            reserve_app_root(inode)
            choices = flow.read_profile_settings(image).choices
            self.assertEqual(choices, ProfileSettings(3, "ja-JP", True, "standard", "dark"))
            for name, value in (("mode", "040755"), ("uid", "0"), ("gid", "0")):
                with self.subTest(field=name):
                    debugfs(f"set_inode_field {app_root} {name} {value}", write=True)
                    try:
                        with self.assertRaisesRegex(DataError, "Settings owner app-root permissions"):
                            flow.read_profile_settings(image)
                    finally:
                        debugfs(f"set_inode_field {app_root} {name} {attributes[name]}", write=True)

            for path in (marker_in_image, reservation_in_image):
                with self.subTest(path=path, field="owner permission mask"):
                    debugfs(f"set_inode_field {path} mode 0104600", write=True)
                    try:
                        self.assertEqual(flow.read_profile_settings(image).choices, choices)
                    finally:
                        make_private(path)
                for field, changed in (("mode", "0100644"), ("uid", "65530")):
                    with self.subTest(path=path, field=field):
                        debugfs(f"set_inode_field {path} {field} {changed}", write=True)
                        try:
                            with self.assertRaisesRegex(DataError, "Settings reservation file metadata"):
                                flow.read_profile_settings(image)
                        finally:
                            make_private(path)
                with self.subTest(path=path, field="links"):
                    alias = f"{path}.alias"
                    debugfs(f"ln {path} {alias}", write=True)
                    debugfs(f"set_inode_field {path} links_count 2", write=True)
                    try:
                        with self.assertRaisesRegex(DataError, "Settings reservation file metadata"):
                            flow.read_profile_settings(image)
                    finally:
                        debugfs(f"rm {alias}", write=True)
                        debugfs(f"set_inode_field {path} links_count 1", write=True)

            debugfs(f"rm {marker_in_image}", write=True)
            reserve_app_root(inode + 1)
            with self.assertRaisesRegex(DataError, "Settings owner app-root inode"):
                flow.read_profile_settings(image)
            debugfs(f"rm {marker_in_image}", write=True)
            reserve_app_root(inode)
            debugfs(f"rmdir {app_root}", write=True)
            with self.assertRaisesRegex(DataError, "Settings owner app-root inode"):
                flow.read_profile_settings(image)

    def test_settings_readback_rejects_mismatched_revisions_corruption_and_missing_owner_object(self):
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory)
            snapshot = self.settings_fixture(tree)
            mismatched = self.CHOICES[:8] + (2).to_bytes(8, "little") + self.CHOICES[16:]
            snapshot.write_bytes(mismatched)
            with self.assertRaisesRegex(DataError, "envelope"):
                profile_settings_from_tree(tree)
            snapshot.write_bytes(self.CHOICES.replace(b"standard", b"automati"))
            with self.assertRaisesRegex(DataError, "checksum"):
                profile_settings_from_tree(tree)
            snapshot.rename(snapshot.with_name("snapshot-0000000000000008"))
            with self.assertRaisesRegex(DataError, "snapshot missing"):
                profile_settings_from_tree(tree)

    def test_settings_dark_requires_both_the_dark_canvas_and_selected_row(self):
        width, height = 320, 200
        frame = bytearray(bytes((243, 247, 247)) * width * height)
        header = b"P6\n320 200\n255\n"

        def set_pixel(x, y, color):
            offset = (y * width + x) * 3
            frame[offset:offset + 3] = bytes(color)

        set_pixel(10, 88, (199, 229, 224))
        self.assertFalse(flow.is_dark_settings_frame(header + frame))
        set_pixel(4, 100, (17, 25, 36))
        set_pixel(315, 4, (11, 17, 26))
        self.assertFalse(flow.is_dark_settings_frame(header + frame))
        set_pixel(10, 88, (37, 83, 76))
        self.assertTrue(flow.is_dark_settings_frame(header + frame))
        self.assertFalse(flow.is_dark_settings_frame(b"invalid frame"))

    def test_profile_scenario_returns_without_toggling_notification_focus(self):
        for pointer in (False, True):
            with self.subTest(pointer=pointer):
                guest = Mock(run=Path("fixture"))
                guest.settle.return_value = b"frame"
                with tempfile.TemporaryDirectory() as directory:
                    runner = flow.Flow(Path("bundle"), Path(directory), "ja",
                                       pointer_launch=pointer, profile_settings=True)
                    runner.exercise_profile_settings(guest)
                guest.wait_for_dark_settings.assert_not_called()
                self.assertEqual(guest.settle.call_args, call(
                    Path("fixture/evidence-frame.ppm"), require_stable=True,
                    expected_frame=flow.is_dark_settings_frame,
                ))
                # Back is the fourth row, after Notification Focus.
                if pointer:
                    self.assertEqual(guest.move_pointer.call_args_list,
                                     [call(12, 166), call(12, 26), call(12, 46), call(12, 86)])
                    self.assertEqual(guest.click_pointer.call_count, 4)
                    guest.keys.assert_not_called()
                else:
                    self.assertEqual(guest.keys.call_args_list, [
                        call("down", "down", "down", "down", "ret"),
                        call("ret"), call("down", "ret"), call("down", "down", "ret"),
                    ])
                    guest.click_pointer.assert_not_called()
                self.assertEqual([step["screen"] for step in runner.steps], [
                    "01-settings-profile.png", "02-settings-notifications.png",
                    "03-settings-model.png", "04-settings-profile-return.ppm",
                ])

    def test_profile_back_requires_the_saved_frame_to_be_recognized(self):
        blank = b"P6\n320 200\n255\n" + bytes(320 * 200 * 3)
        recognized = bytearray(blank)
        header_size = len(blank) - 320 * 200 * 3
        for x, y, color in ((4, 100, (17, 25, 36)), (315, 4, (11, 17, 26)), (10, 88, (37, 83, 76))):
            start = header_size + (y * 320 + x) * 3
            recognized[start:start + 3] = bytes(color)
        recognized = bytes(recognized)

        for pointer in (False, True):
            for final_frame in (blank, recognized):
                with self.subTest(pointer=pointer, recognized=final_frame == recognized), \
                     tempfile.TemporaryDirectory() as directory:
                    output = Path(directory)
                    guest = Mock(run=output, last=b"model selection")

                    def settle(path, **options):
                        if path.name.startswith("04-") or path.name == "evidence-frame.ppm":
                            frames = iter((recognized, *([final_frame] * 24)))

                            def write_screen(frame_path):
                                pixels = next(frames)
                                frame_path.write_bytes(pixels)
                                return pixels

                            capture = Mock(last=guest.last, screen=write_screen)
                            with patch.object(flow.time, "sleep"), \
                                 patch.object(flow.time, "monotonic", side_effect=range(25)):
                                return flow.Guest.settle(capture, path, **options)
                        return b"earlier capture"

                    guest.settle.side_effect = settle
                    runner = flow.Flow(Path("bundle"), output, "en",
                                       pointer_launch=pointer, profile_settings=True)
                    evidence = output / "04-settings-profile-return.ppm"
                    if final_frame == blank:
                        with self.assertRaisesRegex(flow.FlowError, "screen did not settle"):
                            runner.exercise_profile_settings(guest)
                        self.assertFalse(evidence.exists())
                        self.assertEqual(len(runner.steps), 3)
                    else:
                        runner.exercise_profile_settings(guest)
                        self.assertEqual(evidence.read_bytes(), recognized)
                        self.assertEqual(runner.steps[-1]["sha256"], flow.hashlib.sha256(recognized).hexdigest())
                    self.assertFalse((output / "evidence-frame.ppm").exists())

    def test_profile_keyboard_close_uses_a_fresh_png_baseline_before_input(self):
        guest = Mock(run=Path("fixture"))
        guest.settle.return_value = b"frame"
        runner = flow.Flow(Path("bundle"), Path("report"), "en", include_home=True,
                           profile_settings=True)
        with patch.object(runner, "exercise_profile_settings"):
            runner.exercise_settings(guest)
        self.assertEqual(guest.mock_calls[-3:], [
            call.settle(Path("fixture/pending.png"), require_stable=True, accept_unchanged=True),
            call.keys("esc"),
            call.settle(Path("report/02-settings-closed.png"), require_stable=True),
        ])

    def test_five_app_settings_checks_theme_after_input_before_recording(self):
        for pointer in (False, True):
            with self.subTest(pointer=pointer):
                guest = Mock(run=Path("fixture"))
                guest.settle.return_value = b"frame"
                runner = flow.Flow(Path("bundle"), Path("report"), "en",
                                   pointer_launch=pointer, include_home=True)
                runner.exercise_settings(guest)
                actions = guest.mock_calls
                theme_check = actions.index(call.wait_for_dark_settings())
                input_call = call.click_pointer() if pointer else call.keys("down", "down", "down", "ret")
                self.assertLess(actions.index(input_call), theme_check)
                capture = next(index for index, item in enumerate(actions)
                               if item.args and isinstance(item.args[0], Path)
                               and item.args[0].name.endswith("settings-dark.png"))
                self.assertLess(theme_check, capture)
