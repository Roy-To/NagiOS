"""Drive saved refusals of Home's searches over a reboot of the same Data.

The product offers no other way to save or undo a refusal than Desktop's own
F7 (Notes) and F8 (Files) prompts, so every check here reads those prompts and
Home's results. A refusal and a missing consent give the same empty results;
only the prompt tells them apart, which is why each state is read from both.

HOME_PUBLIC_NOT_COVERED in run_main_image_scenarios.py lists what this leaves
open; the public result repeats it.
"""

from collections.abc import Callable
from functools import cache
from pathlib import Path
import os
import shutil
import stat

from home_search_fixture import QUERY, SECOND_PROFILE_QUERY
from home_search_frames import fixture_row_targets, search_state_visible
from main_image_data import DataError
import run_main_image_flow as flow
from run_main_image_flow import DISPLAY_READY, FlowError, Guest
import run_main_image_scenarios as scenarios
from task24_rfb_automatic import is_unlock_screen


MEDIA = "Home search refusal reboot media"

FOCUS = bytes((0, 116, 108))
PAPER = bytes((255, 255, 255))
# Bounds of the three buttons in linux_release_desktop.rs.
CANCEL = (28, 105, 116, 24)
CONFIRM = (156, 105, 116, 24)
REFUSE = (28, 137, 244, 24)

_ALLOW = ("Until sign-out", "Reopen Home after confirming.", "Allow once", True)
_REVOKE = ("", "Reopen Home after confirming.", "Revoke", True)
_LIFT = ("You chose to always refuse.", "Undoing this allows nothing yet.", "Undo refusal", False)
# (provider, state) -> question, detail, effect, confirm label, offers a lasting refusal
PROMPTS = {
    ("files", "allow"): ("Let Home search file names?", *_ALLOW),
    ("files", "refused"): ("Home may not search file names.", *_LIFT),
    ("notes", "allow"): ("Let Home search note titles?", *_ALLOW),
    ("notes", "revoke"): ("Stop Home from searching note titles?", *_REVOKE),
    ("notes", "refused"): ("Home may not search note titles.", *_LIFT),
}
KEYS = {"notes": "f7", "files": "f8"}

glyph_table = cache(scenarios.desktop_ascii_glyphs)


def prompt_visible(frame: bytes, provider: str, state: str, focused=CANCEL) -> bool:
    """Match every line and button of one prompt, and the one focused button."""
    pixel = flow.l9_surface_pixels(frame)
    if pixel is None:
        return False
    question, detail, effect, confirm, refusable = PROMPTS[provider, state]
    lines = ((29, "Permission"), (49, question), (65, detail), (81, effect))
    if not all(
        scenarios.desktop_caption(pixel, glyph_table(), line, left=28, right=302, top=top)
        for top, line in lines
    ):
        return False
    for bounds, label in ((CANCEL, "Cancel"), (CONFIRM, confirm),
                          (REFUSE, "Always refuse" if refusable else "")):
        x, y, width, height = bounds
        edge = FOCUS if bounds == focused else PAPER
        if not (
            all(pixel(column, row) == edge
                for column in range(x, x + width) for row in (y, y + height - 1))
            and all(pixel(column, row) == edge
                    for column in (x, x + width - 1) for row in range(y, y + height))
            and scenarios.desktop_caption(pixel, glyph_table(), label,
                                          left=x + 6, right=x + width - 1, top=y + 7)
        ):
            return False
    return True


class HomeSession:
    """Home on one running guest, read only through what it displays."""

    def __init__(self, s: "scenarios.Scenario", guest: Guest, name: str) -> None:
        self.s, self.guest, self.name = s, guest, name
        self.keys = scenarios.guard_guest_input(guest.keys, self.check_health)
        self.type = scenarios.guard_guest_input(guest.type, self.check_health)

    def check_health(self) -> None:
        scenarios.require_home_search_input_health(self.guest, f"Home search {self.name}")

    def see(self, name: str, step: str, expected: Callable[[bytes], bool]) -> None:
        self.s.shot(self.guest, f"{self.name}-{name}", step,
                    expected_frame=expected, before_publish=self.check_health)

    def see_results(self, name: str, phase: str) -> None:
        self.see(name, f"Home rendered the expected rows ({phase})",
                 lambda frame: search_state_visible(frame, self.s.locale, phase))

    def open_and_search(self, name: str, phase: str) -> None:
        launcher = scenarios.home_launcher_visible
        self.see(f"{name}-launcher", "Desktop Home tile ready", launcher)
        self.guest.move_pointer(*flow.DESKTOP_TILES["home"])
        self.guest.settle(self.guest.run / "pending.ppm", accept_unchanged=True,
                          expected_frame=launcher)
        self.check_health()
        self.guest.click_pointer()
        self.see(f"{name}-home", "Opened Home from the Desktop", scenarios.home_footer_visible)
        self.keys("tab")
        self.guest.pause()
        self.type(QUERY)
        self.see_results(f"{name}-results", phase)

    def see_prompt(self, name: str, provider: str, state: str, focused=CANCEL) -> None:
        self.see(name, f"Desktop showed the {provider} prompt ({state})",
                 lambda frame: prompt_visible(frame, provider, state, focused))

    def look(self, name: str, provider: str, state: str, phase: str) -> None:
        """Open a prompt, read it and leave it without an answer."""
        self.keys(KEYS[provider])
        self.see_prompt(f"{name}-prompt", provider, state)
        self.keys("esc")
        self.see_results(f"{name}-left", phase)

    def answer(self, name: str, provider: str, state: str, choice) -> None:
        self.keys(KEYS[provider])
        self.see_prompt(f"{name}-prompt", provider, state)
        # Tab goes from Cancel to the confirmation, then to the lasting refusal.
        self.keys(*["tab"] * (2 if choice == REFUSE else 1))
        self.see_prompt(f"{name}-chosen", provider, state, choice)
        self.keys("ret")


