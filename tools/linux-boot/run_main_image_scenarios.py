#!/usr/bin/env python3
"""Harder user flows on a main-branch Minagi bundle in QEMU.

Each scenario boots a fresh copy of the Data template, drives the guest with
key presses, keeps a PNG of every stage and then reads the Data image itself
(main_image_data.py) to check the saved text. A scenario passes only when the
on-disk text is what the user typed.

Scenarios:
  edits      wrong password then the right one; edit, delete and restore in
             Notes, Calendar and Files; reboot with the same Data.

To add a scenario, write a function that takes a Scenario and returns a dict
of named checks (True passes), and add it to SCENARIOS.
This is a scheduled check of main, not 0.2 release acceptance.
"""

from __future__ import annotations

import argparse
import json
import shutil
import sys
import time
from pathlib import Path
from typing import Callable

from main_image_data import DataError, DataView, read_data
from run_main_image_flow import (
    DESKTOP_READY, DISPLAY_READY, REGISTRATION_READY, FlowError, Guest, next_app, scrub_secret,
)
import run_main_image_flow as flow

LOGIN_DENIED = "nagi-init: release Login authentication denied"


class Scenario:
    def __init__(self, bundle: Path, output: Path, locale: str) -> None:
        self.bundle, self.output, self.locale = bundle, output, locale
        self.password = flow.Flow(bundle, output, locale).password
        self.run = output / "run"
        self.data = self.run / "data.raw"
        self.steps: list[dict] = []
        self.evidence: dict[str, bool] = {}  # intermediate steps seen on Data
        self.info: dict[str, object] = {}  # recorded, not judged
        self.boots = 0

    def boot(self) -> Guest:
        self.boots += 1
        return Guest(self.bundle, self.run, self.boots)

    def shot(self, guest: Guest, name: str, step: str) -> bytes:
        number = len(self.steps) + 1
        image = guest.settle(self.output / f"{number:02d}-{name}.png")
        self.steps.append({"step": step, "screen": f"{number:02d}-{name}.png"})
        return image

    def register(self, guest: Guest) -> None:
        guest.wait_for(REGISTRATION_READY, 120)
        self.shot(guest, "language", "language selection")
        if self.locale == "ja":
            guest.keys("down")
        guest.keys("ret")
        guest.pause()
        guest.type("demo")
        guest.keys("tab")
        guest.type(self.password)
        guest.keys("tab")
        guest.type(self.password)
        guest.keys("ret")
        guest.pause()

    def unlock(self, guest: Guest, name: str) -> None:
        self.shot(guest, name, "Unlock")
        guest.type(self.password)
        guest.keys("ret")
        guest.wait_for(DESKTOP_READY, 120)
        self.shot(guest, f"{name}-desktop", "Desktop")

    def peek(self, what: str, holds: Callable[[DataView], bool], timeout: float = 20.0) -> bool:
        """Read Data while the guest runs, until holds() is true or timeout.

        This is the evidence that an intermediate step (a move to the trash,
        an event that is later deleted) really reached Data. A copy taken while
        the guest writes can be caught half-way; e2fsck then complains and the
        copy is read again.
        """
        deadline = time.monotonic() + timeout
        while True:
            try:
                view = read_data(self.data)
                if holds(view):
                    self.evidence[what] = True
                    return True
            except DataError:
                pass
            if time.monotonic() >= deadline:
                self.evidence[what] = False
                return False
            time.sleep(1.0)

    def replace(self, guest: Guest, old: str, new: str) -> None:
        """Erase a prefilled field and type a new value."""
        guest.keys(*["backspace"] * len(old))
        guest.type(new)


