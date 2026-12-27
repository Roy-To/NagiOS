"""Host checks for development image input sequences without booting a guest."""

from pathlib import Path
import unittest
from unittest.mock import Mock, call, patch

import run_main_image_flow as flow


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