def refuse_both(home: HomeSession) -> None:
    home.s.record_home_search_stage("refuse-files")
    home.open_and_search("first", "initial")
    # Nothing was allowed, so Home stays open behind this refusal.
    home.answer("refuse-files", "files", "allow", REFUSE)
    home.see_results("files-refused", "initial")
    home.look("files-saved", "files", "refused", "initial")

    home.s.record_home_search_stage("refuse-notes")
    home.answer("allow-notes", "notes", "allow", CONFIRM)
    home.open_and_search("notes-allowed", "notes_enabled")
    home.answer("refuse-notes", "notes", "revoke", REFUSE)
    home.open_and_search("notes-refused", "initial")
    home.look("notes-saved", "notes", "refused", "initial")


def lift_files(home: HomeSession) -> None:
    s, guest = home.s, home.guest
    s.record_home_search_stage("verify-refusals-after-reboot")
    home.open_and_search("first", "initial")
    home.look("notes-kept", "notes", "refused", "initial")
    home.look("files-kept", "files", "refused", "initial")

    s.record_home_search_stage("undo-files-refusal")
    # The same prompt again: leaving it above changed nothing.
    home.answer("undo-files", "files", "refused", CONFIRM)
    # Home stays open. A new query makes sure that this is a new reply.
    s.replace(guest, QUERY, SECOND_PROFILE_QUERY, before_input=home.check_health)
    home.see("undone-results", "Home still found neither provider after the undo",
             lambda frame: fixture_row_targets(
                 frame, s.locale, 0, 0, unavailable=("files", "notes"),
                 query=SECOND_PROFILE_QUERY) is not None)
    home.answer("allow-files", "files", "allow", CONFIRM)
    home.open_and_search("files-allowed", "notes_revoked")
    home.look("notes-still-refused", "notes", "refused", "notes_revoked")

    s.record_home_search_stage("verify-refusals-after-relogin")
    # Close Search, then Home, and sign out from the Desktop.
    home.keys("esc")
    guest.pause()
    home.keys("esc")
    home.see("signout-launcher", "Returned to Desktop before signing out",
             scenarios.home_launcher_visible)
    home.keys("tab")
    home.see("signout-focused", "Desktop Sign out has keyboard focus",
             lambda frame: scenarios.home_launcher_visible(frame, signout_focused=True))
    home.keys("ret")
    home.see("signed-out", "Sign out returned to Unlock", is_unlock_screen)
    s.unlock(guest, f"{home.name}-relogin", before_input=home.check_health)
    home.open_and_search("relogin", "initial")
    home.look("relogin-files", "files", "allow", "initial")
    home.look("relogin-notes", "notes", "refused", "initial")


def exercise(s: "scenarios.Scenario", private: Path) -> None:
    """Refuse on one boot of the prepared Data, then read and undo on the next."""
    data = private / "data.raw"
    identity = data.lstat()
    if not stat.S_ISREG(identity.st_mode):
        raise DataError("Home search refusal Data must be a regular image file")
    media = []
    for number, name, steps in ((2, "refuse", refuse_both), (3, "reboot", lift_files)):
        stage = f"Home search {name}"
        s.record_home_search_stage(f"start-{name}-boot")
        guest = Guest(s.bundle, private, number)
        clean_stop = False
        try:
            media.append(guest.boot_media(s.bundle))
            guest.wait_for(DISPLAY_READY, 120)
            if not os.path.samestat(identity, data.lstat()):
                raise DataError("Home search refusal Data was replaced")
            home = HomeSession(s, guest, name)
            home.check_health()
            s.unlock(guest, f"{name}-unlock", before_input=home.check_health)
            steps(home)
            s.record_home_search_stage(f"stop-{name}-boot")
            observed = scenarios.observe_home_search_serial_before_stop(guest, stage)
        finally:
            clean_stop = guest.stop()
            for log in (f"serial-boot{number}.log", f"qemu-boot{number}.log"):
                if (private / log).is_file():
                    shutil.move(private / log, s.run / log)
        if not clean_stop:
            raise FlowError(f"{stage} did not acknowledge QMP quit and exit cleanly")
        scenarios.require_home_search_stopped_guest(guest, observed, stage)
        if not os.path.samestat(identity, data.lstat()):
            raise DataError("Home search refusal Data was replaced")
    if media[0] != media[1]:
        raise FlowError("the reboot did not reuse the pinned media")
    s.info[MEDIA] = media[1]