def edits(s: Scenario) -> dict[str, bool]:
    checks: dict[str, bool] = {}
    guest = s.boot()
    try:
        s.register(guest)
        s.shot(guest, "unlock", "Unlock after registration")
        guest.type("wrong" + s.password[:5])
        guest.keys("ret")
        guest.wait_for(LOGIN_DENIED, 60)
        s.shot(guest, "unlock-wrong-password", "wrong password refused")
        guest.type(s.password)
        guest.keys("ret")
        guest.wait_for(DESKTOP_READY, 120)
        checks["right password after a wrong one"] = True
        s.shot(guest, "desktop", "Desktop")

        guest.keys("ret")  # Notes
        s.shot(guest, "notes", "Notes opened")
        guest.keys("ret")
        guest.type("draft title")
        guest.keys("ret")
        guest.pause()
        guest.keys("tab")
        guest.pause()
        guest.type("first body")
        guest.keys("ret")
        guest.pause()
        guest.keys("ret")  # edit the title
        guest.pause()
        s.replace(guest, "draft title", "edited title")
        guest.keys("ret")
        guest.pause()
        guest.keys("tab")  # edit the body
        guest.pause()
        s.replace(guest, "first body", "edited body")
        guest.keys("ret")
        s.shot(guest, "notes-edited", "note title and body edited")
        guest.keys("n")
        guest.pause()
        guest.type("restore note")
        guest.keys("ret")
        guest.pause()
        guest.keys("delete")
        guest.pause()
        guest.keys("delete")
        guest.pause()
        s.peek("note moved to the trash before the restore",
               lambda view: (note := view.note("restore note")) is not None and note.deleted)
        guest.keys("t")
        s.shot(guest, "notes-trash", "note in the trash")
        guest.keys("ret")  # restore the only note in the trash
        guest.pause()
        guest.keys("t")
        guest.pause()
        guest.keys("n")
        guest.pause()
        guest.type("gone note")
        guest.keys("ret")
        guest.pause()
        guest.keys("delete")
        guest.pause()
        guest.keys("delete")
        s.shot(guest, "notes-deleted", "second note moved to the trash")
        guest.keys("esc")
        guest.pause()

        next_app(guest)  # Calendar
        s.shot(guest, "calendar", "Calendar opened")
        guest.keys("n")
        guest.pause()
        guest.type("first event")
        guest.keys("ret")
        guest.pause()
        guest.keys("e")
        guest.pause()
        s.replace(guest, "first event", "moved event")
        guest.keys("tab", "tab")
        s.replace(guest, "0900", "1400")
        guest.keys("tab", "tab")
        s.replace(guest, "1000", "1500")
        guest.keys("ret")
        s.shot(guest, "calendar-edited", "event title and time edited")
        guest.keys("esc")
        guest.pause()
        guest.keys("n")
        guest.pause()
        guest.type("cancel event")
        guest.keys("ret")
        guest.pause()
        s.peek("event saved before it was deleted", lambda view: view.event("cancel event"))
        guest.keys("d")
        guest.pause()
        guest.keys("y")
        s.shot(guest, "calendar-deleted", "second event deleted")
        guest.keys("esc")
        guest.pause()

        next_app(guest)  # Files
        s.shot(guest, "files", "Files opened")
        guest.keys("t")
        s.shot(guest, "files-trash-unused", "Files trash before first use")
        guest.keys("t")
        guest.pause()
        guest.keys("n")
        guest.pause()
        guest.type("c-rename-me")
        guest.keys("ret")
        guest.pause()
        guest.keys("tab")  # into the resource list
        guest.pause()
        guest.keys("down")
        guest.pause()
        guest.keys("r")
        guest.pause()
        s.replace(guest, "c-rename-me", "z-renamed")
        guest.keys("ret")
        s.shot(guest, "files-renamed", "item renamed")
        for name in ("a-restore", "0-trash"):  # each sorts first, so down selects it
            guest.keys("n")
            guest.pause()
            guest.type(name)
            guest.keys("ret")
            guest.pause()
            s.peek(f"{name} created before it was moved to the trash",
                   lambda view, name=name: name in view.files)
            guest.keys("down")
            guest.pause()
            guest.keys("delete")
            guest.pause()
            s.peek(f"{name} moved to the trash",
                   lambda view, name=name: name not in view.files and len(view.trash) == 1)
            if name == "a-restore":
                guest.keys("t")
                s.shot(guest, "files-trash", "item in the trash")
                guest.keys("ret")  # restore the only item in the trash
                guest.pause()
                guest.keys("t")
                guest.pause()
        s.shot(guest, "files-deleted", "second item moved to the trash")
        guest.keys("esc")
        guest.pause()
        guest.keys("tab", "tab")  # Settings, then Sign out
        guest.pause()
        guest.keys("ret")
        s.shot(guest, "signed-out", "signed out")
    finally:
        guest.stop()

    guest = s.boot()
    try:
        guest.wait_for(DISPLAY_READY, 120)
        s.unlock(guest, "unlock-after-reboot")
        guest.keys("ret")
        s.shot(guest, "notes-after-reboot", "Notes after reboot")
        guest.keys("esc")
        guest.pause()
        next_app(guest)
        s.shot(guest, "calendar-after-reboot", "Calendar after reboot")
        guest.keys("esc")
        guest.pause()
        next_app(guest)
        s.shot(guest, "files-after-reboot", "Files after reboot")
        guest.keys("t")
        s.shot(guest, "files-trash-after-reboot", "Files trash after reboot")
    finally:
        guest.stop()

    view = read_data(s.data)
    edited = view.note("edited title")
    restored = view.note("restore note")
    gone = view.note("gone note")
    checks.update({
        "note title and body edited": edited is not None and edited.body == "edited body"
        and not edited.deleted and view.note("draft title") is None,
        # A restore counts only if Data showed the move to the trash first.
        "restored note kept": restored is not None and not restored.deleted
        and any(note.deleted for note in view.revisions("restore note"))
        and s.evidence["note moved to the trash before the restore"],
        "deleted note stays in the trash": gone is not None and gone.deleted,
        "event edited": view.event("moved event") and not view.event("first event"),
        "deleted event gone": not view.event("cancel event")
        and s.evidence["event saved before it was deleted"],
        "item renamed": "z-renamed" in view.files and "c-rename-me" not in view.files,
        "restored item kept": "a-restore" in view.files
        and s.evidence["a-restore moved to the trash"],
        "deleted item in the trash": "0-trash" not in view.files and len(view.trash) == 1
        and s.evidence["0-trash created before it was moved to the trash"]
        and s.evidence["0-trash moved to the trash"],
    })
    s.info["Files trash entries at the end"] = sorted(view.trash)
    return checks


