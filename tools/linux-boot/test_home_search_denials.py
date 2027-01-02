from pathlib import Path
import re
import tempfile
import unittest
from unittest.mock import Mock, patch

import home_search_denials as denials
from home_search_denials import CANCEL, CONFIRM, FOCUS, PROMPTS, REFUSE, prompt_visible
from home_search_fixture import QUERY, SECOND_PROFILE_QUERY
from home_search_frames import search_state_visible
import run_main_image_scenarios as scenarios
from run_main_image_flow import FlowError
from test_home_search_frames import FILE, FOLDER, NOTE, HomeSearchFramesTest

REPO = Path(__file__).resolve().parents[2]
INK = bytes((25, 37, 43))


def prompt_frame(provider, state, focused=CANCEL):
    question, detail, effect, confirm, refusable = PROMPTS[provider, state]
    pixels = bytearray(b"\xff" * (320 * 200 * 3))

    def paint(x, y, color):
        pixels[(y * 320 + x) * 3:(y * 320 + x) * 3 + 3] = color

    def label(left, top, text):
        for index, character in enumerate(text):
            for row, bits in enumerate(denials.glyph_table()[character]):
                for column in range(6):
                    if bits & (32 >> column):
                        paint(left + index * 7 + column, top + row, INK)

    for top, text in ((29, "Permission"), (49, question), (65, detail), (81, effect)):
        label(28, top, text)
    buttons = [(CANCEL, "Cancel"), (CONFIRM, confirm)]
    if refusable:
        buttons.append((REFUSE, "Always refuse"))
    for bounds, text in buttons:
        x, y, width, height = bounds
        label(x + 6, y + 7, text)
        if bounds == focused:
            for column in range(x, x + width):
                paint(column, y, FOCUS)
                paint(column, y + height - 1, FOCUS)
            for row in range(y, y + height):
                paint(x, row, FOCUS)
                paint(x + width - 1, row, FOCUS)
    return b"P6\n320 200\n255\n" + bytes(pixels)


class SimulatedHome:
    """The product's rules for one Data image, as far as the scenario can see them.

    `fault` breaks one rule, so that the scenario must notice it.
    """

    def __init__(self, fault=None):
        self.fault, self.refused = fault, set()
        self.boot()

    def boot(self):
        if self.fault == "refusal lost on reboot":
            self.refused.clear()
        self.sign_in()

    def sign_in(self):
        if self.fault == "undo lost on sign-in" and "notes" in self.refused:
            self.refused.add("files")
        self.allowed, self.screen, self.query = set(), "launcher", ""
        self.prompt = None

    def state(self, provider):
        if provider in self.refused:
            return "refused"
        return "revoke" if provider in self.allowed else "allow"

    def key(self, key):
        if self.prompt:
            provider, state, focus = self.prompt
            choices = [CANCEL, CONFIRM] + ([REFUSE] if PROMPTS[provider, state][4] else [])
            if key == "tab":
                self.prompt = (provider, state, (focus + 1) % len(choices))
                return
            self.prompt = None
            if key == "esc":
                if self.fault == "leaving undoes":
                    self.refused.discard(provider)
                return
            self.answer(provider, state, choices[focus])
        elif self.screen == "home" and key in ("f7", "f8"):
            provider = {"f7": "notes", "f8": "files"}[key]
            self.prompt = (provider, self.state(provider), 0)
        elif key == "esc":
            if self.query:
                self.query = ""
            else:
                self.screen = "launcher"
        elif key == "tab" and self.screen == "launcher":
            self.screen = "signout"
        elif key == "ret" and self.screen == "signout":
            self.screen = "unlock"

    def answer(self, provider, state, choice):
        if choice == CANCEL:
            return
        if choice == REFUSE:
            if self.fault != "refusal not saved":
                self.refused.add(provider)
            if self.fault == "refusal takes both":
                self.refused.update(("files", "notes"))
            if self.fault != "consent outlives refusal":
                self.allowed.discard(provider)
            if state == "revoke":
                self.sign_out_of_home()
        elif state == "refused":
            self.refused.discard(provider)
            if self.fault == "undo takes both":
                self.refused.clear()
            if self.fault == "undo allows":
                self.allowed.add(provider)
        else:
            self.allowed.add(provider)
            self.sign_out_of_home()

    def sign_out_of_home(self):
        self.screen, self.query = "launcher", ""

    def frame(self):
        if self.prompt:
            provider, state, focus = self.prompt
            return prompt_frame(provider, state, (CANCEL, CONFIRM, REFUSE)[focus])
        if self.screen != "home" or not self.query:
            return self.screen.encode()
        found = {name for name in self.allowed
                 if name not in self.refused or self.fault == "consent outlives refusal"}
        rows = ((FILE, FOLDER) if "files" in found and self.query == QUERY else ()) + (
            (NOTE,) if "notes" in found and self.query == QUERY else ())
        missing = tuple(label for name, label in (("files", "Files"), ("notes", "Notes"))
                        if name not in found)
        return HomeSearchFramesTest.frame(rows, query=self.query, unavailable=missing)


