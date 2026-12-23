#!/usr/bin/env python3
"""Harder user flows on a main-branch Minagi bundle in QEMU.

Each scenario boots a fresh copy of the Data template, drives the guest with
key presses, keeps a PNG of every stage and then reads the Data image itself
(main_image_data.py) to check the saved text. A scenario passes only when the
on-disk text is what the user typed.

Scenarios:
  edits      wrong password then the right one; edit, delete and restore in
             Notes, Calendar and Files; reboot with the same Data.
  power-cut  QEMU is killed while a save is under way and again just after
             one; the next boot must unlock and keep what was saved before.
  data-full  Data is filled from outside to just above ext4's reserved
             blocks, then the user's own saves take it below that line and
             the last blocks are used up from outside; each start must work,
             nothing saved before may be lost, and saving must work again
             once space is freed.
  data-full-start
             Data is filled from outside right after the first session; the
             next start must work, must work again once space is freed, and
             the earlier note and item must stay on Data. Whether an error is
             shown on screen is judged from the PNG. (Fails today: #1119.)

To add a scenario, write a function that takes a Scenario and returns a dict
of named checks (True passes), and add it to SCENARIOS.
This is a scheduled check of main, not 0.2 release acceptance.
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
import tempfile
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

    def cut(self, guest: Guest, step: str) -> None:
        """Switch the guest off like a pulled plug: no flush, no shutdown.

        Writes the guest had already handed to the virtual disk reach the
        image (QEMU uses the host page cache); writes still in the guest's
        own cache are lost, as on a real power cut.
        """
        guest.process.kill()
        guest.process.wait()
        self.steps.append({"step": f"power cut: {step}", "screen": None})

    def note(self, guest: Guest, title: str, body: str, first: bool = False) -> None:
        guest.keys("ret" if first else "n")
        guest.pause()
        guest.type(title)
        guest.keys("ret")
        guest.pause()
        guest.keys("tab")
        guest.pause()
        guest.type(body)
        guest.keys("ret")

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
        s.replace(guest, "draft title", "Edited title")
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
        s.replace(guest, "first event", "Moved event!")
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
    edited = view.note("Edited title")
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
        "event edited": view.event("Moved event!") and not view.event("first event"),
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


def power_cut(s: Scenario) -> dict[str, bool]:
    checks: dict[str, bool] = {}
    guest = s.boot()
    try:
        s.register(guest)
        s.unlock(guest, "unlock")
        guest.keys("ret")  # Notes
        s.note(guest, "kept note", "kept body", first=True)
        s.shot(guest, "notes-saved", "note saved before any power cut")
        guest.keys("esc")
        guest.pause()
        next_app(guest)  # Calendar
        guest.keys("n")
        guest.pause()
        guest.type("kept event")
        guest.keys("ret")
        s.shot(guest, "calendar-saved", "event saved before any power cut")
        guest.keys("esc")  # event view -> day view
        guest.pause()
        guest.keys("esc")
        guest.pause()
        next_app(guest)  # Files
        guest.keys("n")
        guest.pause()
        guest.type("kept-item")
        guest.keys("ret")
        s.shot(guest, "files-saved", "item saved before any power cut")
        guest.keys("n")
        guest.pause()
        guest.type("cut-item")
        guest.keys("ret")
        s.cut(guest, "the moment Enter saves a new Files item")
    finally:
        guest.stop()
    view = read_data(s.data)
    s.info["after cut during save: fsck exit"] = view.fsck
    s.info["after cut during save: cut-item on disk"] = "cut-item" in view.files

    guest = s.boot()
    try:
        guest.wait_for(DISPLAY_READY, 120)
        s.unlock(guest, "unlock-after-cut-1")
        checks["unlocks after a cut during a save"] = True
        guest.keys("ret")  # Notes
        s.shot(guest, "notes-after-cut-1", "Notes after the first power cut")
        s.note(guest, "cut note", "cut body")
        s.shot(guest, "notes-saved-2", "second note saved on screen")
        s.cut(guest, "once a saved note is on screen")
    finally:
        guest.stop()
    first = view
    view = read_data(s.data)
    s.info["after cut after save: fsck exit"] = view.fsck
    cut_note = view.note("cut note")
    s.info["after cut after save: cut note on disk"] = cut_note is not None

    guest = s.boot()
    try:
        guest.wait_for(DISPLAY_READY, 120)
        s.unlock(guest, "unlock-after-cut-2")
        checks["unlocks after a cut just after a save"] = True
        guest.keys("ret")
        s.shot(guest, "notes-after-cut-2", "Notes after the second power cut")
        guest.keys("esc")
        guest.pause()
        next_app(guest)
        s.shot(guest, "calendar-after-cut-2", "Calendar after the second power cut")
        guest.keys("esc")
        guest.pause()
        next_app(guest)
        s.shot(guest, "files-after-cut-2", "Files after the second power cut")
    finally:
        guest.stop()
    last = read_data(s.data)
    for when, data in (("after a cut during a save", first),
                       ("after a cut just after a save", view), ("at the end", last)):
        s.info[f"e2fsck repairs {when}"] = data.repairs
        checks[f"no file system damage {when}"] = not data.repairs
        kept = data.note("kept note")
        checks[f"earlier note intact {when}"] = (
            kept is not None and kept.body == "kept body" and not kept.deleted)
        checks[f"earlier event intact {when}"] = data.event("kept event")
        checks[f"earlier item intact {when}"] = "kept-item" in data.files
    checks["note cut after saving is whole or absent"] = (
        cut_note is None or (cut_note.body == "cut body" and not cut_note.deleted))
    return checks


def debugfs(image: Path, *commands: str, write: bool = False) -> str:
    with tempfile.NamedTemporaryFile("w", suffix=".cmd") as script:
        script.write("\n".join(commands) + "\n")
        script.flush()
        done = subprocess.run(["debugfs", *(["-w"] if write else []), "-f", script.name,
                               str(image)], capture_output=True, text=True, check=True)
    return done.stdout + done.stderr


def free_blocks(image: Path) -> int:
    """Free blocks of a cleanly closed Data image (fill_data runs e2fsck first)."""
    header = subprocess.run(["dumpe2fs", "-h", str(image)], capture_output=True, text=True,
                            check=True).stdout
    return int(re.search(r"^Free blocks:\s+(\d+)", header, re.M).group(1))


def free_blocks_after_run(image: Path) -> int:
    """Free blocks after the guest was switched off, counted on a repaired copy.

    The superblock count is only brought up to date by e2fsck; the image the
    next boot uses is left as the guest left it.
    """
    with tempfile.TemporaryDirectory(prefix="minagi-count-") as scratch:
        copy = Path(scratch) / "data.raw"
        shutil.copyfile(image, copy)
        subprocess.run(["e2fsck", "-fy", str(copy)], capture_output=True)
        return free_blocks(copy)


def files_root(image: Path) -> tuple[str, str, str]:
    """Path, owner and group of the Files root of the only profile on Data."""
    listing = debugfs(image, "ls -p /profile-files-v1")
    # ls -p prints /inode/mode/uid/gid/name/size/ for each entry.
    entries = [line.split("/") for line in listing.splitlines() if line.startswith("/")]
    profiles = [entry[3:6] for entry in entries if len(entry) > 6 and entry[5] not in (".", "..")]
    if len(profiles) != 1:
        raise DataError(f"expected one Files profile, found {len(profiles)}")
    uid, gid, name = profiles[0]
    return f"/profile-files-v1/{name}/root", uid, gid


def fill_data(image: Path, keep_free: int = 0) -> list[str]:
    """Use up the free blocks of Data with large Files items, from outside the guest.

    The guest is off. e2fsck first replays the journal, as the kernel would at
    the next mount. The items belong to the profile, as if the user had copied
    big files in, so the guest can also delete them. Returns their paths.
    """
    if subprocess.run(["e2fsck", "-fy", str(image)], capture_output=True).returncode > 1:
        raise DataError("Data was damaged before it was filled")
    root, uid, gid = files_root(image)
    added: list[str] = []
    with tempfile.TemporaryDirectory(prefix="minagi-fill-") as scratch:
        last = None
        while (free := free_blocks(image)) > keep_free and free != last:
            last = free
            blocks = max(1, free - keep_free - 64) if not added else 1
            source = Path(scratch) / "chunk"
            source.write_bytes(b"Z" * blocks * 4096)
            target = f"{root}/large-archive-{len(added) + 1:02d}"
            log = debugfs(image, f"write {source} {target}", f"sif {target} uid {uid}",
                          f"sif {target} gid {gid}", f"sif {target} mode 0100600", write=True)
            added.append(target)
            if "Could not allocate" in log or "No free space" in log:
                break
    return added


def reserved_blocks(image: Path) -> int:
    header = subprocess.run(["dumpe2fs", "-h", str(image)], capture_output=True, text=True,
                            check=True).stdout
    return int(re.search(r"^Reserved block count:\s+(\d+)", header, re.M).group(1))


def sign_out(s: Scenario, guest: Guest, tabs: int, name: str) -> None:
    guest.keys(*["tab"] * tabs)
    guest.pause()
    guest.keys("ret")
    s.shot(guest, name, "signed out")


def data_full(s: Scenario) -> dict[str, bool]:
    """Data is filled from outside to just above ext4's reserved blocks, then the
    user saves a note and a few Files items, which takes it below that line."""
    checks: dict[str, bool] = {}
    guest = s.boot()
    try:
        s.register(guest)
        s.unlock(guest, "unlock")
        guest.keys("ret")  # Notes
        s.note(guest, "kept note", "kept body", first=True)
        s.shot(guest, "notes-saved", "note saved while Data has space")
        guest.keys("esc")
        guest.pause()
        guest.keys("tab")
        guest.pause()
        next_app(guest)  # Files
        guest.keys("n")
        guest.pause()
        guest.type("kept-item")
        guest.keys("ret")
        s.shot(guest, "files-saved", "item saved while Data has space")
        guest.keys("esc")
        guest.pause()
        sign_out(s, guest, 2, "signed-out")
    finally:
        guest.stop()
    fillers = fill_data(s.data, keep_free=reserved_blocks(s.data) + 2)
    s.info["Data blocks reserved by ext4"] = reserved_blocks(s.data)
    s.info["Data free blocks after filling"] = free_blocks(s.data)
    s.steps.append({"step": f"Data filled from outside with {len(fillers)} large Files items",
                    "screen": None})

    guest = s.boot()
    try:
        guest.wait_for(DISPLAY_READY, 120)
        s.unlock(guest, "unlock-almost-full")
        checks["starts with Data almost full"] = True
        guest.keys("ret")
        s.note(guest, "full note", "written when data was almost full")
        s.shot(guest, "notes-save-almost-full", "note saved with Data almost full")
        guest.keys("esc")
        guest.pause()
        guest.keys("tab")
        guest.pause()
        next_app(guest)  # Files
        for number in range(1, 5):
            guest.keys("n")
            guest.pause()
            guest.type(f"full-item-{number}")
            guest.keys("ret")
            s.shot(guest, f"files-save-full-{number}", f"Files item {number} with Data full")
        guest.keys("esc")
        guest.pause()
        sign_out(s, guest, 2, "signed-out-full")
    finally:
        guest.stop()
    full = read_data(s.data)
    s.info["Data free blocks after saving while full"] = free_blocks_after_run(s.data)
    s.info["Files items saved while full"] = sorted(name for name in full.files
                                                    if name.startswith("full-item-"))

    guest = s.boot()
    try:
        guest.wait_for(DISPLAY_READY, 120)
        s.unlock(guest, "unlock-after-full")
        checks["starts again after Data filled up in use"] = True
    finally:
        guest.stop()

    # Use up the last free blocks too, which the guest's own writes rarely reach.
    fillers += fill_data(s.data)
    s.steps.append({"step": "last free blocks of Data used up from outside", "screen": None})
    guest = s.boot()
    try:
        try:
            guest.wait_for(DISPLAY_READY, 120)
            checks["starts with Data completely full"] = True
        except FlowError as error:
            checks["starts with Data completely full"] = False
            s.info["start with Data completely full"] = str(error)
        time.sleep(5)
        s.shot(guest, "boot-data-completely-full", "start with Data completely full")
    finally:
        guest.stop()

    # Free the space from outside (the guest may not start) and check recovery.
    if subprocess.run(["e2fsck", "-fy", str(s.data)], capture_output=True).returncode > 1:
        raise DataError("Data was damaged while it was full")
    debugfs(s.data, *(f"rm {path}" for path in fillers), write=True)
    s.steps.append({"step": "space freed from outside", "screen": None})
    guest = s.boot()
    try:
        guest.wait_for(DISPLAY_READY, 120)
        s.unlock(guest, "unlock-space-freed")
        guest.keys("ret")
        s.shot(guest, "notes-space-freed", "Notes after space was freed")
        s.note(guest, "after cleanup", "saved again")
        s.shot(guest, "notes-saved-again", "note saved after space was freed")
        guest.keys("esc")
        guest.pause()
        sign_out(s, guest, 4, "signed-out-again")
    finally:
        guest.stop()
    last = read_data(s.data)
    for when, data in (("with Data full", full), ("after space was freed", last)):
        kept = data.note("kept note")
        checks[f"earlier note intact {when}"] = (
            kept is not None and kept.body == "kept body" and not kept.deleted)
        checks[f"earlier item intact {when}"] = "kept-item" in data.files
    full_note = full.note("full note")
    s.info["note saved with Data almost full"] = full_note is not None
    checks["note saved with Data full is whole or absent"] = (
        full_note is None or full_note.body == "written when data was almost full")
    again = last.note("after cleanup")
    checks["saving works again after space is freed"] = (
        again is not None and again.body == "saved again")
    return checks


def data_full_start(s: Scenario) -> dict[str, bool]:
    """Data runs out of space between the first session and the next start."""
    checks: dict[str, bool] = {}
    guest = s.boot()
    try:
        s.register(guest)
        s.unlock(guest, "unlock")
        guest.keys("ret")  # Notes
        s.note(guest, "kept note", "kept body", first=True)
        s.shot(guest, "notes-saved", "note saved in the first session")
        guest.keys("esc")
        guest.pause()
        guest.keys("tab")
        guest.pause()
        next_app(guest)  # Files
        guest.keys("n")
        guest.pause()
        guest.type("kept-item")
        guest.keys("ret")
        s.shot(guest, "files-saved", "item saved in the first session")
        guest.keys("esc")
        guest.pause()
        sign_out(s, guest, 2, "signed-out")
    finally:
        guest.stop()
    fillers = fill_data(s.data)
    s.info["Data free blocks after filling"] = free_blocks(s.data)
    s.steps.append({"step": "Data filled from outside", "screen": None})
    for attempt, name in ((1, "Data full"), (2, "space freed")):
        if attempt == 2:
            if subprocess.run(["e2fsck", "-fy", str(s.data)],
                              capture_output=True).returncode > 1:
                raise DataError("Data was damaged while it was full")
            debugfs(s.data, *(f"rm {path}" for path in fillers), write=True)
            s.steps.append({"step": "space freed from outside", "screen": None})
        guest = s.boot()
        try:
            try:
                guest.wait_for(DISPLAY_READY, 120)
                started = True
            except FlowError as error:
                started = False
                s.info[f"start with {name}"] = str(error)
            time.sleep(5)
            s.shot(guest, f"start-{name.replace(' ', '-').lower()}", f"start with {name}")
            if started:
                s.unlock(guest, f"unlock-{attempt}")
                guest.keys("ret")
                s.shot(guest, f"notes-{attempt}", f"Notes after start with {name}")
        finally:
            guest.stop()
        checks[f"starts with {name}"] = started
    view = read_data(s.data)
    kept = view.note("kept note")
    checks["earlier note still on Data"] = (
        kept is not None and kept.body == "kept body" and not kept.deleted)
    checks["earlier item still on Data"] = "kept-item" in view.files
    return checks


SCENARIOS: dict[str, Callable[[Scenario], dict[str, bool]]] = {
    "edits": edits, "power-cut": power_cut, "data-full": data_full,
    "data-full-start": data_full_start,
}


def run_scenario(name: str, bundle: Path, output: Path, locale: str) -> dict:
    s = Scenario(bundle, output, locale)
    s.run.mkdir(mode=0o700, parents=True)
    shutil.copyfile(bundle / "data-template.raw", s.data)
    result: dict = {"scenario": name, "locale": locale, "steps": s.steps,
                    "note": "Scheduled check of main. Not 0.2 release acceptance."}
    try:
        result["checks"] = SCENARIOS[name](s)
        result["passed"] = all(result["checks"].values())
    except (FlowError, DataError, OSError, RuntimeError, TimeoutError) as error:
        result["passed"] = False
        result["error"] = str(error)
    finally:
        # Kept on failure too, to show how far the run got on Data.
        result["seen on Data during the run"] = s.evidence
        result["recorded"] = s.info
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