SCENARIOS: dict[str, Callable[[Scenario], dict[str, bool]]] = {"edits": edits}


def run_scenario(name: str, bundle: Path, output: Path, locale: str) -> dict:
    s = Scenario(bundle, output, locale)
    s.run.mkdir(mode=0o700, parents=True)
    shutil.copyfile(bundle / "data-template.raw", s.data)
    result: dict = {"scenario": name, "locale": locale, "steps": s.steps,
                    "note": "Scheduled check of main. Not 0.2 release acceptance."}
    try:
        result["checks"] = SCENARIOS[name](s)
        result["passed"] = all(result["checks"].values())
        result["seen on Data during the run"] = s.evidence
        result["recorded"] = s.info
    except (FlowError, DataError, OSError, RuntimeError, TimeoutError) as error:
        result["passed"] = False
        result["error"] = str(error)
    finally:
        for leftover in ("data.raw", "pending.png", "serial.log", "qmp.sock"):
            (s.run / leftover).unlink(missing_ok=True)
        for log in s.run.glob("serial-boot*.log"):
            shutil.move(log, output / log.name)
        leaked = scrub_secret(output, s.password)
        if leaked:
            result["passed"] = False
            result["error"] = "the test password appeared in: " + ", ".join(leaked)
        (output / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("bundle", type=Path)
    parser.add_argument("output", type=Path, help="new directory")
    parser.add_argument("--scenario", choices=sorted(SCENARIOS), required=True)
    parser.add_argument("--locale", choices=("en", "ja"), required=True)
    args = parser.parse_args()
    args.output.mkdir(mode=0o700)
    result = run_scenario(args.scenario, args.bundle.resolve(), args.output.resolve(), args.locale)
    print(json.dumps({key: result.get(key) for key in ("scenario", "locale", "passed", "checks", "error")}))
    sys.exit(0 if result["passed"] else 1)


if __name__ == "__main__":
    main()
