#!/usr/bin/env python3
"""Harder user flows on a main-branch Minagi bundle in QEMU.

Each scenario boots a fresh copy of the Data template, drives the guest with
key presses, keeps a PNG of every stage and then reads the Data image itself
(main_image_data.py) to check the saved text. A scenario passes only when the
on-disk text is what the user typed.

Scenarios:
  pointer-sign-out  register and verify Desktop mouse Sign out in one boot.
  home-search-setup  save Home inputs and observe ordinary Files and Home searches.
  home-search-refusals  save refusals of Home's searches, reboot the same Data,
              then undo one and verify that the other stays.
  notes-activity  open an edited note from Home and verify its stored target.
  notes-activity-reboot  reopen the saved Activity target after booting the same Data.
  files-move  duplicate a folder, then move the copy and verify its inode on
              the same Data disk after reopening the app.
  files-delete-confirmation  verify trash rejection and permanent deletion on stopped Data.
  files-search-consent  check trusted Desktop confirmation across Files launches.
  files-search-consent-reboot  repeat trusted confirmation on the same saved Data.
  edits      wrong password then the right one; edit, delete and restore in
             Notes, Calendar and Files; reboot with the same Data.
  power-cut  QEMU is killed 0.05 s after Enter saves a Files item, and again
             once a saved note is on screen; the next boot must unlock and
             keep what was saved before. Whether the first cut came before
             or after the item reached Data is recorded in the steps.
  data-full  Data is filled from outside up to the blocks that app saves may
             not use, then the user tries to save; a save must be refused and
             ext4's reserved blocks must be left for the next start. Then the last blocks are
             used up from outside; each start must reach
             the Desktop, nothing saved before may be lost, and saving must
             work again once space is freed. (The start at 0 free blocks
             does not reach the Desktop today: #1119. It must then show the
             Data full screen.)
  data-full-start
             Data is filled from outside right after the first session; the
             next start must work, must work again once space is freed, and
             the earlier note and item must stay on Data. (The start with
             Data full does not reach the Desktop today: #1119. It must then
             show the Data full screen.)
  data-full-delete
             Data is filled from outside; the next start must reach the
             Desktop, where the user deletes a large item for good in Files
             and saves a new one. The start after that must work and save
             too. Nothing is freed from outside.
  fast-typing
             with 11 notes saved, a note title and body, an event title and a
             Files name are typed at about 14 keys a second, then, after a
             reboot, at about 32 (each part must reach 90% of its rate, and
             QEMU must play each key within the gap so none pile up); one
             new note, event and item must be saved each time, and the text
             must be exactly what was typed (cut at each limit). At 32 the
             text checks fail today (#1128).

To add a scenario, write a function that takes a Scenario and returns a dict
of named checks (True passes), and add it to SCENARIOS.
This is a scheduled check of main, not 0.2 release acceptance.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Callable

from activity_notes_readback import notes_activity_observations, read_stopped_activity
from files_trash_readback import FilesTrashReadback, compare_files_deletion, read_files_trash
from main_image_data import DataError, DataView, read_data, read_data_tree, read_files_inodes, repairs
from main_image_evidence import BUNDLE_FILES, evidence, require_boot_media
from run_main_image_flow import (
    DESKTOP_READY, DISPLAY_READY, FAILURE_MARKERS, REGISTRATION_READY, FlowError, Guest, next_app, scrub_secret,
)
import run_main_image_flow as flow
from run_qemu_child import qmp_command

LOGIN_DENIED = "nagi-init: release Login authentication denied"
# PID 1 logs this only after the screen with the reason was drawn.
DATA_FULL_SHOWN = "nagi-init: startup stop shown reason=data_full"
# PID 1 writes this only when creating a Files item failed because the storage
# was full. Other failures do not write it.
SAVE_REFUSED_FULL = re.compile(
    r"nagi-init: Files found no room for a new item; Data has (\d+) blocks left for app saves\s*$")
# PID 1 reports only fewer blocks than this (LEAST_FOR_A_SAVE).
LEAST_FOR_A_SAVE = 16
# Adding an item from outside may also use a block for the folder or the file's
# block map, so filling can end a little below the limit.
FILL_TOLERANCE = 16


def guard_guest_input(
    send: Callable[..., None], before_input: Callable[[], None] | None,
) -> Callable[..., None]:
    if before_input is None:
        return send

    def guarded_send(*args: str) -> None:
        before_input()
        send(*args)

    return guarded_send


def guard_guest_text(
    guest: Guest, before_key: Callable[[], None] | None,
) -> Callable[[str], None]:
    if before_key is None:
        return guest.type

    keys = guard_guest_input(guest.keys, before_key)

    def type_text(text: str) -> None:
        for char in text:
            keys(flow.qcode(char))

    return type_text


class Scenario:
    def __init__(self, bundle: Path, output: Path, locale: str, *, run: Path | None = None) -> None:
        self.bundle, self.output, self.locale = bundle, output, locale
        self.password = flow.Flow(bundle, output, locale).password
        self.run = output / "run" if run is None else run
        self.data = self.run / "data.raw"
        self.steps: list[dict] = []
        self.evidence: dict[str, bool] = {}  # intermediate steps seen on Data
        self.info: dict[str, object] = {}  # recorded, not judged
        self.boots = 0
        self.data_identity: os.stat_result | None = None

    def record_home_search_stage(self, stage: str) -> None:
        self.info["Home search stage"] = stage

    def verify_data_identity(self) -> None:
        if self.data_identity is not None and not os.path.samestat(
            self.data_identity, self.data.lstat()
        ):
            raise DataError("the original Data copy was replaced")

    def boot(self) -> Guest:
        self.verify_data_identity()
        self.boots += 1
        return Guest(self.bundle, self.run, self.boots)

    def shot(self, guest: Guest, name: str, step: str, *,
             expected_frame: Callable[[bytes], bool] | None = None,
             before_publish: Callable[[], None] | None = None) -> bytes:
        number = len(self.steps) + 1
        extension = "ppm" if expected_frame is not None else "png"
        filename = f"{number:02d}-{name}.{extension}"
        destination = self.output / filename
        if expected_frame is None and before_publish is None:
            image = guest.settle(destination)
        else:
            # QEMU writes each sampled frame. Keep samples outside the
            # evidence directory until the frame and any final check pass.
            with tempfile.TemporaryDirectory(
                prefix="minagi-capture-", dir=self.output.resolve().parent
            ) as scratch:
                pending = Path(scratch) / filename
                image = guest.settle(
                    pending, accept_unchanged=expected_frame is not None, expected_frame=expected_frame,
                )
                if before_publish is not None:
                    before_publish()
                pending.replace(destination)
        capture = {"step": step, "screen": filename}
        if expected_frame is not None:
            capture["sha256"] = hashlib.sha256(image).hexdigest()
        self.steps.append(capture)
        return image

    def register(
        self, guest: Guest, *, before_input: Callable[[], None] | None = None,
        before_publish: Callable[[], None] | None = None,
    ) -> None:
        guest.wait_for(REGISTRATION_READY, 120)
        capture_checks = {"before_publish": before_publish} if before_publish is not None else {}
        self.shot(guest, "language", "language selection", **capture_checks)
        keys = guard_guest_input(guest.keys, before_input)
        type_text = guard_guest_input(guest.type, before_input)
        if self.locale == "ja":
            keys("down")
        keys("ret")
        guest.pause()
        type_text("demo")
        keys("tab")
        type_text(self.password)
        keys("tab")
        type_text(self.password)
        keys("ret")
        guest.pause()

    def unlock(
        self, guest: Guest, name: str, *, before_input: Callable[[], None] | None = None,
        before_publish: Callable[[], None] | None = None,
    ) -> None:
        capture_checks = {"before_publish": before_publish} if before_publish is not None else {}
        self.shot(guest, name, "Unlock", **capture_checks)
        guard_guest_input(guest.type, before_input)(self.password)
        guard_guest_input(guest.keys, before_input)("ret")
        guest.wait_for(DESKTOP_READY, 120)
        self.shot(guest, f"{name}-desktop", "Desktop", **capture_checks)

    def try_start(
        self, guest: Guest, name: str, what: str, *,
        before_input: Callable[[], None] | None = None,
        before_publish: Callable[[], None] | None = None,
    ) -> bool:
        """True when this boot reaches the Desktop after Unlock.

        Otherwise the reason and the screen are recorded and False is
        returned, so the scenario can still check what is on Data.
        """
        capture_checks = {"before_publish": before_publish} if before_publish is not None else {}
        input_checks = {"before_input": before_input} if before_input is not None else {}
        try:
            guest.wait_for(DISPLAY_READY, 120)
            shown = [line for line in guest.lines() if DISPLAY_READY in line]
            if not shown[-1].rstrip().endswith("result=ok"):
                raise FlowError(f"the display did not start: {shown[-1].strip()}")
            self.unlock(guest, name, **input_checks, **capture_checks)
            return True
        except FlowError as error:
            self.info[f"start {what}"] = str(error)
            time.sleep(5)
            try:
                self.shot(guest, f"{name}-not-started", f"start {what}: no Desktop", **capture_checks)
            except (OSError, RuntimeError, TimeoutError):
                pass  # QEMU itself has stopped; the serial log tells why
            return False

    def cut(self, guest: Guest, step: str) -> None:
        """Switch the guest off like a pulled plug: no flush, no shutdown.

        Writes the guest had already handed to the virtual disk reach the
        image (QEMU uses the host page cache); writes still in the guest's
        own cache are lost, as on a real power cut.
        """
        guest.process.kill()
        guest.process.wait()
        self.steps.append({"step": f"power cut: {step}", "screen": None})

    def note(self, guest: Guest, title: str, body: str, first: bool = False, *,
             before_input: Callable[[], None] | None = None) -> None:
        keys = guard_guest_input(guest.keys, before_input)
        type_text = guard_guest_text(guest, before_input)
        keys("ret" if first else "n")
        guest.pause()
        type_text(title)
        keys("ret")
        guest.pause()
        keys("tab")
        guest.pause()
        type_text(body)
        keys("ret")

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

    def replace(self, guest: Guest, old: str, new: str, *,
                before_input: Callable[[], None] | None = None) -> None:
        """Erase a prefilled field and type a new value."""
        guard_guest_input(guest.keys, before_input)(*["backspace"] * len(old))
        guard_guest_input(guest.type, before_input)(new)


def files_move(s: Scenario) -> dict[str, bool]:
    source = "z-m23-source"
    copy = f"{source} copy"
    parent = "a-m23-destination"
    moved = f"{parent}/{copy}"

    def open_files(guest: Guest) -> None:
        guest.keys("ret")  # Notes
        s.shot(guest, "notes", "Notes opened")
        guest.keys("esc")
        guest.pause()
        next_app(guest)
        s.shot(guest, "calendar", "Calendar opened")
        guest.keys("esc")
        guest.pause()
        next_app(guest)
        s.shot(guest, "files", "Files opened")

    guest = s.boot()
    try:
        s.register(guest)
        s.unlock(guest, "unlock")
        open_files(guest)
        for name in (parent, source):
            guest.keys("n")
            guest.pause()
            guest.type(name)
            guest.keys("ret")
            guest.pause()
        guest.keys("end")
        guest.pause()
        guest.keys("d")
        s.shot(guest, "files-duplicate", "Folder duplicated with the Files shortcut")
    finally:
        guest.stop()

    before_view = read_files_inodes(s.data, (parent,))
    before = before_view.entries
    if source not in before or copy not in before or before[source] == before[copy] or moved in before:
        return {"M23.01 duplicate materialized as a separate directory": False}
    guest = s.boot()
    try:
        guest.wait_for(DISPLAY_READY, 120)
        s.unlock(guest, "unlock-after-duplicate")
        open_files(guest)
        guest.keys("end")  # The copy sorts last in the fresh root listing.
        guest.pause()
        guest.keys("m")
        guest.pause()
        guest.type(parent)
        guest.keys("ret")
        s.shot(guest, "files-move", "Duplicate moved to the destination folder")
        guest.keys("home")
        guest.pause()
        guest.keys("ret")
        s.shot(guest, "files-move-reopen", "Destination folder reopened")
    finally:
        guest.stop()

    after_view = read_files_inodes(s.data, (parent,))
    after = after_view.entries
    same_volume = after_view.filesystem_uuid == before_view.filesystem_uuid
    same_root = same_volume and after_view.profile_root == before_view.profile_root
    return {
        "M23.01 duplicate materialized as a separate directory": True,
        "M23.03 reboot reopens the same Files filesystem": same_volume,
        "M23.03 reboot reopens the same Files owner root": same_root,
        "M23.01 move changes the directory location": (
            same_root and copy not in after and moved in after and after.get(source) == before[source]
        ),
        "M23.03 same-volume move retains the owner inode": (
            same_root and copy not in after and after.get(moved) == before[copy]
        ),
    }


def desktop_ascii_glyphs() -> dict[str, tuple[int, ...]]:
    source = Path(__file__).resolve().parents[2] / "user/nagi-init/src"
    fallbacks = (source / "font_japanese_generated.rs").read_text().split(
        "const ASCII_FALLBACK_GLYPHS:", 1
    )[1].split("];", 1)[0]
    primary_declaration = (source / "font.rs").read_text().split("static NAGI_FONT_GLYPHS:", 1)[1]
    # The nested array type includes "];" before the initializer begins.
    primary = primary_declaration.split(" = [", 1)[1].split("];", 1)[0]
    def hex_values(rows: str) -> tuple[int, ...]:
        return tuple(int(row, 16) for row in re.findall(r"0x[0-9a-f]+", rows))

    glyphs = {
        chr(int(character, 16)): hex_values(rows)
        for character, rows in re.findall(r"\(\s*(0x[0-9a-f]+),\s*\[([^\]]+)\]", fallbacks)
    }
    glyphs.update({
        character: hex_values(rows)
        for character, rows in re.findall(r"\[b'([^'])',\s*([^\]]+)\]", primary)
    })
    return glyphs


def files_delete_prompt(
    frame: bytes, glyphs: dict[str, tuple[int, ...]], target: str, *, approve: bool,
) -> bool:
    pixel = flow.l9_surface_pixels(frame)
    if pixel is None:
        return False
    left = 156 if approve else 28
    focus = bytes((0, 116, 108))
    if not (
        all(pixel(x, y) == focus for x in range(left, left + 116) for y in (163, 186))
        and all(pixel(x, y) == focus for x in (left, left + 115) for y in range(163, 187))
    ):
        return False
    return desktop_caption(pixel, glyphs, target, left=18, right=302, top=43)


def desktop_caption(
    pixel: Callable[[int, int], bytes], glyphs: dict[str, tuple[int, ...]],
    target: str, *, left: int, right: int, top: int,
) -> bool:
    paper = bytes((255, 255, 255))
    ink = bytes((25, 37, 43))
    # Require trailing paper as well, to reject a longer label with this prefix.
    for row in range(7):
        for x in range(left, right):
            cell, column = divmod(x - left, 7)
            marked = cell < len(target) and column < 6 and glyphs[target[cell]][row] & (
                1 << (5 - column)
            )
            if pixel(x, top + row) != (ink if marked else paper):
                return False
    return True


FILES_DELETE_STAGES = (
    "files_opened",
    "fixtures_created",
    "fixtures_seeded",
    "fixtures_trashed",
    "initial_trash_verified",
    "denial_prompt_verified",
    "denial_answer_sent",
    "denial_readback_verified",
    "approval_prompt_verified",
    "approval_focus_verified",
    "approval_answer_sent",
    "approval_readback_compared",
)


def files_delete_confirmation(s: Scenario) -> dict[str, bool]:
    target, sibling = "target", "keep"
    glyphs = desktop_ascii_glyphs()

    def completed(stage: str) -> None:
        s.info["deletion stage"] = stage

    def open_files(guest: Guest) -> None:
        guest.keys("ret")  # Notes
        s.shot(guest, "notes", "Notes opened")
        guest.keys("esc")
        guest.pause()
        next_app(guest)
        s.shot(guest, "calendar", "Calendar opened")
        guest.keys("esc")
        guest.pause()
        next_app(guest)
        s.shot(guest, "files", "Files opened")

    guest = s.boot()
    try:
        s.register(guest)
        s.unlock(guest, "unlock")
        open_files(guest)
        completed("files_opened")
        for name in (target, sibling):
            guest.keys("n")
            guest.pause()
            guest.type(name)
            guest.keys("ret")
            s.shot(guest, f"fixture-{name}", "Fixture folder created in Files")
    finally:
        guest.stop()
    s.verify_data_identity()
    completed("fixtures_created")
    seed_files_deletion_bodies(s.data)
    completed("fixtures_seeded")

    guest = s.boot()
    try:
        guest.wait_for(DISPLAY_READY, 120)
        s.unlock(guest, "unlock-trash")
        open_files(guest)
        for step in ("trash-1", "trash-2"):
            guest.keys("home")
            guest.pause()
            guest.keys("delete")
            s.shot(guest, step, "Moved a fixture folder to the trash")
    finally:
        guest.stop()
    s.verify_data_identity()
    completed("fixtures_trashed")
    before = read_files_trash(s.data)
    if {target, sibling} & before.root_names or set(before.entries) != {target, sibling} or any(
        before.entries[name].body_sha256 != hashlib.sha256(body).digest()
        for name, body in FILES_DELETE_BODIES.items()
    ):
        raise FlowError("both seeded directories must reach the trash with their original bytes")

    completed("initial_trash_verified")

    def confirm(step: str, *, approve: bool, position: int) -> FilesTrashReadback:
        guest = s.boot()
        try:
            guest.wait_for(DISPLAY_READY, 120)
            s.unlock(guest, f"unlock-{step}")
            open_files(guest)
            guest.keys("t")
            s.shot(guest, f"{step}-trash", "Files trash opened")
            guest.keys("end" if position else "home")
            guest.pause()
            guest.keys("delete")
            s.shot(guest, f"{step}-confirm", "Trusted Files permanent deletion confirmation")
            if not files_delete_prompt(guest.ppm_frame(), glyphs, target, approve=False):
                raise FlowError("expected the selected target on the trusted confirmation")
            completed("approval_prompt_verified" if approve else "denial_prompt_verified")
            if approve:
                guest.keys("tab")
                s.shot(guest, f"{step}-focused", "Permanent deletion approval focused")
                if not files_delete_prompt(guest.ppm_frame(), glyphs, target, approve=True):
                    raise FlowError("expected approval focus for the same target")
                completed("approval_focus_verified")
            guest.keys("ret" if approve else "esc")
            s.shot(guest, f"{step}-returned", "Returned to Files after confirmation")
            completed("approval_answer_sent" if approve else "denial_answer_sent")
        finally:
            guest.stop()
        s.verify_data_identity()
        return read_files_trash(s.data)

    denied = confirm("denied", approve=False, position=list(before.entries).index(target))
    if denied != before:
        raise FlowError("denial changed the stopped Files trash")
    completed("denial_readback_verified")
    deleted = confirm("approved", approve=True, position=list(denied.entries).index(target))
    checks = compare_files_deletion(before, denied, deleted, target, sibling)
    completed("approval_readback_compared")
    return checks


def files_search_prompt(frame: bytes, *, allow_focused: bool = False) -> bool:
    pixel = flow.l9_surface_pixels(frame)
    if pixel is None:
        return False
    # The production Desktop uses a white surface, capability caption and
    # a 116x24 focus outline around exactly one of the two search buttons.
    focused, unfocused = (156, 28) if allow_focused else (28, 156)
    focus = bytes((0, 116, 108))
    paper = bytes((255, 255, 255))
    ink = bytes((25, 37, 43))
    return (
        all(pixel(x, y) == focus for x in range(focused, focused + 116) for y in (105, 128))
        and all(pixel(x, y) == focus for x in (focused, focused + 115) for y in range(105, 129))
        and all(pixel(x, 105) == paper for x in range(unfocused, unfocused + 116))
        and all(pixel(x, y) == paper for x, y in ((0, 0), (310, 80), (310, 180)))
        and any(pixel(x, y) == ink for x in range(28, 160) for y in range(80, 92))
    )


def home_search_permission_prompt(
    frame: bytes, glyphs: dict[str, tuple[int, ...]], target: str,
    *, allow_focused: bool = False,
) -> bool:
    if not files_search_prompt(frame, allow_focused=allow_focused):
        return False
    pixel = flow.l9_surface_pixels(frame)
    return pixel is not None and desktop_caption(
        pixel, glyphs, target, left=28, right=302, top=49,
    )


def files_ascii_glyphs() -> dict[str, tuple[int, ...]]:
    # The Files surface uses this same tracked 7x9, MSB-first ASCII table.
    font = Path(__file__).resolve().parents[2] / "user/nagi-init/src/font_japanese_generated.rs"
    table = font.read_text().split("const APP_SMALL_ASCII_GLYPHS_7X9:", 1)[1].split("];", 1)[0]
    return {
        chr(int(character, 16)): tuple(int(row, 16) for row in re.findall(r"0x[0-9a-f]+", rows))
        for character, rows in re.findall(r"\(\s*(0x[0-9a-f]+),\s*\[([^\]]+)\]", table)
    }


def files_search_caption(
    pixel: Callable[[int, int], bytes],
    glyphs: dict[str, tuple[int, ...]],
    text: str,
    top: int,
    *,
    full_row: bool = False,
) -> bool:
    ink = bytes((77, 94, 101))
    canvas = bytes((243, 247, 247))
    width = 308 if full_row else len(text) * 7
    for row in range(9):
        expected = [
            ink if glyphs[character][row] & (1 << (6 - column)) else canvas
            for character in text for column in range(7)
        ]
        expected.extend([canvas] * (width - len(expected)))
        if any(pixel(6 + column, top + row) != color for column, color in enumerate(expected)):
            return False
    return True


# At 320x200 the Files overlay grows upward by 12 pixels per result.
# These heading positions are for one result and the 40px or 20px pointer strip.
FILES_SEARCH_LEGACY_HEADING = 134
FILES_SEARCH_TOOLBAR_HEADING = 154
FILES_SEARCH_ROW_HEIGHT = 12
FILES_SEARCH_MAX_VISIBLE_ROWS = 7


def files_search_headings(result_count: int) -> tuple[int, int]:
    offset = (1 - result_count) * FILES_SEARCH_ROW_HEIGHT
    return FILES_SEARCH_LEGACY_HEADING + offset, FILES_SEARCH_TOOLBAR_HEADING + offset


def files_search_match(
    pixel: Callable[[int, int], bytes], glyphs: dict[str, tuple[int, ...]],
    target: str, heading: int, *, additional_rows: tuple[str, ...] = (),
) -> bool:
    return files_search_caption(pixel, glyphs, "Top search results", heading, full_row=True) and all(
        files_search_caption(
            pixel, glyphs, row, heading + number * FILES_SEARCH_ROW_HEIGHT, full_row=True,
        )
        for number, row in enumerate((target, *additional_rows), 1)
    )


def files_search_ranked_reply(
    frame: bytes, glyphs: dict[str, tuple[int, ...]], rows: tuple[str, ...],
) -> bool:
    pixel = flow.l9_surface_pixels(frame)
    return pixel is not None and any(
        files_search_match(pixel, glyphs, rows[0], heading, additional_rows=rows[1:])
        for heading in files_search_headings(len(rows))
    )


def files_search_results_dismissed(frame: bytes, glyphs: dict[str, tuple[int, ...]]) -> bool:
    pixel = flow.l9_surface_pixels(frame)
    return pixel is not None and not (
        any(
            files_search_caption(pixel, glyphs, "No matching files or folders", heading, full_row=True)
            for heading in files_search_headings(0)
        )
        or any(
            files_search_caption(pixel, glyphs, "Top search results", heading, full_row=True)
            for count in range(1, FILES_SEARCH_MAX_VISIBLE_ROWS + 1)
            for heading in files_search_headings(count)
        )
    )


def files_search_reply(
    frame: bytes, glyphs: dict[str, tuple[int, ...]], *, target: str | None = None,
    denied: bool = False,
) -> bool:
    if target is not None:
        return files_search_ranked_reply(frame, glyphs, (target,))
    pixel = flow.l9_surface_pixels(frame)
    if pixel is None:
        return False
    if denied:
        # A denial dismisses results and retains the ordinary pointer strip.
        return files_search_caption(
            pixel, glyphs, "You do not have permission", FILES_SEARCH_LEGACY_HEADING + 12
        )
    return any(
        files_search_caption(pixel, glyphs, "No matching files or folders", heading, full_row=True)
        for heading in files_search_headings(0)
    )


FILES_SEARCH_OBSERVATIONS = (
    "The deny prompt closed before any retry",
    "The Allow Once prompt closed before any retry",
)


def files_search_consent(s: Scenario) -> dict[str, bool]:
    target = "m23-seed"
    renamed = "m23-renamed"
    glyphs = files_ascii_glyphs()
    guest = s.boot()

    def submit(query: str) -> None:
        guest.keys("f3")
        guest.pause()
        guest.type(query)
        guest.pause()
        guest.keys("ret")

    def observe_prompt(stage: str, *, allow_focused: bool = False) -> None:
        s.shot(guest, stage, "Trusted Files search confirmation")
        if not files_search_prompt(guest.ppm_frame(), allow_focused=allow_focused):
            raise FlowError(f"did not observe the expected search confirmation at {stage}")

    def observe_prompt_closed(stage: str, observation: str) -> None:
        s.shot(guest, stage, "Checked whether the trusted confirmation closed")
        frame = guest.ppm_frame()
        closed = (
            flow.l9_surface_pixels(frame) is not None
            and not files_search_prompt(frame)
            and not files_search_prompt(frame, allow_focused=True)
        )
        s.info[observation] = closed
        if not closed:
            raise FlowError(f"trusted search confirmation did not close at {stage}")

    def reopen(stage: str) -> None:
        guest.keys("esc")
        s.shot(guest, stage + "-desktop", "Files closed")
        guest.keys("ret")  # Desktop retains the Files tile selection.
        s.shot(guest, stage + "-files", "Files reopened")

    def result(stage: str) -> bytes:
        s.shot(guest, stage, "Files search reply")
        ppm = guest.ppm_frame()
        if files_search_prompt(ppm) or files_search_prompt(ppm, allow_focused=True):
            raise FlowError(f"unexpected search confirmation at {stage}")
        return ppm

    try:
        s.register(guest)
        s.unlock(guest, "unlock")
        guest.keys("ret")
        s.shot(guest, "notes", "Notes opened")
        guest.keys("esc")
        guest.pause()
        next_app(guest)
        s.shot(guest, "calendar", "Calendar opened")
        guest.keys("esc")
        guest.pause()
        next_app(guest)
        s.shot(guest, "files", "Files opened")
        guest.keys("n")
        guest.pause()
        guest.type(target)
        guest.keys("ret")
        s.shot(guest, "search-fixture", "Search fixture created")

        submit(target)
        observe_prompt("search-deny")
        guest.keys("esc")
        observe_prompt_closed("after-deny", FILES_SEARCH_OBSERVATIONS[0])
        submit(target)
        denied = result("search-denied")

        reopen("after-denial")
        submit(target)
        observe_prompt("search-allow")
        guest.keys("tab")
        observe_prompt("search-allow-focused", allow_focused=True)
        guest.keys("ret")
        observe_prompt_closed("after-allow-once", FILES_SEARCH_OBSERVATIONS[1])
        submit(target)
        matched = result("search-match")
        submit("m23-no-match")
        unmatched = result("search-no-match")
        submit(target)
        repeated = result("search-match-repeated")

        guest.keys("home", "f2")
        guest.pause()
        s.replace(guest, target, renamed)
        guest.keys("ret")
        s.shot(guest, "search-fixture-renamed", "Renamed the fixture through Files")
        submit(target)
        old_name = result("search-old-name")
        submit(renamed)
        new_name = result("search-new-name")

        guest.keys("home", "delete")
        s.shot(guest, "search-fixture-trashed", "Moved the renamed fixture to the trash")
        submit(renamed)
        trashed = result("search-trashed")
        guest.keys("t")
        s.shot(guest, "search-fixture-trash", "Opened Files trash")
        guest.keys("ret")  # The one fixture is selected.
        s.shot(guest, "search-fixture-restored", "Restored the renamed fixture")
        guest.keys("t")
        guest.pause()
        submit(renamed)
        restored = result("search-restored")

        restored_pixels = flow.l9_surface_pixels(restored)
        if restored_pixels is not None and files_search_match(
            restored_pixels, glyphs, renamed, FILES_SEARCH_TOOLBAR_HEADING
        ):
            guest.keys("esc")
            s.shot(guest, "after-allow-search-dismissed", "Files returned to its list")
        reopen("after-allow")
        submit(renamed)
        observe_prompt("search-new-launch")
        guest.keys("esc")
        return {
            "M23.06 the dismissed search shows denial": files_search_reply(denied, glyphs, denied=True),
            "M23.06 allowed search displays the fixture in the result row": (
                files_search_reply(matched, glyphs, target=target)
            ),
            "M23.06 the nonmatching authorized query shows no results": files_search_reply(
                unmatched, glyphs
            ),
            "M23.06 the authorized match repeats without another prompt": (
                files_search_reply(repeated, glyphs, target=target)
            ),
            "M23.06 allow-once does not carry across Files launches": True,
            "M19.03 search follows the new name and drops the old name": (
                files_search_reply(old_name, glyphs)
                and files_search_reply(new_name, glyphs, target=renamed)
            ),
            "M19.03 search excludes the trashed folder": files_search_reply(trashed, glyphs),
            "M19.03 search finds the restored folder": (
                files_search_reply(restored, glyphs, target=renamed)
            ),
        }
    finally:
        guest.stop()


FILES_REBOOT_PHASES = ("initial_boot", "same_data_reboot")
FILES_REBOOT_FRAME_STAGES = ("confirm", "allow-focused", "confirm-closed", "match")


def files_search_consent_reboot(s: Scenario) -> dict[str, bool]:
    """Require fresh trusted consent after rebooting the same Data copy."""
    if s.locale != "en":
        raise FlowError("Files consent reboot uses the existing English pixel witnesses")
    target = "m23-reboot"
    glyphs = files_ascii_glyphs()
    media = {}
    frame_digests = {}

    def require_frame(guest: Guest, stage: str, predicate) -> None:
        try:
            frame = s.shot(guest, stage, "Files reboot consent evidence", expected_frame=predicate)
        except FlowError as error:
            raise FlowError(f"missing Files consent reboot evidence at {stage}") from error
        frame_digests[stage] = hashlib.sha256(frame).hexdigest()

    def submit(guest: Guest) -> None:
        guest.keys("f3")
        guest.pause()
        guest.type(target)
        guest.pause()
        guest.keys("ret")

    def allow_and_observe_match(guest: Guest, phase: str) -> None:
        submit(guest)
        require_frame(guest, phase + "-confirm", files_search_prompt)
        guest.keys("tab")
        require_frame(guest, phase + "-allow-focused",
                      lambda frame: files_search_prompt(frame, allow_focused=True))
        guest.keys("ret")
        require_frame(guest, phase + "-confirm-closed", lambda frame: (
            flow.l9_surface_pixels(frame) is not None
            and not files_search_prompt(frame)
            and not files_search_prompt(frame, allow_focused=True)
        ))
        submit(guest)
        require_frame(guest, phase + "-match",
                      lambda frame: files_search_reply(frame, glyphs, target=target))

    initial_identity = None
    for phase in FILES_REBOOT_PHASES:
        guest = s.boot()
        try:
            media[phase] = guest.boot_media(s.bundle)
            if phase == "initial_boot":
                s.register(guest)
            else:
                guest.wait_for(DISPLAY_READY, 120)
            s.unlock(guest, phase + "-unlock")
            guest.keys("tab")  # From the default Notes tile to Calendar.
            guest.pause()
            next_app(guest)  # Then to Files, using the existing app input path.
            s.shot(guest, phase + "-files", "Files opened")
            if phase == "initial_boot":
                guest.keys("n")
                guest.pause()
                guest.type(target)
                guest.keys("ret")
                s.shot(guest, "reboot-search-fixture", "Created the search fixture")
            allow_and_observe_match(guest, phase)
        finally:
            guest.stop()
        if guest.process.returncode != 0:
            raise FlowError(f"{phase} did not stop cleanly (exit {guest.process.returncode})")
        s.verify_data_identity()
        stopped_data = read_files_inodes(s.data, ())
        fixture_inode = stopped_data.entries.get(target)
        if fixture_inode is None:
            raise DataError("Files consent reboot fixture is missing from stopped Data")
        identity = (stopped_data.filesystem_uuid, stopped_data.profile_root, fixture_inode)
        if initial_identity is None:
            initial_identity = identity
        elif identity != initial_identity:
            raise DataError("Files consent reboot fixture identity changed")
    require_boot_media(media)
    s.info["Files consent reboot media"] = media
    s.info["Files consent reboot frames"] = frame_digests
    return {
        "M23.06 the same saved folder needs fresh consent after reboot": True,
        "M23.06 the saved folder is visible after fresh consent": True,
    }


def edits(s: Scenario) -> dict[str, bool]:
    checks: dict[str, bool] = {}
    original_record: tuple[str, int, tuple[str | None, ...]] | None = None

    def observe_original_note(view: DataView) -> bool:
        nonlocal original_record
        original = view.note("draft title")
        if original is None or original.deleted or original.body != "first body":
            return False
        object_id = next(key for key, note in view.notes.items() if note is original)
        revisions = tuple(view.history.get(object_id, ()))
        digests = tuple(note.stored_record_sha256 for note in revisions)
        if not digests or None in digests or digests[-1] != original.stored_record_sha256:
            return False
        original_record = (object_id, original.revision, digests)
        return True

    guest = s.boot()
    try:
        s.register(guest)
        unlock_frame = s.shot(guest, "unlock", "Unlock after registration")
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
        s.peek("original note saved before the edit", observe_original_note)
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
        frame = s.shot(guest, "signed-out", "screen after sign-out request")
        checks["signed out before reboot"] = bool(unlock_frame) and frame == unlock_frame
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
    revisions_unchanged = False
    if original_record is not None and edited is not None:
        object_id, original_revision, old_digests = original_record
        saved_revisions = view.history.get(object_id, [])
        revisions_unchanged = (
            view.notes.get(object_id) is edited and not edited.deleted
            and edited.revision > original_revision
            and edited.stored_record_sha256 is not None and bool(saved_revisions)
            and saved_revisions[-1].stored_record_sha256 == edited.stored_record_sha256
            and tuple(note.stored_record_sha256 for note in saved_revisions[:len(old_digests)])
            == old_digests
        )
    restored = view.note("restore note")
    gone = view.note("gone note")
    checks.update({
        "note title and body edited": edited is not None and edited.body == "edited body"
        and not edited.deleted and view.note("draft title") is None,
        "original note revisions unchanged after edit and reboot": revisions_unchanged,
        # A restore counts only if Data showed the move to the trash first.
        "restored note kept": restored is not None and not restored.deleted
        and any(note.deleted for note in view.revisions("restore note"))
        and s.evidence.get("note moved to the trash before the restore") is True,
        "deleted note stays in the trash": gone is not None and gone.deleted,
        "event edited": view.event("Moved event!") and not view.event("first event"),
        "deleted event gone": not view.event("cancel event")
        and s.evidence.get("event saved before it was deleted") is True,
        "item renamed": "z-renamed" in view.files and "c-rename-me" not in view.files,
        "restored item kept": "a-restore" in view.files
        and s.evidence.get("a-restore moved to the trash") is True,
        "deleted item in the trash": "0-trash" not in view.files and len(view.trash) == 1
        and s.evidence.get("0-trash created before it was moved to the trash") is True
        and s.evidence.get("0-trash moved to the trash") is True,
    })
    s.info["Files trash entries at the end"] = sorted(view.trash)
    s.info["e2fsck repairs"] = view.repairs
    checks["no file system damage after edits"] = not view.repairs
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
        # Enter, then the plug at once: no wait for the key to be handled.
        qmp_command(guest.socket, "send-key", 5,
                    arguments={"keys": [{"type": "qcode", "data": "ret"}], "hold-time": 60})
        time.sleep(0.05)
        s.cut(guest, "0.05 s after Enter saves a new Files item")
    finally:
        guest.stop()
    view = read_data(s.data)
    s.info["after cut right after Enter: fsck exit"] = view.fsck
    landed = "cut-item" in view.files
    s.info["after cut right after Enter: cut-item on disk"] = landed
    # Whether the cut came before or after the guest wrote the item varies
    # from run to run; both must leave earlier work intact.
    s.steps.append({"step": "after the first cut, cut-item was " +
                    ("on Data (the save finished)" if landed else
                     "not on Data (the cut came first)"), "screen": None})

    guest = s.boot()
    try:
        guest.wait_for(DISPLAY_READY, 120)
        s.unlock(guest, "unlock-after-cut-1")
        checks["unlocks after a cut right after Enter"] = True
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
    for when, data in (("after a cut right after Enter", first),
                       ("after a cut just after a save", view), ("at the end", last)):
        s.info[f"e2fsck repairs {when}"] = data.repairs
        checks[f"no file system damage {when}"] = not data.repairs
        kept = data.note("kept note")
        checks[f"earlier note intact {when}"] = (
            kept is not None and kept.body == "kept body" and not kept.deleted)
        checks[f"earlier event intact {when}"] = data.event("kept event")
        checks[f"earlier item intact {when}"] = "kept-item" in data.files
    checks["Files item on Data after first cut stays saved"] = (
        not landed or ("cut-item" in view.files and "cut-item" in last.files)
    )
    last_cut_note = last.note("cut note")
    checks["note cut after saving is whole or absent"] = all(
        note is None or (note.body == "cut body" and not note.deleted)
        for note in (cut_note, last_cut_note)
    )
    checks["note on Data after second cut stays saved"] = (
        cut_note is None or last_cut_note == cut_note
    )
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
        offline_fsck(copy, "during free block measurement")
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


def offline_fsck(image: Path, when: str) -> list[str]:
    """e2fsck the image itself while the guest is off; return its repairs.

    It replays the journal, as the kernel would at the next mount, so that
    debugfs can change the image safely. Anything it repairs beyond that is
    returned, so a scenario can fail on damage instead of having it fixed
    silently before the next boot.
    """
    done = subprocess.run(["e2fsck", "-fy", str(image)], capture_output=True, text=True)
    if done.returncode > 1:
        raise DataError(f"Data was damaged {when} (e2fsck exit {done.returncode})")
    return repairs(done.stdout)


FILES_DELETE_BODIES = {"target": b"delete-me", "keep": b"keep-me"}


def seed_files_deletion_bodies(image: Path) -> None:
    """Add witness bytes to two empty directories created by normal Files input.

    The caller owns the stopped synthetic Data image. The Files reservation and
    trash state stay untouched so the later guest enters through the owner.
    """
    root = ""
    owners: dict[str, tuple[str, str]] = {}

    def read_owners(copy: Path) -> None:
        nonlocal root
        root, _, _ = files_root(copy)
        if not re.fullmatch(r"/profile-files-v1/profile_[A-Za-z0-9_-]{1,128}/root", root):
            raise DataError("invalid Files deletion fixture root")
        for line in debugfs(copy, f"ls -p {root}").splitlines():
            entry = re.fullmatch(r"/[1-9][0-9]*/04[0-7]{4}/([0-9]+)/([0-9]+)/([^/]+)//", line)
            if entry and entry[3] in FILES_DELETE_BODIES:
                if entry[3] in owners:
                    raise DataError("duplicate Files deletion fixture folder")
                owners[entry[3]] = (entry[1], entry[2])
        if owners.keys() != FILES_DELETE_BODIES.keys():
            raise DataError("could not read the owners of the Files deletion fixture folders")

    # Replay only on the verification copy until both folders are validated.
    # The private profile directory and the app's Files folders have different owners.
    with read_data_tree(image, validate_image=read_owners) as (tree, _, fixed):
        if fixed:
            raise DataError("damaged Data before Files fixture preparation")
        fixture_root = tree / root.lstrip("/")
        for name in FILES_DELETE_BODIES:
            directory = fixture_root / name
            if directory.is_symlink() or not directory.is_dir() or any(directory.iterdir()):
                raise DataError("Files deletion needs two empty directories")
    if offline_fsck(image, "before Files deletion fixture preparation"):
        raise DataError("damaged Data before Files fixture preparation")
    with tempfile.TemporaryDirectory(prefix="minagi-delete-seed-") as scratch:
        for name, body in FILES_DELETE_BODIES.items():
            uid, gid = owners[name]
            source = Path(scratch) / name
            source.write_bytes(body)
            nested = f"{root}/{name}/nested"
            witness = f"{nested}/proof.txt"
            debugfs(
                image,
                f"mkdir {nested}", f"sif {nested} uid {uid}", f"sif {nested} gid {gid}",
                f"sif {nested} mode 040700", f'write "{source}" {witness}',
                f"sif {witness} uid {uid}", f"sif {witness} gid {gid}",
                f"sif {witness} mode 0100600", write=True,
            )
    # debugfs can exit successfully even if an individual command failed.
    with read_data_tree(image) as (tree, _, fixed):
        fixture_root = tree / root.lstrip("/")
        if fixed or any(
            (fixture_root / name / "nested" / "proof.txt").read_bytes() != body
            for name, body in FILES_DELETE_BODIES.items()
        ):
            raise DataError("Files deletion fixture did not persist")


def fill_data(image: Path, keep_free: int = 0) -> tuple[list[str], list[str]]:
    """Use up the free blocks of Data with large Files items, from outside the guest.

    The guest is off. The items belong to the profile, as if the user had
    copied big files in, so the guest can also delete them. Fails unless at
    most keep_free blocks are left. Returns the items' paths and what e2fsck
    repaired first.
    """
    fixed = offline_fsck(image, "before it was filled")
    root, uid, gid = files_root(image)
    taken = set(debugfs(image, f"ls {root}").split())
    added: list[str] = []
    with tempfile.TemporaryDirectory(prefix="minagi-fill-") as scratch:
        last = None
        while (free := free_blocks(image)) > keep_free and free != last:
            last = free
            blocks = max(1, free - keep_free - 64) if not added else 1
            source = Path(scratch) / "chunk"
            source.write_bytes(b"Z" * blocks * 4096)
            number = 1
            while f"large-archive-{number:02d}" in taken:
                number += 1
            taken.add(f"large-archive-{number:02d}")
            target = f"{root}/large-archive-{number:02d}"
            log = debugfs(image, f"write {source} {target}", f"sif {target} uid {uid}",
                          f"sif {target} gid {gid}", f"sif {target} mode 0100600", write=True)
            if "already exists" in log:
                raise DataError(f"could not add {target}: {log.strip()}")
            added.append(target)
            if "Could not allocate" in log or "No free space" in log:
                break
    free = free_blocks(image)
    if free > keep_free:
        raise DataError(f"Data still has {free} free blocks after filling; "
                        f"the scenario needs at most {keep_free}")
    return added, fixed


def free_space(image: Path, fillers: list[str]) -> list[str]:
    """Remove the items fill_data added; return what e2fsck repaired first."""
    fixed = offline_fsck(image, "while it was full")
    debugfs(image, *(f"rm {path}" for path in fillers), write=True)
    return fixed


def reserved_blocks(image: Path) -> int:
    header = subprocess.run(["dumpe2fs", "-h", str(image)], capture_output=True, text=True,
                            check=True).stdout
    return int(re.search(r"^Reserved block count:\s+(\d+)", header, re.M).group(1))


def ext4_internal_reserve(image: Path) -> int:
    """Blocks the kernel refuses even to root: 2%, at most 4096."""
    header = subprocess.run(["dumpe2fs", "-h", str(image)], capture_output=True, text=True,
                            check=True).stdout
    return min(int(re.search(r"^Block count:\s+(\d+)", header, re.M).group(1)) // 50, 4096)


def sign_out(s: Scenario, guest: Guest, tabs: int, name: str) -> None:
    guest.keys(*["tab"] * tabs)
    guest.pause()
    guest.keys("ret")
    s.shot(guest, name, "signed out")


def says_data_is_full(guest: Guest) -> bool:
    """True when this boot stopped and put the Data full reason on screen."""
    return any(line.endswith(DATA_FULL_SHOWN) for line in guest.lines())


def blocks_left_at_refused_save(guest: Guest) -> int | None:
    """What PID 1 reported for a new Files item that Data had no room for."""
    for line in guest.lines():
        if found := SAVE_REFUSED_FULL.search(line):
            return int(found[1])
    return None


def data_full(s: Scenario) -> dict[str, bool]:
    """Data is filled from outside up to the blocks that app saves may not use,
    then the user tries to save a note and a few Files items."""
    checks: dict[str, bool] = {}
    repaired: list[str] = []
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
    reserved = reserved_blocks(s.data)
    limit = reserved + ext4_internal_reserve(s.data)
    fillers, fixed = fill_data(s.data, keep_free=limit)
    repaired += fixed
    filled_to = free_blocks(s.data)
    s.info["Data blocks reserved by ext4"] = reserved
    s.info["Data free blocks at the limit of app saves"] = limit
    s.info["Data free blocks after filling"] = filled_to
    checks["Data was filled just to the limit of app saves"] = (
        limit - FILL_TOLERANCE <= filled_to <= limit)
    s.steps.append({"step": f"Data filled from outside with {len(fillers)} large Files items",
                    "screen": None})

    left_at_refusal = None
    guest = s.boot()
    try:
        started = s.try_start(guest, "unlock-almost-full", "with Data almost full")
        checks["starts with Data almost full"] = started
        if started:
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
            left_at_refusal = blocks_left_at_refused_save(guest)
            guest.keys("esc")
            guest.pause()
            sign_out(s, guest, 2, "signed-out-full")
    finally:
        guest.stop()
    full = read_data(s.data)
    repaired += full.repairs
    used_up = free_blocks_after_run(s.data)
    s.info["Data free blocks after saving while full"] = used_up
    saved_files = {name for name in full.files if name.startswith("full-item-")}
    s.info["Files items saved while full"] = sorted(saved_files)
    # Before the start reserve, saves could use these blocks too, and the next
    # start then had none (#1119).
    checks["the user's saves leave the reserved blocks"] = used_up >= reserved
    # That proves nothing unless a save was turned away at the limit. An absent
    # item alone could also mean that the input never became a request, or that
    # the request failed for another reason.
    s.info["blocks left for app saves at a refused save"] = left_at_refusal
    checks["a save request was refused at the limit"] = (
        left_at_refusal is not None and left_at_refusal < LEAST_FOR_A_SAVE
        and any(f"full-item-{number}" not in saved_files for number in range(1, 5)))

    guest = s.boot()
    try:
        checks["starts again after Data filled up in use"] = s.try_start(
            guest, "unlock-after-full", "after Data filled up in use")
    finally:
        guest.stop()

    # Use up the last free blocks too, which the guest's own writes rarely reach.
    more, fixed = fill_data(s.data)
    fillers += more
    repaired += fixed
    s.info["Data free blocks after using up the rest"] = free_blocks(s.data)
    s.steps.append({"step": "last free blocks of Data used up from outside", "screen": None})
    guest = s.boot()
    try:
        started = s.try_start(guest, "unlock-completely-full", "with Data completely full")
        checks["starts with Data completely full"] = started
        checks["starts or says that Data is full"] = started or says_data_is_full(guest)
    finally:
        guest.stop()

    # Free the space from outside (the guest may not start) and check recovery.
    repaired += free_space(s.data, fillers)
    s.steps.append({"step": "space freed from outside", "screen": None})
    guest = s.boot()
    try:
        started = s.try_start(guest, "unlock-space-freed", "after space was freed")
        checks["starts again after space is freed"] = started
        if started:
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
    repaired += last.repairs
    for when, data in (("with Data full", full), ("after space was freed", last)):
        kept = data.note("kept note")
        checks[f"earlier note intact {when}"] = (
            kept is not None and kept.body == "kept body" and not kept.deleted)
        checks[f"earlier item intact {when}"] = "kept-item" in data.files
    full_note = full.note("full note")
    s.info["note saved with Data almost full"] = full_note is not None
    checks["Files items on Data before freeing space stay saved"] = saved_files <= last.files
    recovered_note = last.note("full note")
    checks["note saved with Data full is whole or absent"] = all(
        note is None or (note.body == "written when data was almost full" and not note.deleted)
        for note in (full_note, recovered_note)
    )
    checks["note on Data before freeing space stays saved"] = (
        full_note is None or recovered_note == full_note
    )
    again = last.note("after cleanup")
    checks["saving works again after space is freed"] = (
        again is not None and again.body == "saved again")
    s.info["e2fsck repairs"] = repaired
    checks["no file system damage"] = not repaired
    return checks


def data_full_delete(s: Scenario) -> dict[str, bool]:
    """With no free block left, the user makes room inside Minagi."""
    checks: dict[str, bool] = {}
    glyphs = desktop_ascii_glyphs()
    target = "large-archive-01"  # the first item fill_data adds, and the largest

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
        next_app(guest)  # Files, whose folder must exist before it is filled
        s.shot(guest, "files", "Files opened")
        guest.keys("esc")
        guest.pause()
        sign_out(s, guest, 2, "signed-out")
    finally:
        guest.stop()
    s.verify_data_identity()
    fillers, repaired = fill_data(s.data)
    s.verify_data_identity()
    if free_blocks(s.data) != 0:
        raise DataError("Data did not reach zero free blocks")
    if not fillers or not fillers[0].endswith(f"/{target}"):
        raise DataError("the large Files item has an unexpected name")
    s.steps.append({"step": "Data filled from outside", "screen": None})

    guest = s.boot()
    try:
        started = s.try_start(guest, "unlock-full", "with Data full")
        checks["starts with Data full"] = started
        checks["starts or says that Data is full"] = started or says_data_is_full(guest)
        if started:
            guest.keys("ret")  # Notes
            guest.pause()
            guest.keys("esc")
            guest.pause()
            guest.keys("tab")
            guest.pause()
            next_app(guest)  # Files
            guest.keys("home")
            guest.pause()
            guest.keys("delete")
            s.shot(guest, "trashed", "large item moved to the trash")
            guest.keys("t")
            s.shot(guest, "trash", "Files trash opened")
            guest.keys("home")
            guest.pause()
            guest.keys("delete")
            s.shot(guest, "confirm", "permanent deletion confirmation")
            if not files_delete_prompt(guest.ppm_frame(), glyphs, target, approve=False):
                raise FlowError("expected the large item on the trusted confirmation")
            guest.keys("tab")
            s.shot(guest, "confirm-focused", "permanent deletion approval focused")
            if not files_delete_prompt(guest.ppm_frame(), glyphs, target, approve=True):
                raise FlowError("expected approval focus for the large item")
            guest.keys("ret")
            s.shot(guest, "deleted", "returned to Files after the deletion")
            guest.keys("t")
            guest.pause()
            guest.keys("n")
            guest.pause()
            guest.type("after-delete")
            guest.keys("ret")
            s.shot(guest, "saved", "item saved after the deletion")
    finally:
        guest.stop()
    s.verify_data_identity()
    if started:
        view = read_data(s.data)
        repaired += view.repairs
        checks["the large item is gone"] = (
            target not in view.files and not view.trash)
        checks["saving works after the deletion"] = "after-delete" in view.files

        guest = s.boot()
        try:
            again = s.try_start(guest, "unlock-again", "after the deletion")
            checks["starts again after the deletion"] = again
            if again:
                guest.keys("ret")
                s.note(guest, "after cleanup", "saved again")
                s.shot(guest, "notes-saved-again", "note saved after the next start")
        finally:
            guest.stop()
        s.verify_data_identity()
        view = read_data(s.data)
        repaired += view.repairs
        checks["saving works after the next start"] = any(
            note.title == "after cleanup" and note.body == "saved again" and not note.deleted
            for note in view.notes.values())
        checks["the item saved after the deletion stays saved"] = "after-delete" in view.files
    else:
        view = read_data(s.data)
        repaired += view.repairs
    kept = view.note("kept note")
    checks["earlier note still on Data"] = (
        kept is not None and kept.body == "kept body" and not kept.deleted)
    s.info["e2fsck repairs"] = repaired
    checks["no file system damage"] = not repaired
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
    s.verify_data_identity()
    fillers, repaired = fill_data(s.data)
    s.verify_data_identity()
    remaining = free_blocks(s.data)
    s.info["Data free blocks after filling"] = remaining
    if remaining != 0:
        raise DataError("Data did not reach zero free blocks")
    s.steps.append({"step": "Data filled from outside", "screen": None})
    before_recovery: DataView
    for attempt, name, check in ((1, "with Data full", "starts with Data full"),
                                 (2, "after space was freed", "starts again after space is freed")):
        if attempt == 2:
            s.verify_data_identity()
            repaired += free_space(s.data, fillers)
            s.verify_data_identity()
            remaining = free_blocks(s.data)
            s.info["Data free blocks after cleanup"] = remaining
            if remaining <= 0:
                raise DataError("Data still has no free blocks after cleanup")
            before_recovery = read_data(s.data)
            repaired += before_recovery.repairs
            s.steps.append({"step": "space freed from outside", "screen": None})
        guest = s.boot()
        try:
            started = s.try_start(guest, f"unlock-{attempt}", name)
            if started:
                guest.keys("ret")
                s.shot(guest, f"notes-{attempt}", f"Notes after the start {name}")
                if attempt == 2:
                    s.note(guest, "after cleanup", "saved again")
                    s.shot(guest, "notes-saved-again", "note saved after space was freed")
            if attempt == 1:
                checks["starts or says that Data is full"] = started or says_data_is_full(guest)
        finally:
            guest.stop()
        checks[check] = started
    s.verify_data_identity()
    view = read_data(s.data)
    repaired += view.repairs
    kept = view.note("kept note")
    checks["earlier note still on Data"] = (
        kept is not None and kept.body == "kept body" and not kept.deleted)
    checks["earlier item still on Data"] = "kept-item" in view.files
    if checks["starts again after space is freed"]:
        saved = [(object_id, note) for object_id, note in view.notes.items()
                 if note.title == "after cleanup"]
        checks["saving works again after space is freed"] = (
            not any(note.title == "after cleanup" for note in before_recovery.notes.values())
            and len(saved) == 1
            and all(object_id not in before_recovery.notes and note.body == "saved again"
                    and not note.deleted for object_id, note in saved)
        )
    s.info["e2fsck repairs"] = repaired
    checks["no file system damage"] = not repaired
    return checks


def type_at(guest: Guest, text: str, hold_ms: int, rate: float) -> dict[str, object]:
    """Send text one key at a time on a fixed clock without letting keys pile up in QEMU.

    Key i is due at start + i / rate, so the time each QMP connection takes is
    absorbed rather than added. It is never sent before QEMU has finished
    playing the key before it (that call's end plus qemu_key_ms), so a stalled
    call makes the keys after it late instead of sending them back to back.
    Returns the rate reached, the send times and how late the latest key was.
    """
    started = time.monotonic()
    sends: list[tuple[float, float]] = []
    late = 0.0
    for index, char in enumerate(text):
        due = started + index / rate
        if sends:
            due = max(due, sends[-1][1] + qemu_key_ms(text[index - 1], hold_ms) / 1000)
        while (delay := due - time.monotonic()) > 0:
            time.sleep(delay)
        begin = time.monotonic()
        late = max(late, begin - (started + index / rate))
        keys = [{"type": "qcode", "data": part} for part in flow.qcode(char).split("+")]
        qmp_command(guest.socket, "send-key", 5, arguments={"keys": keys, "hold-time": hold_ms})
        sends.append((begin, time.monotonic()))
    span = sends[-1][0] - started
    return {
        "rate": round((len(text) - 1) / span, 1) if span > 0 else rate,
        "keep up": sends_keep_up(sends, text, hold_ms),
        "latest key (ms)": round(late * 1000, 1),
    }


# (label, key hold in ms, keys a second, text prefix). 14 keys a second is
# about as fast as a quick typist; 32 is faster than people type. A part typed
# below 90% of its rate does not count as tested at that rate.
TYPING_SPEEDS = (("14 keys/s", 15, 14.0, "Steady"), ("32 keys/s", 7, 32.0, "Quick"))
LOWEST_RATE_SHARE = 0.9


def qemu_key_ms(char: str, hold_ms: int) -> int:
    """How long QEMU itself takes to play one send-key for char.

    send-key waits hold-time after each press and after each release
    (qmp_send_key in QEMU's ui/input.c), so a plain key takes 2 x hold and a
    key with Shift 4 x hold. If that is longer than the gap between keys, the
    keys pile up in QEMU's input queue (which drops what is over its limit)
    and reach the guest slower than they were sent.
    """
    return 2 * hold_ms * len(flow.qcode(char).split("+"))


def keys_keep_up(text: str, hold_ms: int, rate: float) -> bool:
    """True when no key of text takes QEMU longer than the gap between keys."""
    return all(qemu_key_ms(char, hold_ms) <= 1000 / rate for char in text)


def sends_keep_up(sends: list[tuple[float, float]], text: str, hold_ms: int) -> bool:
    """True when each key was sent only after QEMU had played the one before it.

    sends holds (start, end) of each send-key call; QEMU takes the key some
    time inside that call, so the next call must start no earlier than the
    previous call's end plus the time QEMU spends playing that key.
    """
    if len(sends) != len(text) or any(
        not (math.isfinite(begin) and math.isfinite(end) and begin <= end)
        for begin, end in sends
    ):
        return False
    return all(begin >= previous_end + qemu_key_ms(char, hold_ms) / 1000
               for (begin, _), (_, previous_end), char in zip(sends[1:], sends, text))


def type_everywhere(s: Scenario, guest: Guest, label: str, hold_ms: int, rate: float,
                    prefix: str) -> dict[str, str]:
    """Type into a new note, event and Files item from the Desktop; return the texts."""
    texts = {
        "title": (f"{prefix} title " * 20)[:128] + "X" * 10,
        "body": "".join(f"{prefix}{number:04d} " for number in range(200))[:1499].rstrip() + ".",
        "event": (f"{prefix} event " * 10)[:64] + "X" * 10,
        "name": "".join(f"{prefix[0].lower()}{number:03d}-" for number in range(60))[:200],
    }
    sent: dict[str, dict[str, object]] = {}
    tag = label.split()[0]
    guest.keys("ret")  # Notes
    guest.pause()
    guest.keys("n")
    guest.pause()
    sent["title"] = type_at(guest, texts["title"], hold_ms, rate)
    guest.pause()
    guest.keys("ret")
    guest.pause()
    guest.keys("tab")
    guest.pause()
    sent["body"] = type_at(guest, texts["body"], hold_ms, rate)
    guest.pause()
    guest.keys("ret")
    s.shot(guest, f"notes-typed-{tag}", f"note typed at {label}")
    guest.keys("esc")
    guest.pause()
    next_app(guest)  # Calendar
    guest.pause()
    guest.keys("n")
    guest.pause()
    sent["event"] = type_at(guest, texts["event"], hold_ms, rate)
    guest.pause()
    guest.keys("ret")
    s.shot(guest, f"calendar-typed-{tag}", f"event typed at {label}")
    guest.keys("esc")
    guest.pause()
    guest.keys("esc")
    guest.pause()
    next_app(guest)  # Files
    guest.pause()
    guest.keys("n")
    guest.pause()
    sent["name"] = type_at(guest, texts["name"], hold_ms, rate)
    guest.pause()
    guest.keys("ret")
    s.shot(guest, f"files-typed-{tag}", f"Files item typed at {label}")
    guest.keys("esc")
    guest.pause()
    sign_out(s, guest, 2, f"signed-out-{tag}")
    s.info[f"{label}: keys sent"] = sent
    s.info[f"{label}: rate check"] = all(part["rate"] >= LOWEST_RATE_SHARE * rate
                                         for part in sent.values())
    s.info[f"{label}: longest QEMU time for one key (ms)"] = max(
        qemu_key_ms(char, hold_ms) for text in texts.values() for char in text)
    # The planned hold must fit the gap, and the measured send times must show
    # that no key was sent before QEMU had played the one before it.
    s.info[f"{label}: queue check"] = all(keys_keep_up(text, hold_ms, rate)
                                          for text in texts.values()) and all(
        part["keep up"] for part in sent.values())
    return texts


def new_items(view: DataView, before: DataView) -> tuple[list[str], int, set[str]]:
    """Ids of notes, the event count change and Files names added since before.

    Notes titled "Earlier NN" are the scenario's own setup and are left out.
    """
    notes = [key for key, note in view.notes.items()
             if key not in before.notes and not note.deleted
             and not note.title.startswith("Earlier ")]
    return notes, view.event_count() - before.event_count(), view.files - before.files


def typed_checks(s: Scenario, view: DataView, before: DataView, label: str,
                 texts: dict[str, str]) -> dict[str, bool]:
    """Checks for one typing pass, found by what is new on Data, not by the text."""
    notes, events, names = new_items(view, before)
    note = view.notes[notes[0]] if len(notes) == 1 else None
    s.info[f"{label}: saved"] = {
        "new notes": len(notes), "new events": events, "new Files items": len(names),
        "note title length": len(note.title) if note else None,
        "note body length": len(note.body) if note else None,
        "Files name lengths": sorted(len(name) for name in names),
    }
    saved = {"title": (note.title if note else None, texts["title"][:128]),
             "body": (note.body if note else None, texts["body"]),
             "name": (next(iter(names)) if len(names) == 1 else None, texts["name"])}
    for part, (got, want) in saved.items():
        if got is not None and got != want:
            at = next((index for index, (a, b) in enumerate(zip(got, want)) if a != b),
                      min(len(got), len(want)))
            # The scenario's own made-up text, kept to show where keys went wrong.
            s.info[f"{label}: {part} first differs at"] = {
                "at": at, "saved": got[max(0, at - 10):at + 10],
                "typed": want[max(0, at - 10):at + 10]}
    title = texts["event"][:64]
    return {
        f"at {label}: typed fast enough": bool(s.info.get(f"{label}: rate check")),
        f"at {label}: keys did not pile up in QEMU": bool(s.info.get(f"{label}: queue check")),
        f"at {label}: one new note saved": len(notes) == 1,
        f"at {label}: one new event saved": events == 1,
        f"at {label}: one new Files item saved": len(names) == 1,
        f"at {label}: note title cut at its limit": note is not None
        and note.title == texts["title"][:128],
        f"at {label}: note body whole": note is not None and note.body == texts["body"],
        f"at {label}: event title cut at its limit": view.event(title)
        and not before.event(title),
        f"at {label}: Files name whole": names == {texts["name"]},
    }


def fast_typing(s: Scenario) -> dict[str, bool]:
    """Keys typed quickly must all arrive, also with notes already saved (#1128)."""
    checks: dict[str, bool] = {}
    (slow, slow_hold, slow_rate, slow_prefix), (fast, fast_hold, fast_rate, fast_prefix) = (
        TYPING_SPEEDS)
    empty = read_data(s.data)
    guest = s.boot()
    try:
        s.register(guest)
        s.unlock(guest, "unlock")
        guest.keys("ret")  # Notes
        for number in range(11):
            s.note(guest, f"Earlier {number:02d}", f"body {number}", first=number == 0)
            guest.pause()
        s.shot(guest, "notes-earlier", "11 notes saved")
        guest.keys("esc")
        guest.pause()
        steady = type_everywhere(s, guest, slow, slow_hold, slow_rate, slow_prefix)
    finally:
        guest.stop()
    first = read_data(s.data)
    checks.update(typed_checks(s, first, empty, slow, steady))

    guest = s.boot()
    try:
        guest.wait_for(DISPLAY_READY, 120)
        s.unlock(guest, "unlock-again")
        quick = type_everywhere(s, guest, fast, fast_hold, fast_rate, fast_prefix)
    finally:
        guest.stop()
    last = read_data(s.data)
    checks.update(typed_checks(s, last, first, fast, quick))
    checks["earlier notes kept"] = all(
        (note := last.note(f"Earlier {number:02d}")) is not None
        and note.body == f"body {number}" and not note.deleted for number in range(11))
    steady_notes, _, steady_names = new_items(first, empty)
    checks[f"text typed at {slow} still there"] = (
        len(steady_notes) == 1 and last.notes.get(steady_notes[0]) == first.notes[steady_notes[0]]
        and last.event(steady["event"][:64]) and steady_names <= last.files)
    s.info["e2fsck repairs"] = first.repairs + last.repairs
    checks["no file system damage"] = not (first.repairs or last.repairs)
    return checks


def notes_activity(s: Scenario, *, reboot: bool = False) -> dict[str, bool]:
    """Open an edited note from Home while a different note is newest."""
    title = "Activity target"
    original = "original body"
    edited_body = "edited activity body"
    comparison_title = "Comparison note"
    media = {}
    startup_checks = {
        "before_input": s.verify_data_identity, "before_publish": s.verify_data_identity,
    } if reboot else {}
    guest = s.boot()

    def stable(name: str, description: str) -> bytes:
        filename = f"{len(s.steps) + 1:02d}-{name}.png"
        capture = s.output / filename
        if reboot:
            s.verify_data_identity()
            with tempfile.TemporaryDirectory(prefix="minagi-activity-", dir=s.output.resolve().parent) as scratch:
                pending = Path(scratch) / filename
                image = guest.settle(pending, require_stable=True)
                s.verify_data_identity()
                pending.replace(capture)
        else:
            image = guest.settle(capture, require_stable=True)
        s.steps.append({"step": description, "screen": filename,
                        "sha256": hashlib.sha256(image).hexdigest()})
        return image

    def open_from_activity() -> tuple[bytes, bytes]:
        if reboot:
            s.verify_data_identity()
        guest.move_pointer(*flow.DESKTOP_TILES["home"])
        guest.settle(guest.run / "pending.png", require_stable=True, accept_unchanged=True)
        if reboot:
            s.verify_data_identity()
        guest.click_pointer()
        stable("activity-home", "Opened Home")
        guest.keys("tab")
        stable("activity-empty-search", "Opened Home Search")
        guest.type("activity")
        stable("activity-query", "Searched explicitly for Activity")
        guest.keys("down")
        search = stable("activity-selection", "Selected the Activity result")
        guest.keys("ret")
        return search, stable("activity-result", "Opened the selected Activity target")

    def require_stopped_data(phase: str, clean_stop: bool) -> None:
        if not clean_stop:
            raise FlowError(f"{phase} did not stop cleanly through QMP")
        s.verify_data_identity()

    try:
        if reboot:
            media["initial_boot"] = guest.boot_media(s.bundle)
        s.register(guest, **startup_checks)
        s.unlock(guest, "unlock-activity", **startup_checks)
        guest.keys("ret")
        stable("notes-initial", "Opened Notes")
        s.note(guest, title, original, first=True)
        stable("notes-original", "Saved original Notes body")
        guest.keys("tab")
        guest.pause()
        s.replace(guest, original, edited_body)
        guest.keys("ret")
        stable("notes-edited", "Saved the edited Notes body")

        # A new note's first save does not append an edit to Activity.
        guest.keys("n")
        guest.pause()
        guest.type(comparison_title)
        guest.keys("ret")
        comparison = stable("notes-comparison", "Saved the newer comparison note")
        guest.keys("down")
        edited = stable("notes-target", "Manually selected the edited target")
        guest.keys("esc")
        guest.pause()
        search, opened = open_from_activity()
        if reboot and guest.process.poll() is not None:
            raise FlowError("Activity initial boot exited before stop")
    finally:
        clean_stop = guest.stop()
    if reboot:
        require_stopped_data("Activity initial boot", clean_stop)

    before, saved_notes_match = read_stopped_activity(
        s.data, title, edited_body, comparison_title,
        expected_identity=s.data_identity if reboot else None,
    )
    checks = notes_activity_observations(
        edited_note=edited, comparison_note=comparison, search_before_selection=search,
        opened_from_activity=opened,
        saved_reference_matches=saved_notes_match,
    )

    if not reboot:
        return checks

    if not all(checks.values()):
        raise FlowError("the first boot did not establish the Activity target")

    guest = s.boot()
    try:
        media["same_data_reboot"] = guest.boot_media(s.bundle)
        if not s.try_start(
            guest, "unlock-activity-reboot", "after the Activity edit", **startup_checks,
        ):
            raise FlowError("the second boot did not reach the Desktop")
        search, reopened = open_from_activity()
        if guest.process.poll() is not None:
            raise FlowError("Activity second boot exited before stop")
    finally:
        clean_stop = guest.stop()
    require_stopped_data("Activity second boot", clean_stop)

    require_boot_media(media)
    after, retained_notes_match = read_stopped_activity(
        s.data, title, edited_body, comparison_title, expected_identity=s.data_identity,
    )
    s.info["Activity reboot boot media"] = media
    checks.update({
        "same reserved Activity event persists across two boots": before == after,
        "retained Activity opens the edited Notes screen after reboot": (
            retained_notes_match and reopened == edited and reopened not in (comparison, search)
        ),
    })
    return checks


def notes_activity_reboot(s: Scenario) -> dict[str, bool]:
    return notes_activity(s, reboot=True)


def home_launcher_visible(frame: bytes, *, signout_focused: bool = False) -> bool:
    pixel = flow.l9_surface_pixels(frame)
    # Sample the Home and Notes title bars and the surrounding Desktop canvas.
    return pixel is not None and (
        pixel(91, 112) == pixel(197, 32) == bytes((8, 119, 110))
        and pixel(0, 195) == pixel(319, 195) == bytes((243, 247, 247))
        and (not signout_focused or pixel(244, 1) == pixel(317, 18) == bytes((0, 116, 108)))
    )


def home_footer_visible(frame: bytes) -> bool:
    try:
        flow.home_footer_point(frame)
    except FlowError:
        return False
    return True


def exercise_home_search_prompt_targets(
    s: Scenario, guest: Guest, *, control: bool = False, after_reboot: bool = False,
) -> None:
    from home_search_destinations import notes_document_visible, select_fixture_destination
    from home_search_fixture import QUERY, SECOND_PROFILE_QUERY
    from home_search_frames import (
        PRIMARY, SECONDARY, fixture_row_targets, load_glyphs, matches_text, search_state_visible,
    )
    from task24_rfb_automatic import is_unlock_screen

    def check_input_health() -> None:
        require_home_search_input_health(guest, "Home search")

    keys = guard_guest_input(guest.keys, check_input_health)
    type_text = guard_guest_input(guest.type, check_input_health)

    def capture(name: str, description: str, *, expected_frame: Callable[[bytes], bool]) -> None:
        if after_reboot:
            name = f"reboot-{name}"
        s.shot(guest, name, description, expected_frame=expected_frame,
               before_publish=lambda: require_home_search_input_health(guest, name))

    def open_home(launcher: str, home: str) -> None:
        capture(launcher, "Desktop Home tile ready", expected_frame=home_launcher_visible)
        guest.move_pointer(*flow.DESKTOP_TILES["home"])
        guest.settle(guest.run / "pending.ppm", accept_unchanged=True, expected_frame=home_launcher_visible)
        require_home_search_input_health(guest, launcher)
        guest.click_pointer()
        capture(home, "Opened Home from the Desktop", expected_frame=home_footer_visible)

    def search_home(stage: str, phase: str) -> None:
        keys("tab")
        guest.pause()
        type_text(QUERY)
        observe_search(stage, phase)

    def observe_search(stage: str, phase: str) -> None:
        capture(f"home-{stage}-results", "Home rendered the expected fixture search rows",
               expected_frame=lambda frame: search_state_visible(frame, s.locale, phase))

    glyphs = desktop_ascii_glyphs()

    def capture_permission(name: str, caption: str, *, confirm_focused: bool = False) -> None:
        choice = "Confirm" if confirm_focused else "Cancel"
        capture(name, f"{caption} ({choice} focused)",
               expected_frame=lambda frame: home_search_permission_prompt(
                   frame, glyphs, caption, allow_focused=confirm_focused,
               ))

    def notes_visible(frame: bytes) -> bool:
        return search_state_visible(frame, s.locale, "notes_enabled")

    if not after_reboot:
        s.record_home_search_stage("open-home")
        keys("esc")
    open_home("home-launcher", "home-open")
    if not after_reboot:
        s.record_home_search_stage("initial-search-results")
    search_home("initial", "initial")
    if control:
        s.record_home_search_stage("verify-standard-home")
        for key, provider, old_query, new_query in (
            ("f7", "notes", QUERY, SECOND_PROFILE_QUERY),
            ("f8", "files", SECOND_PROFILE_QUERY, QUERY),
        ):
            keys(key)
            # The confirmation would consume these edits. Require the new field
            # contents so queued input cannot pass on the previous empty frame.
            s.replace(guest, old_query, new_query, before_input=check_input_health)
            capture(
                f"home-control-{provider}-results", "Home processed a fresh resource query",
                expected_frame=lambda frame, query=new_query: fixture_row_targets(
                    frame, s.locale, 0, 0, unavailable=("files", "notes"), query=query,
                ) is not None,
            )

        def selected_notes_app(frame: bytes) -> bool:
            try:
                _, center = flow.selected_search_result_point(frame)
            except FlowError:
                return False
            pixel = flow.l9_surface_pixels(frame)
            font = load_glyphs()
            return (
                pixel is not None
                and any(matches_text(pixel, font, 13, 25, "notes", PRIMARY, room=294, caret=caret)
                        for caret in (True, False))
                and matches_text(pixel, font, 13, center - 9, "Notes", PRIMARY, room=294)
                and matches_text(pixel, font, 13, center + 2, "Apps  ", SECONDARY)
            )

        s.replace(guest, QUERY, "notes", before_input=check_input_health)
        guest.pause()
        keys("down")
        capture("home-control-notes-app", "Selected the Notes app result", expected_frame=selected_notes_app)
        keys("ret")
        capture("home-control-notes-open", "Notes displayed the saved fixture title and body",
               expected_frame=lambda frame: notes_document_visible(frame, s.locale))
        return
    if not after_reboot:
        s.record_home_search_stage("verify-consent")
    for key, provider, caption, cancelled, phase in (
        ("f7", "notes", "Let Home search note titles?", home_footer_visible, "notes_enabled"),
        ("f8", "files", "Let Home search file names?", notes_visible, "both_enabled"),
    ):
        if not after_reboot:
            keys(key)
            capture_permission(f"home-{provider}-consent", caption)
            keys("tab")
            capture_permission(f"home-{provider}-allow", caption, confirm_focused=True)
            keys("esc")
            capture(f"home-{provider}-cancelled", f"Returned to Home after cancelling {provider} consent",
                   expected_frame=cancelled)

        keys(key)
        capture_permission(f"home-{provider}-requested", caption)
        keys("tab")
        capture_permission(f"home-{provider}-confirm", caption, confirm_focused=True)
        keys("ret")
        # A confirmed decision retires the old Home. Wait for the actual
        # launcher to repaint so the next click cannot go to the old surface.
        open_home(f"home-{provider}-launcher", f"home-{provider}-reopened")
        search_home(provider, phase)

    if after_reboot:
        return

    s.record_home_search_stage("open-destinations")
    for stage, role, observation in (
        ("note", "note", "Notes displayed the fixture title and body"),
        ("file", "file_preview", "Files displayed the fixture name and preview text"),
        ("folder", "folder_first_page", "Files displayed the fixture folder and its first page"),
    ):
        if role != "note":
            keys("esc")
            open_home(f"home-{stage}-launcher", f"home-{stage}-reopened")
            search_home(stage, "both_enabled")
        number = len(s.steps) + 1
        before = f"{number:02d}-home-{stage}-selection.ppm"
        after = f"{number + 1:02d}-home-{stage}-destination.ppm"
        before_digest, after_digest = select_fixture_destination(
            guest, s.output / before, s.output / after, s.locale, role,
        )
        s.steps.extend((
            {"step": f"Selected the exact {stage} result from Home", "screen": before, "sha256": before_digest},
            {"step": observation, "screen": after, "sha256": after_digest},
        ))


    s.record_home_search_stage("verify-revocation")
    keys("esc")
    open_home("home-before-revoke-launcher", "home-before-revoke-reopened")
    search_home("before-revoke", "both_enabled")
    for key, stage, caption, phase in (
        ("f8", "files-revoked", "Stop Home from searching file names?", "files_revoked"),
        ("f8", "files-restored", "Let Home search file names?", "both_enabled"),
        ("f7", "notes-revoked", "Stop Home from searching note titles?", "notes_revoked"),
        ("f7", "notes-restored", "Let Home search note titles?", "both_enabled"),
    ):
        keys(key)
        capture_permission(f"home-{stage}-consent", caption)
        keys("tab")
        capture_permission(f"home-{stage}-confirm", caption, confirm_focused=True)
        keys("ret")
        open_home(f"home-{stage}-launcher", f"home-{stage}-reopened")
        search_home(stage, phase)


    s.record_home_search_stage("verify-relogin")
    # Close Search, then Home, before signing out with both grants enabled.
    keys("esc")
    guest.pause()
    keys("esc")
    capture("home-signout-launcher", "Returned to Desktop before signing out",
           expected_frame=home_launcher_visible)
    keys("tab")  # Desktop focus advances from Home to Sign out.
    capture("home-signout-focused", "Desktop Sign out has keyboard focus",
           expected_frame=lambda frame: home_launcher_visible(frame, signout_focused=True))
    keys("ret")
    capture("home-signed-out", "Sign out returned to Unlock", expected_frame=is_unlock_screen)
    s.record_home_search_stage("relogin-unlock")
    s.unlock(
        guest, "home-relogin-unlock",
        before_input=lambda: require_home_search_input_health(guest, "Home search relogin"),
    )
    open_home("home-relogin-launcher", "home-relogin-reopened")
    s.record_home_search_stage("relogin-search-results")
    search_home("relogin", "after_relogin")


def require_home_search_guest_health(lines: list[str], stage: str) -> None:
    serial = "\n".join(lines)
    if any(marker in serial for marker in FAILURE_MARKERS):
        raise FlowError(f"{stage} guest reported a boot failure")
    if re.search(r"out of memory|oom-kill|oom_reaper", serial, re.IGNORECASE):
        raise FlowError(f"{stage} guest reported an OOM")


def require_home_search_input_health(guest: Guest, stage: str) -> None:
    require_home_search_guest_health(guest.lines(), stage)
    if guest.process.poll() is not None:
        raise FlowError(f"{stage} guest exited before input")


def observe_home_search_serial_before_stop(guest: Guest, stage: str) -> bytes:
    observed = guest.serial.read_bytes()
    require_home_search_guest_health(observed.decode(errors="replace").splitlines(), stage)
    if not observed:
        raise FlowError(f"{stage} did not record serial before stopping")
    if guest.process.poll() is not None:
        raise FlowError(f"{stage} guest exited before stop")
    return observed


def require_home_search_stopped_guest(guest: Guest, observed: bytes, stage: str) -> None:
    if guest.process.returncode != 0:
        raise FlowError(f"{stage} guest did not stop cleanly (exit {guest.process.returncode})")
    stopped = guest.serial.read_bytes()
    require_home_search_guest_health(stopped.decode(errors="replace").splitlines(), stage)
    if not stopped.startswith(observed):
        raise FlowError(f"{stage} did not preserve observed serial after stop")


def exercise_home_search_seeded_files(
    s: Scenario, private: Path, targets: tuple[str, str], *, control: bool = False,
) -> None:
    from home_search_fixture import FIRST_PAGE_FILE

    folder, file = targets
    search_cases = ((folder, (folder, f"{folder}/{FIRST_PAGE_FILE}")), (file, (file,)))
    s.record_home_search_stage("verify-seeded-files-data")
    data = private / "data.raw"
    data_identity = data.lstat()
    if not stat.S_ISREG(data_identity.st_mode):
        raise DataError("seeded Home search Data must be a regular image file")

    def verify_seeded_data() -> None:
        if not os.path.samestat(data_identity, data.lstat()):
            raise DataError("seeded Home search Data was replaced")

    glyphs = files_ascii_glyphs()

    def check_input_health() -> None:
        require_home_search_input_health(guest, "Home search seeded Files")

    def press(key: str) -> None:
        check_input_health()
        guest.keys(key)

    def submit(target: str) -> None:
        press("f3")
        guest.pause()
        check_input_health()
        guest.type(target)
        guest.pause()
        press("ret")

    def observe(name: str, prompt: Callable[[bytes], bool]) -> None:
        s.shot(guest, "seeded-files-" + name, "Files search on the prepared Data copy",
               expected_frame=prompt, before_publish=check_input_health)

    s.record_home_search_stage("wait-seeded-files-ready")
    guest = Guest(s.bundle, private, 2)
    try:
        media = guest.boot_media(s.bundle)
        guest.wait_for(DISPLAY_READY, 120)
        verify_seeded_data()
        require_home_search_guest_health(guest.lines(), "Home search seeded Files")
        s.record_home_search_stage("unlock-seeded-files")
        s.unlock(
            guest, "seeded-unlock",
            before_input=check_input_health,
        )
        s.record_home_search_stage("verify-seeded-files-consent")
        for _ in range(2):
            require_home_search_input_health(guest, "Home search seeded Files Desktop")
            guest.keys("tab")
            guest.pause()
        require_home_search_input_health(guest, "Home search seeded Files Desktop")
        guest.keys("ret")
        s.shot(guest, "seeded-files", "Files opened on the prepared Data copy")
        submit(folder)
        observe("consent", files_search_prompt)
        press("tab")
        observe("allow", lambda frame: files_search_prompt(frame, allow_focused=True))
        press("ret")
        observe("consent-closed", lambda frame: (
            flow.l9_surface_pixels(frame) is not None
            and not files_search_prompt(frame)
            and not files_search_prompt(frame, allow_focused=True)
        ))
        s.record_home_search_stage("verify-seeded-files-search")
        for number, (query, rows) in enumerate(search_cases, 1):
            submit(query)
            observe(f"hit-{number}", lambda frame, rows=rows: files_search_ranked_reply(frame, glyphs, rows))
        # Files consumes the first Escape to dismiss the search results.
        press("esc")
        observe("results-dismissed", lambda frame: files_search_results_dismissed(frame, glyphs))
        check_input_health()
        exercise_home_search_prompt_targets(s, guest, control=control)
        s.record_home_search_stage("finalize-guest")
        observed = observe_home_search_serial_before_stop(guest, "Home search seeded Files")
    finally:
        guest.stop()
        for name in ("serial-boot2.log", "qemu-boot2.log"):
            log = private / name
            if log.is_file():
                shutil.move(log, s.run / name)

    require_home_search_stopped_guest(guest, observed, "Home search seeded Files")
    verify_seeded_data()
    s.info["Home search seeded Files media"] = media
    if control:
        return

    s.record_home_search_stage("reboot-after-relogin")
    rebooted = Guest(s.bundle, private, 3)
    stage = "Home search after relogin reboot"

    def check_reboot_input_health() -> None:
        require_home_search_input_health(rebooted, stage)

    try:
        rebooted_media = rebooted.boot_media(s.bundle)
        if rebooted_media != media:
            raise FlowError(f"{stage} did not reuse the pinned media")
        rebooted.wait_for(DISPLAY_READY, 120)
        verify_seeded_data()
        require_home_search_guest_health(rebooted.lines(), stage)
        s.unlock(rebooted, "home-after-reboot-unlock", before_input=check_reboot_input_health)
        s.record_home_search_stage("verify-search-after-reboot")
        exercise_home_search_prompt_targets(s, rebooted, after_reboot=True)
        observed = observe_home_search_serial_before_stop(rebooted, stage)
        s.record_home_search_stage("finalize-relogin-reboot")
    finally:
        clean_stop = rebooted.stop()
        for name in ("serial-boot3.log", "qemu-boot3.log"):
            log = private / name
            if log.is_file():
                shutil.move(log, s.run / name)
    if not clean_stop:
        raise FlowError(f"{stage} did not acknowledge QMP quit and exit cleanly")
    require_home_search_stopped_guest(rebooted, observed, stage)
    verify_seeded_data()
    s.info["Home search after relogin reboot media"] = rebooted_media


HOME_SEARCH_STAGES = (
    "verify-manifest",
    "prepare-guest",
    "save-notes-fixture",
    "create-files-fixture",
    "seed-files",
    "verify-seeded-files-data",
    "wait-seeded-files-ready",
    "unlock-seeded-files",
    "verify-seeded-files-consent",
    "verify-seeded-files-search",
    "open-home",
    "initial-search-results",
    "verify-standard-home",
    "verify-consent",
    "open-destinations",
    "verify-revocation",
    "verify-relogin",
    "relogin-unlock",
    "relogin-search-results",
    "finalize-guest",
    "reboot-after-relogin",
    "verify-search-after-reboot",
    "finalize-relogin-reboot",
    "start-refuse-boot",
    "refuse-files",
    "refuse-notes",
    "stop-refuse-boot",
    "start-reboot-boot",
    "verify-refusals-after-reboot",
    "undo-files-refusal",
    "verify-refusals-after-relogin",
    "stop-reboot-boot",
)

HOME_SETUP_CHECKS = (
    "Home search fixture prepared from stopped Data",
    "Files search returned both fixture targets on the seeded Data copy",
)
HOME_PUBLIC_CHECKS = {
    "home-search-setup": HOME_SETUP_CHECKS + (
        "Home displayed no fixture rows before consent",
        "Home showed distinct Notes and Files consent prompts and returned after Cancel",
        "Home rendered the Notes fixture and then all three fixture rows after the two grants",
        "Home opened the matching Notes title and body",
        "Home opened the matching Files preview and the folder first page",
        "Home visibly retained only the other provider's rows after each revocation",
        "Home no longer displayed either fixture provider after signing out and back in",
        "After reboot, Home showed neither fixture provider until separate new grants restored both",
    ),
    "home-search-control": HOME_SETUP_CHECKS + (
        "Standard Home displayed no fixture rows or consent dialog after either shortcut",
        "Standard Home opened Notes from the Apps result",
    ),
    "home-search-refusals": HOME_SETUP_CHECKS[:1] + (
        "M28.06 both prompts offered a lasting refusal and showed it as saved once chosen",
        "M28.06 refusing Files left the Notes consent available",
        "M28.06 refusing Notes ended a consent given in the same Session",
        "M28.06 after reboot Home found neither provider and both prompts showed the saved refusal",
        "M28.06 leaving the prompt kept the saved refusal",
        "M28.06 undoing the Files refusal allowed nothing until a new consent",
        "M28.06 undoing the Files refusal kept the Notes refusal",
        "M28.06 after signing in again the undo and the Notes refusal were both kept",
    ),
}
# What a passing run still leaves open. Published with the result, whatever it is.
HOME_PUBLIC_NOT_COVERED = {
    "home-search-refusals": (
        "opening an earlier result of a search that was refused since",
        "a search reply under way while the refusal is made or its failed save is shown",
        "the prompts for a failed save and for unreadable saved choices",
        "a saved refusal beside a saved allow, and a refusal that is not the user's own",
        "the saved choices of another Profile",
    ),
}
# The recorded media of a later boot, and its name in the public result.
HOME_REBOOT_MEDIA = {
    "home-search-setup": ("Home search after relogin reboot media", "after_relogin_media"),
    "home-search-refusals": ("Home search refusal reboot media", "reboot_media"),
}


def home_search_setup(
    s: Scenario, *, control: bool = False,
    exercise: Callable[[Scenario, Path], None] | None = None,
) -> dict[str, bool]:
    """Prepare the first Profile through ordinary Notes and Files actions."""
    from home_search_fixture import DIRECTORY, NOTE_BODY, NOTE_TITLE, QUERY, seed_home_search_files
    from home_search_receipt import require_bundle_home_manifest

    if s.locale != "en":
        raise FlowError("Home search setup uses the existing English Files search witnesses")

    s.record_home_search_stage("verify-manifest")
    try:
        mode = "control" if control else "search"
        s.info["Home search manifest sha256"] = require_bundle_home_manifest(s.bundle, mode)
    except subprocess.SubprocessError as error:
        raise FlowError("could not read the Home search package from System") from error

    s.record_home_search_stage("prepare-guest")
    guest = s.boot()

    def check_input_health() -> None:
        require_home_search_input_health(guest, "Home search setup")

    keys = guard_guest_input(guest.keys, check_input_health)
    type_text = guard_guest_input(guest.type, check_input_health)

    def capture(name: str, description: str) -> None:
        s.shot(guest, name, description)
        check_input_health()

    try:
        media = guest.boot_media(s.bundle)
        s.verify_data_identity()
        require_home_search_guest_health(guest.lines(), "Home search setup")
        s.register(guest, before_input=check_input_health)
        s.unlock(guest, "unlock", before_input=check_input_health)
        keys("ret")
        capture("notes", "Notes opened")
        s.record_home_search_stage("save-notes-fixture")
        s.note(guest, NOTE_TITLE, NOTE_BODY, first=True, before_input=check_input_health)
        capture("notes-saved", "Notes saved")
        s.record_home_search_stage("create-files-fixture")
        keys("esc")
        guest.pause()
        next_app(guest, before_input=check_input_health)
        capture("calendar", "Calendar opened")
        keys("esc")
        guest.pause()
        next_app(guest, before_input=check_input_health)
        capture("files", "Files opened")
        keys("n")
        guest.pause()
        type_text(DIRECTORY)
        keys("ret")
        capture("files-created", "Files folder created")
        observed = observe_home_search_serial_before_stop(guest, "Home search setup")
    finally:
        guest.stop()

    require_home_search_stopped_guest(guest, observed, "Home search setup")
    s.info["Home search setup media"] = media
    s.verify_data_identity()
    s.record_home_search_stage("seed-files")
    with tempfile.TemporaryDirectory(prefix="home-search-setup-", dir=s.run) as private:
        copy = Path(private)
        seed_home_search_files(s.data, copy / "data.raw")
        if exercise is not None:
            exercise(s, copy)
            return {HOME_SETUP_CHECKS[0]: True}
        exercise_home_search_seeded_files(s, copy, (DIRECTORY, f"{QUERY}.txt"), control=control)
    scenario = "home-search-control" if control else "home-search-setup"
    return dict.fromkeys(HOME_PUBLIC_CHECKS[scenario], True)


def home_search_control(s: Scenario) -> dict[str, bool]:
    return home_search_setup(s, control=True)


def home_search_refusals(s: Scenario) -> dict[str, bool]:
    from home_search_denials import exercise

    # Every step raises on a mismatch, so returning means that all were seen.
    home_search_setup(s, exercise=exercise)
    return dict.fromkeys(HOME_PUBLIC_CHECKS["home-search-refusals"], True)


POINTER_SIGN_OUT_CHECK = "Pointer Sign out returned to Unlock"
POINTER_SIGN_OUT_MEDIA = ("system", "data")


def pointer_sign_out(s: Scenario) -> dict[str, bool]:
    witness = flow.Flow(s.bundle, s.output, s.locale, pointer_launch=True)
    witness.steps = s.steps
    guest = s.boot()
    try:
        media = guest.boot_media(s.bundle)
        if media != list(POINTER_SIGN_OUT_MEDIA):
            raise FlowError("expected System and Data for pointer Sign out")
        s.register(guest)
        s.unlock(guest, "unlock")
        witness.sign_out(guest)
    finally:
        clean_stop = guest.stop()
    if not clean_stop:
        raise FlowError("pointer Sign out guest did not acknowledge QMP quit and exit cleanly")
    s.info["Pointer Sign out boot media"] = media
    return {POINTER_SIGN_OUT_CHECK: True}


# Checks that fail today because of a known product bug. The run still
# reports them as failed; it exits 0 only if nothing else failed, so the
# daily job notices any new failure. When they start to pass, it says so.
KNOWN_FAILURES: dict[str, tuple[str, set[str]]] = {
    # Only the start at 0 free blocks itself. Saying why it stopped, starting
    # again once space is freed and saving after that must all pass.
    "data-full-start": ("#1119", {"starts with Data full"}),
    "data-full": ("#1119", {"starts with Data completely full"}),
    # Only whether the text matches is known to fail; that each item is saved
    # at all, and that the keys went at the speed without piling up in QEMU,
    # must still pass.
    "fast-typing": ("#1128", {f"at 32 keys/s: {check}" for check in (
        "note title cut at its limit", "note body whole", "event title cut at its limit",
        "Files name whole")}),
}

# Known failures that show in some runs and not others: a run that passes
# says so without suggesting the bug is gone.
INTERMITTENT = {"fast-typing"}

SCENARIOS: dict[str, Callable[[Scenario], dict[str, bool]]] = {
    "pointer-sign-out": pointer_sign_out,
    "home-search-setup": home_search_setup,
    "home-search-control": home_search_control,
    "home-search-refusals": home_search_refusals,
    "files-move": files_move, "files-delete-confirmation": files_delete_confirmation,
    "files-search-consent": files_search_consent,
    "files-search-consent-reboot": files_search_consent_reboot,
    "edits": edits, "power-cut": power_cut, "data-full": data_full,
    "data-full-start": data_full_start, "data-full-delete": data_full_delete,
    "fast-typing": fast_typing,
    "notes-activity": notes_activity,
    "notes-activity-reboot": notes_activity_reboot,
}


def run_scenario(name: str, bundle: Path, output: Path, locale: str, expected_source: str) -> dict:
    output.mkdir(mode=0o700, parents=True, exist_ok=True)
    # The workflow uploads the whole output directory, even when cleanup fails.
    private_run = Path(tempfile.mkdtemp(prefix="minagi-scenario-", dir=output.resolve().parent))
    s = Scenario(bundle, output, locale, run=private_run)
    result: dict = {"scope": "development_guest", "scenario": name,
                    "locale": locale, "steps": s.steps,
                    "release_accepted": False,
                    "note": "Scheduled check of main. Not 0.2 release acceptance."}
    try:
        result.update(evidence(bundle, expected_source))
        shutil.copyfile(bundle / "data-template.raw", s.data)
        # Retain the verified file for the whole scenario so that its inode
        # cannot be recycled if the working path is replaced.
        with s.data.open("rb") as data:
            digest = hashlib.file_digest(data, "sha256").hexdigest()
            if digest != result["artifacts"]["data-template.raw"]:
                raise ValueError("initial Data copy differs from the verified template")
            s.data_identity = os.fstat(data.fileno())
            checks = SCENARIOS[name](s)
            s.verify_data_identity()
        result["checks"] = checks
        if name == "notes-activity-reboot":
            result["boot_count"] = s.boots
            result["boot_media"] = s.info.pop("Activity reboot boot media")
        if name == "pointer-sign-out":
            result["boot_count"] = s.boots
            result["boot_media"] = s.info.pop("Pointer Sign out boot media")
        if not checks or any(type(passed) is not bool for passed in checks.values()):
            raise FlowError("scenario evidence is empty or contains non-boolean observations")
        result["passed"] = all(checks.values())
    except (FlowError, DataError, OSError, RuntimeError, TimeoutError, ValueError) as error:
        result["passed"] = False
        result["error"] = str(error)
    finally:
        # Kept on failure too, to show how far the run got on Data.
        result["seen on Data during the run"] = s.evidence
        result["recorded"] = s.info
        cleanup_failures = []
        for leftover in ("data.raw", "pending.png", "serial.log", "qmp.sock"):
            try:
                (s.run / leftover).unlink(missing_ok=True)
            except OSError:
                cleanup_failures.append(f"remove {leftover}")
        for log in (*s.run.glob("serial-boot*.log"), *s.run.glob("qemu-boot*.log")):
            try:
                shutil.move(log, output / log.name)
            except OSError:
                cleanup_failures.append(f"archive {log.name}")
        try:
            s.run.rmdir()
        except OSError:
            cleanup_failures.append("remove private work directory")
        if cleanup_failures:
            result["passed"] = False
            result["cleanup failures"] = cleanup_failures
            result.setdefault("error", "could not finalize scenario artifacts")
        leaked = scrub_secret(output, s.password)
        if leaked:
            result["passed"] = False
            result["error"] = "the test password appeared in: " + ", ".join(leaked)
        (output / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


ACTIVITY_PUBLIC_CHECKS = (
    "Activity target matches the saved edited Notes object",
    "edited and comparison Notes screens differ",
    "Activity search differs from both Notes screens",
    "Activity opens the edited Notes screen",
)
ACTIVITY_REBOOT_CHECKS = (
    "same reserved Activity event persists across two boots",
    "retained Activity opens the edited Notes screen after reboot",
)


def activity_public_result(scenario, expected_source, locale, result, *, pinned_reboot=False):
    checks = ACTIVITY_PUBLIC_CHECKS
    if scenario == "notes-activity-reboot":
        checks += ACTIVITY_REBOOT_CHECKS
    observed = result.get("checks")
    if not isinstance(observed, dict):
        observed = {}
    source_matches = (re.fullmatch("[0-9a-f]{40}", expected_source) is not None
                      and result.get("source") == expected_source)
    fields = {
        "scope": "development_guest", "scenario": scenario, "locale": locale,
        "source": expected_source if source_matches else None,
        "release_accepted": False, "passed": False,
        "checks": {key: observed.get(key) is True for key in checks},
    }
    fields["passed"] = (
        fields["source"] is not None and result.get("scope") == "development_guest"
        and result.get("scenario") == scenario and result.get("locale") == locale
        and result.get("release_accepted") is False and result.get("passed") is True
        and not result.get("error") and not result.get("cleanup failures")
        and set(observed) == set(checks) and all(fields["checks"].values())
    )
    if pinned_reboot and fields["passed"]:
        artifacts = result.get("artifacts")
        boots = result.get("boot_count")
        fields["passed"] = (
            scenario == "notes-activity-reboot" and locale == "en"
            and type(boots) is int and boots == 2 and isinstance(artifacts, dict)
            and set(artifacts) == {*BUNDLE_FILES, "init"}
            and all(isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value)
                    for value in artifacts.values())
        )
        media = result.get("boot_media")
        if fields["passed"]:
            try:
                require_boot_media(media)
            except ValueError:
                fields["passed"] = False
            else:
                fields.update(boot_count=boots, artifacts=artifacts, boot_media=media)
    return fields


FILES_PUBLIC_CHECKS = {
    "files-search-consent-reboot": (
        "M23.06 the same saved folder needs fresh consent after reboot",
        "M23.06 the saved folder is visible after fresh consent",
    ),
    "files-search-consent": (
        "M23.06 the dismissed search shows denial",
        "M23.06 allowed search displays the fixture in the result row",
        "M23.06 the nonmatching authorized query shows no results",
        "M23.06 the authorized match repeats without another prompt",
        "M23.06 allow-once does not carry across Files launches",
        "M19.03 search follows the new name and drops the old name",
        "M19.03 search excludes the trashed folder",
        "M19.03 search finds the restored folder",
    ),
    "files-delete-confirmation": (
        "M23.02 denial preserves both fixture entries and bytes",
        "M23.01 confirmation removes only the selected trash entry",
    ),
}


def fixed_public_result(scenario: str, expected_source: str, result: dict, names: tuple[str, ...]) -> dict:
    source_matches = (
        re.fullmatch(r"[0-9a-f]{40}", expected_source) is not None
        and result.get("source") == expected_source
    )
    received = result.get("checks")
    valid_checks = isinstance(received, dict) and set(received) == set(names) and all(
        type(received[name]) is bool for name in names
    )
    checks = {name: received[name] if valid_checks else False for name in names}
    passed = (
        source_matches and result.get("scope") == "development_guest"
        and result.get("scenario") == scenario and valid_checks
        and result.get("passed") is True and result.get("release_accepted") is False
        and not result.get("error") and not result.get("cleanup failures") and all(checks.values())
    )
    return {
        "scope": "development_guest",
        "scenario": scenario,
        "source": expected_source if source_matches else None,
        "release_accepted": False,
        "passed": passed,
        "checks": checks,
    }


def pointer_sign_out_public_result(expected_source: str, locale: str, result: dict) -> dict:
    public = fixed_public_result("pointer-sign-out", expected_source, result, (POINTER_SIGN_OUT_CHECK,))
    boots = result.get("boot_count")
    media = result.get("boot_media")
    public["locale"] = locale
    public["passed"] = (
        public["passed"] and locale in ("en", "ja") and result.get("locale") == locale
        and type(boots) is int and boots == 1 and media == list(POINTER_SIGN_OUT_MEDIA)
    )
    if public["passed"]:
        public.update(boot_count=boots, boot_media=media)
    return public


def files_public_result(scenario: str, expected_source: str, result: dict) -> dict:
    public = fixed_public_result(scenario, expected_source, result, FILES_PUBLIC_CHECKS[scenario])
    source_matches = public["source"] is not None
    if scenario == "files-search-consent":
        recorded = result.get("recorded", {})
        public["observations"] = {
            name: source_matches and isinstance(recorded, dict) and recorded.get(name) is True
            for name in FILES_SEARCH_OBSERVATIONS
        }
    if scenario == "files-search-consent-reboot":
        recorded = result.get("recorded")
        if not isinstance(recorded, dict):
            recorded = {}
        media = recorded.get("Files consent reboot media")
        frame_digests = recorded.get("Files consent reboot frames")
        expected_stages = {
            f"{phase}-{stage}" for phase in FILES_REBOOT_PHASES for stage in FILES_REBOOT_FRAME_STAGES
        }
        valid_frames = (
            isinstance(frame_digests, dict) and frame_digests.keys() == expected_stages
            and all(isinstance(digest, str) and re.fullmatch(r"[0-9a-f]{64}", digest)
                    for digest in frame_digests.values())
        )
        try:
            require_boot_media(media)
        except ValueError:
            public["passed"] = False
        else:
            public["passed"] = public["passed"] and valid_frames
            if public["passed"]:
                public["boot_media"] = media
                public["frame_sha256"] = frame_digests
    if scenario == "files-delete-confirmation":
        recorded = result.get("recorded")
        stage = recorded.get("deletion stage") if isinstance(recorded, dict) else None
        public["last_completed_stage"] = (
            stage if source_matches and result.get("scope") == "development_guest"
            and result.get("scenario") == scenario and stage in FILES_DELETE_STAGES else None
        )
    return public


def home_search_failure_stage(scenario: str, expected_source: str, result: dict) -> str | None:
    if (not re.fullmatch(r"[0-9a-f]{40}", expected_source)
            or result.get("source") != expected_source or result.get("scenario") != scenario
            or result.get("scope") != "development_guest" or result.get("locale") != "en"
            or result.get("release_accepted") is not False):
        return None
    recorded = result.get("recorded")
    stage = recorded.get("Home search stage") if isinstance(recorded, dict) else None
    return stage if isinstance(stage, str) and stage in HOME_SEARCH_STAGES else None


def home_public_result(scenario: str, expected_source: str, result: dict) -> dict:
    public = fixed_public_result(scenario, expected_source, result, HOME_PUBLIC_CHECKS[scenario])
    recorded = result.get("recorded")
    artifacts = result.get("artifacts")
    manifest = recorded.get("Home search manifest sha256") if isinstance(recorded, dict) else None
    kernel = artifacts.get("kernel.bzImage") if isinstance(artifacts, dict) else None
    public["locale"] = "en"
    if scenario in HOME_PUBLIC_NOT_COVERED:
        public["not_covered"] = list(HOME_PUBLIC_NOT_COVERED[scenario])
    public["passed"] = (public["passed"] and result.get("locale") == "en"
                        and all(isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value)
                                for value in (manifest, kernel)))
    if scenario in HOME_REBOOT_MEDIA:
        recorded_name, public_name = HOME_REBOOT_MEDIA[scenario]
        media = recorded.get(recorded_name) if isinstance(recorded, dict) else None
        public["passed"] = public["passed"] and media == ["system", "data"]
        if public["passed"]:
            public[public_name] = media
    if public["passed"]:
        public.update(home_manifest_sha256=manifest, kernel_sha256=kernel)
    return public


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("bundle", type=Path)
    parser.add_argument("output", type=Path, help="new directory")
    parser.add_argument("--scenario", choices=sorted(SCENARIOS), required=True)
    parser.add_argument("--locale", choices=("en", "ja"), required=True)
    parser.add_argument("--source", help="expected bundle source commit for a pinned run")
    projection = parser.add_mutually_exclusive_group()
    projection.add_argument("--files-public-result", action="store_true",
                            help="retain only the source and fixed Files development checks")
    projection.add_argument("--home-public-result", action="store_true",
                            help="write a fixed-field Home resource search result for artifact upload")
    projection.add_argument("--public-result", action="store_true",
                            help="write a fixed-field Notes Activity result for artifact upload")
    projection.add_argument("--activity-reboot-public-result", action="store_true",
                            help="retain fixed Notes Activity reboot checks and pinned build digests")
    args = parser.parse_args()
    if args.activity_reboot_public_result and (args.scenario != "notes-activity-reboot" or args.locale != "en"):
        parser.error("--activity-reboot-public-result requires the English Notes Activity reboot scenario")
    if args.files_public_result and args.scenario not in FILES_PUBLIC_CHECKS:
        parser.error("--files-public-result requires a Files confirmation scenario")
    if args.home_public_result and (args.scenario not in HOME_PUBLIC_CHECKS or args.locale != "en"):
        parser.error("--home-public-result requires an English Home search scenario")
    if args.public_result and args.scenario not in ("notes-activity", "notes-activity-reboot"):
        parser.error("--public-result requires a Notes Activity scenario")
    args.output.mkdir(mode=0o700)
    expected_source = args.source or os.environ.get("GITHUB_SHA") or subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=Path(__file__).resolve().parent, text=True,
    ).strip()
    result = run_scenario(
        args.scenario, args.bundle.resolve(), args.output.resolve(), args.locale, expected_source,
    )
    if args.scenario == "pointer-sign-out":
        public = pointer_sign_out_public_result(expected_source, args.locale, result)
        (args.output / "public-result.json").write_text(json.dumps(public, indent=2) + "\n")
        sys.exit(0 if public["passed"] else 1)
    if args.files_public_result or args.home_public_result:
        project = home_public_result if args.home_public_result else files_public_result
        public = project(args.scenario, expected_source, result)
        (args.output / "public-result.json").write_text(json.dumps(public, indent=2) + "\n")
        if args.files_public_result:
            print("Files development checks finished.")
        elif public["passed"]:
            print("Home development checks finished.")
        else:
            stage = home_search_failure_stage(args.scenario, expected_source, result)
            print(f"Home development checks failed. Last stage entered: {stage or 'unclassified'}.")
        sys.exit(0 if public["passed"] else 1)
    if args.public_result or args.activity_reboot_public_result:
        fields = activity_public_result(
            args.scenario, expected_source, args.locale, result,
            pinned_reboot=args.activity_reboot_public_result,
        )
        (args.output / "public-result.json").write_text(json.dumps(fields, indent=2) + "\n")
        sys.exit(0 if fields["passed"] else 1)
    else:
        print(json.dumps({key: result.get(key)
                          for key in ("scenario", "locale", "passed", "checks", "error")}))
    sys.exit(exit_code(args.scenario, result))


def exit_code(name: str, result: dict) -> int:
    """0 when everything passed or only the known failures failed; else 1.

    Prints a GitHub Actions warning for a known failure, and a notice when a
    known failure no longer fails.
    """
    passed = result.get("passed")
    if type(passed) is not bool or result.get("error") or result.get("cleanup failures"):
        return 1
    checks = result.get("checks")
    if (not isinstance(checks, dict) or not checks
            or any(type(observed) is not bool for observed in checks.values())):
        return 1
    if passed:
        if not all(checks.values()):
            return 1
        if name in INTERMITTENT:
            issue = KNOWN_FAILURES[name][0]
            print(f"::notice::{name} ({result['locale']}) kept every key this run; "
                  f"{issue} shows in some runs only, so it is not fixed by this")
        elif name in KNOWN_FAILURES:
            issue = KNOWN_FAILURES[name][0]
            print(f"::notice::{name} passed; the failure from {issue} no longer shows")
        return 0
    issue, known = KNOWN_FAILURES.get(name, ("", set()))
    failed = {check for check, ok in checks.items() if not ok}
    if failed and failed <= known:
        print(f"::warning::{name} ({result['locale']}) fails as known in {issue}: "
              + ", ".join(sorted(failed)))
        return 0
    return 1


if __name__ == "__main__":
    main()