class RefusalScenarioTest(unittest.TestCase):
    def run_against(self, home):
        """Run both boots with the real matchers; return the recorded info."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            private = root / "private"
            private.mkdir()
            (private / "data.raw").touch()
            s = scenarios.Scenario(Path("bundle"), root, "en", run=root)
            guests = []

            def boot(_bundle, _run, number):
                guest = Mock(run=private, boot=number)
                guest.boot_media.return_value = ["system", "data"]
                guest.lines.return_value = []
                guest.process.poll.return_value = None
                guest.process.returncode = 0
                guest.serial.read_bytes.return_value = b"ready\n"
                guest.stop.return_value = True
                guest.keys.side_effect = lambda *keys: [home.key(key) for key in keys]
                guest.type.side_effect = lambda text: setattr(home, "query", home.query + text)
                guest.click_pointer.side_effect = lambda: setattr(home, "screen", "home")
                if guests:
                    home.boot()
                guests.append(guest)
                return guest

            def shot(_guest, name, _step, *, expected_frame, before_publish):
                before_publish()
                if not expected_frame(home.frame()):
                    raise FlowError(f"unexpected screen at {name}")

            def replace(_guest, old, new, *, before_input):
                before_input()
                self.assertEqual(home.query, old)
                home.query = new

            def launcher(frame, *, signout_focused=False):
                return frame == (b"signout" if signout_focused else b"launcher")

            with (patch.object(denials, "Guest", side_effect=boot),
                  patch.object(s, "shot", side_effect=shot),
                  patch.object(s, "replace", side_effect=replace),
                  patch.object(s, "unlock", side_effect=lambda *_a, **_k: (
                      home.sign_in() if home.screen == "unlock" else None)),
                  patch.object(scenarios, "home_launcher_visible", side_effect=launcher),
                  patch.object(scenarios, "home_footer_visible", side_effect=lambda f: f == b"home"),
                  patch.object(denials, "is_unlock_screen", side_effect=lambda f: f == b"unlock")):
                try:
                    denials.exercise(s, private)
                finally:
                    self.assertTrue(all(guest.stop.called for guest in guests))
            self.assertEqual([guest.boot for guest in guests], [2, 3])
            return s.info

    def test_the_product_rules_pass_and_end_with_only_notes_refused(self):
        home = SimulatedHome()
        info = self.run_against(home)
        self.assertEqual(home.refused, {"notes"})
        self.assertEqual(home.allowed, set())
        self.assertEqual(info[denials.MEDIA], ["system", "data"])
        self.assertEqual(scenarios.HOME_REBOOT_MEDIA["home-search-refusals"][0], denials.MEDIA)
        self.assertIn(info["Home search stage"], scenarios.HOME_SEARCH_STAGES)

    def test_each_broken_rule_stops_the_scenario_at_its_own_screen(self):
        for fault, screen in (
            ("refusal not saved", "refuse-files-saved-prompt"),
            ("refusal takes both", "refuse-allow-notes-prompt"),
            ("consent outlives refusal", "refuse-notes-refused-results"),
            ("refusal lost on reboot", "reboot-notes-kept-prompt"),
            ("leaving undoes", "refuse-.*-prompt|reboot-.*-prompt"),
            ("undo allows", "reboot-undone-results"),
            ("undo takes both", "reboot-notes-still-refused-prompt"),
            ("undo lost on sign-in", "reboot-relogin-files-prompt"),
        ):
            with self.subTest(fault=fault), self.assertRaisesRegex(
                FlowError, f"unexpected screen at ({screen})$"
            ):
                self.run_against(SimulatedHome(fault))

    def test_the_scenario_reuses_the_ordinary_setup_and_reports_only_its_checks(self):
        def setup(_s, *, exercise):
            self.assertIs(exercise, denials.exercise)
            return {}

        with patch.object(scenarios, "home_search_setup", side_effect=setup):
            checks = scenarios.SCENARIOS["home-search-refusals"](Mock())
        self.assertEqual(checks, dict.fromkeys(
            scenarios.HOME_PUBLIC_CHECKS["home-search-refusals"], True))


class RefusalPromptTest(unittest.TestCase):
    def test_every_prompt_matches_only_itself_and_its_focused_button(self):
        for (provider, state), prompt in PROMPTS.items():
            for focused in (CANCEL, CONFIRM) + ((REFUSE,) if prompt[4] else ()):
                frame = prompt_frame(provider, state, focused)
                for other in PROMPTS:
                    for choice in (CANCEL, CONFIRM, REFUSE):
                        with self.subTest(shown=(provider, state), other=other, choice=choice):
                            self.assertEqual(
                                prompt_visible(frame, *other, choice),
                                (other, choice) == ((provider, state), focused),
                            )
                self.assertFalse(search_state_visible(frame, "en", "initial"))
        self.assertFalse(prompt_visible(b"invalid", "files", "allow"))

    def test_expected_text_is_what_the_product_ships(self):
        lines = (REPO / "user/nagi-localization/locales/en-US.lang").read_text().splitlines()
        shipped = dict(line.split("=", 1) for line in lines if line.startswith("consent."))
        text = lambda *keys: tuple(shipped[f"consent.{key}"] for key in keys)
        allow = text("home_notes.duration", "home_notes.reopen", "dialog.allow_once")
        lift = text("home_search.saved", "home_search.lift_effect", "home_search.lift")
        self.assertEqual({key: prompt[:4] for key, prompt in PROMPTS.items()}, {
            ("files", "allow"): text("home_files.allow_prompt") + allow,
            ("files", "refused"): text("home_files.lift_prompt") + lift,
            ("notes", "allow"): text("home_notes.allow_prompt") + allow,
            ("notes", "revoke"): text("home_notes.revoke_prompt") + ("",)
                + text("home_notes.reopen", "home_notes.revoke"),
            ("notes", "refused"): text("home_notes.lift_prompt") + lift,
        })
        self.assertEqual(text("dialog.title", "home_notes.cancel", "home_search.deny_always"),
                         ("Permission", "Cancel", "Always refuse"))

    def test_button_bounds_are_those_the_desktop_draws(self):
        source = (REPO / "user/nagi-init/src/linux_release_desktop.rs").read_text()
        for name, bounds in (("FILES_SEARCH_DENY", CANCEL), ("FILES_SEARCH_ALLOW", CONFIRM),
                             ("HOME_SEARCH_ALWAYS_DENY", REFUSE)):
            drawn = re.search(rf"const {name}: crate::ui::Rect = crate::ui::Rect::new\(([^)]*)\)", source)
            self.assertEqual(tuple(map(int, drawn.group(1).split(","))), bounds)


if __name__ == "__main__":
    unittest.main()
