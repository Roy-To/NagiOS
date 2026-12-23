#!/usr/bin/env python3
"""Long use of a main-branch Minagi bundle in QEMU: many saves and restarts.

Two parts, both on one Data image:

  cycles  Each cycle starts Minagi, unlocks, opens Notes, Calendar and Files,
          adds one note, one event and one Files item, signs out and switches
          the guest off. After every cycle the Data image itself is read
          (main_image_data.py): every note, event and item from earlier cycles
          must still be there with the text that was typed.
  sizes   A note title and body, an event title and a Files name are typed
          past the app's limit. Each must be saved cut exactly at the limit
          (the keys past it are ignored), and nothing saved earlier may be lost.

Timing is recorded for every cycle: from QEMU start to the Unlock screen,
from Enter on Unlock to the Desktop, and from Enter on an app to its first
screen. Memory is the resident size of the QEMU process on the host, which
includes the guest's RAM as far as the guest has touched it. Minagi does not
report its own memory use on the serial console, so the guest's view is not
measured. The run fails when the median of the last five cycles is more than
1.5 times the first five plus half a second (a slowdown), or uses 25% more
memory.

This takes long, so it runs only from a manually started workflow. It is a
check of main, not 0.2 release acceptance.
"""

from __future__ import annotations

import argparse
import json
import shutil
import statistics
import struct
import sys
import time
from pathlib import Path

from main_image_data import DataError, read_data
from run_main_image_flow import (
    DESKTOP_READY, DISPLAY_READY, FlowError, Guest, qcode, scrub_secret,
)
from run_main_image_scenarios import Scenario, sign_out
from run_qemu_child import qmp_command

# Notes product_surface.rs MAX_TITLE_INPUT_BYTES and MAX_BODY_INPUT_BYTES;
# the Calendar editor (nagi-calendar-input-adapter) takes 64 characters in a
# title; Files stops at 255, the longest name ext4 allows. All ASCII here.
NOTE_TITLE_LIMIT = 128
NOTE_BODY_LIMIT = 4096
EVENT_TITLE_LIMIT = 64
FILES_NAME_LIMIT = 255


def fast_type(guest: Guest, text: str) -> None:
    """Type long text about twice as fast as Guest.type (some 14 keys a second).

    At about 32 keys a second some keys of a long note body were lost in
    QEMU's software CPU; at this pace 3,000 characters arrived whole. The
    saved text is read back from Data afterwards, so a lost key shows up as
    a failed check, not as a silent pass.
    """
    for char in text:
        keys = [{"type": "qcode", "data": part} for part in qcode(char).split("+")]
        qmp_command(guest.socket, "send-key", 5, arguments={"keys": keys, "hold-time": 30})
        time.sleep(0.07)


def calendar_title(snapshot: bytes, start: bytes) -> str | None:
    """The first length-prefixed title in a Calendar snapshot that begins with start."""
    at = snapshot.find(start)
    while at >= 0:
        if at >= 4:
            length = struct.unpack("<I", snapshot[at - 4:at])[0]
            if len(start) <= length <= 4096 and at + length <= len(snapshot):
                return snapshot[at:at + length].decode(errors="replace")
        at = snapshot.find(start, at + 1)
    return None


def rss_kib(guest: Guest) -> int:
    status = Path(f"/proc/{guest.process.pid}/status").read_text()
    return next(int(line.split()[1]) for line in status.splitlines()
                if line.startswith("VmRSS:"))


def first_change(guest: Guest, key: str, scratch: Path, timeout: float = 30.0) -> float:
    """Seconds from pressing key until the screen first differs."""
    before = guest.screen(scratch)
    started = time.monotonic()
    guest.keys(key)
    while time.monotonic() - started < timeout:
        if guest.screen(scratch) != before:
            return round(time.monotonic() - started, 2)
        time.sleep(0.05)
    raise FlowError(f"the screen did not change within {timeout:.0f} s of {key}")


def wait_timed(guest: Guest, marker: str, started: float, timeout: float) -> float:
    guest.wait_for(marker, timeout)
    return round(time.monotonic() - started, 2)


class LongRun:
    def __init__(self, bundle: Path, output: Path, locale: str, cycles: int) -> None:
        self.s = Scenario(bundle, output, locale)
        self.cycles = cycles
        self.timings: list[dict] = []
        self.checks: dict[str, bool] = {}
        self.sizes: dict[str, object] = {}

    def start(self, cycle: int) -> tuple[Guest, dict]:
        s = self.s
        started = time.monotonic()
        guest = s.boot()
        timing: dict[str, float] = {"cycle": cycle}
        if cycle == 1:
            s.register(guest)
        else:
            timing["to unlock screen"] = wait_timed(guest, DISPLAY_READY, started, 120)
        guest.settle(s.run / "pending.png")
        guest.type(s.password)
        unlock = time.monotonic()
        guest.keys("ret")
        timing["unlock to desktop"] = wait_timed(guest, DESKTOP_READY, unlock, 120)
        guest.settle(s.run / "pending.png")
        timing["qemu rss mib at desktop"] = round(rss_kib(guest) / 1024, 1)
        return guest, timing

    def open_app(self, guest: Guest, timing: dict, app: str, tab: bool) -> None:
        if tab:
            guest.keys("tab")
            guest.pause()
        timing[f"open {app}"] = first_change(guest, "ret", self.s.run / "pending.png")
        guest.settle(self.s.run / "pending.png")

    def cycle(self, number: int) -> None:
        s = self.s
        guest, timing = self.start(number)
        try:
            self.open_app(guest, timing, "notes", tab=False)
            s.note(guest, f"Cycle {number:02d}", f"Saved in cycle {number}.", first=number == 1)
            guest.pause()
            guest.keys("esc")
            guest.pause()
            self.open_app(guest, timing, "calendar", tab=True)
            guest.keys("n")
            guest.pause()
            guest.type(f"Cycle {number:02d} review")
            guest.keys("ret")
            guest.pause()
            guest.keys("esc")  # event view -> day view
            guest.pause()
            guest.keys("esc")
            guest.pause()
            self.open_app(guest, timing, "files", tab=True)
            guest.keys("n")
            guest.pause()
            guest.type(f"cycle-{number:02d}")
            guest.keys("ret")
            guest.pause()
            timing["qemu rss mib after apps"] = round(rss_kib(guest) / 1024, 1)
            if number in (1, self.cycles):
                s.shot(guest, f"files-cycle-{number:02d}", f"Files in cycle {number}")
            guest.keys("esc")
            guest.pause()
            guest.keys("tab", "tab")  # Settings, then Sign out
            guest.pause()
            guest.keys("ret")
            guest.pause()
        finally:
            guest.stop()
        self.timings.append(timing)
        view = read_data(s.data)
        kept = all(
            (note := view.note(f"Cycle {earlier:02d}")) is not None
            and note.body == f"Saved in cycle {earlier}." and not note.deleted
            and view.event(f"Cycle {earlier:02d} review")
            and f"cycle-{earlier:02d}" in view.files
            for earlier in range(1, number + 1))
        if not kept:
            self.checks[f"everything from cycles 1-{number} kept after cycle {number}"] = False
            raise FlowError(f"Data lost something saved in cycles 1-{number}")

    def sizes_part(self) -> None:
        s = self.s
        # None of these ends in a space at its limit.
        title = ("Long title " * 20)[:NOTE_TITLE_LIMIT + 1]
        body = ("Notes body text. " * 300)[:NOTE_BODY_LIMIT + 1]
        event = ("Long event " * 40)[:EVENT_TITLE_LIMIT + 1]
        name = ("long-name-" * 30)[:FILES_NAME_LIMIT + 1]
        guest, timing = self.start(self.cycles + 1)
        try:
            guest.keys("ret")  # Notes
            guest.pause()
            guest.keys("n")
            guest.pause()
            fast_type(guest, title)
            guest.keys("ret")
            guest.pause()
            guest.keys("tab")
            guest.pause()
            fast_type(guest, body)
            guest.keys("ret")
            s.shot(guest, "notes-at-limit", "note title and body typed past their limits")
            guest.keys("esc")
            guest.pause()
            guest.keys("tab")
            guest.pause()
            guest.keys("ret")  # Calendar
            guest.pause()
            guest.keys("n")
            guest.pause()
            fast_type(guest, event)
            guest.keys("ret")
            s.shot(guest, "calendar-long-title", "long event title")
            guest.keys("esc")
            guest.pause()
            guest.keys("esc")
            guest.pause()
            guest.keys("tab")
            guest.pause()
            guest.keys("ret")  # Files
            guest.pause()
            guest.keys("n")
            guest.pause()
            fast_type(guest, name)
            guest.keys("ret")
            s.shot(guest, "files-long-name", "Files name typed past 255 bytes")
            guest.keys("esc")
            guest.pause()
            sign_out(s, guest, 2, "signed-out-after-sizes")
        finally:
            guest.stop()
        view = read_data(s.data)
        note = next((note for note in view.notes.values() if note.title.startswith("Long title")),
                    None)
        saved_event = calendar_title(view.calendar, b"Long event")
        files = [item for item in view.files if item.startswith("long-name-")]
        self.sizes = {
            "note title typed / saved": [len(title), len(note.title) if note else None],
            "note body typed / saved": [len(body), len(note.body) if note else None],
            "event title typed / saved": [len(event), len(saved_event) if saved_event else None],
            "Files name typed / saved": [len(name), len(files[0]) if files else None],
        }
        self.checks["note title cut at its limit"] = (
            note is not None and note.title == title[:NOTE_TITLE_LIMIT])
        self.checks["note body cut at its limit"] = (
            note is not None and note.body == body[:NOTE_BODY_LIMIT])
        self.checks["event title cut at its limit"] = saved_event == event[:EVENT_TITLE_LIMIT]
        self.checks["Files name cut at its limit"] = files == [name[:FILES_NAME_LIMIT]]
        self.checks["cycles kept after the size limits"] = all(
            view.note(f"Cycle {number:02d}") is not None for number in range(1, self.cycles + 1))

    def trends(self) -> dict[str, dict]:
        report = {}
        if len(self.timings) < 10:
            return report
        for key in self.timings[1]:
            if key == "cycle":
                continue
            values = [timing[key] for timing in self.timings[1:] if key in timing]
            first, last = statistics.median(values[:5]), statistics.median(values[-5:])
            limit = first * 1.25 if key.startswith("qemu rss") else first * 1.5 + 0.5
            report[key] = {"first five": first, "last five": last, "limit": round(limit, 2)}
            self.checks[f"{key} does not grow with use"] = last <= limit
        return report

    def run(self) -> dict:
        s = self.s
        s.run.mkdir(mode=0o700, parents=True)
        shutil.copyfile(s.bundle / "data-template.raw", s.data)
        result: dict = {"locale": s.locale, "cycles": self.cycles,
                        "note": "Check of main. Not 0.2 release acceptance."}
        try:
            for number in range(1, self.cycles + 1):
                self.cycle(number)
            self.checks[f"everything from {self.cycles} cycles kept"] = True
            self.sizes_part()
            result["trends"] = self.trends()
            result["passed"] = all(self.checks.values())
        except (FlowError, DataError, OSError, RuntimeError, TimeoutError) as error:
            result["passed"] = False
            result["error"] = str(error)
        finally:
            result.update(checks=self.checks, sizes=self.sizes, timings=self.timings,
                          steps=s.steps, memory_note="QEMU process RSS on the host, "
                          "not the guest's own memory use")
            for leftover in ("data.raw", "pending.png", "serial.log", "qmp.sock"):
                (s.run / leftover).unlink(missing_ok=True)
            for log in s.run.glob("serial-boot*.log"):
                shutil.move(log, s.output / log.name)
            leaked = scrub_secret(s.output, s.password)
            if leaked:
                result["passed"] = False
                result["error"] = "the test password appeared in: " + ", ".join(leaked)
            (s.output / "result.json").write_text(json.dumps(result, indent=2) + "\n")
        return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("bundle", type=Path)
    parser.add_argument("output", type=Path, help="new directory")
    parser.add_argument("--locale", choices=("en", "ja"), required=True)
    parser.add_argument("--cycles", type=int, default=30)
    args = parser.parse_args()
    if args.cycles < 1:
        parser.error("--cycles must be at least 1")
    args.output.mkdir(mode=0o700)
    result = LongRun(args.bundle.resolve(), args.output.resolve(), args.locale, args.cycles).run()
    print(json.dumps({key: result.get(key) for key in ("locale", "cycles", "passed", "error",
                                                       "trends", "sizes")}))
    sys.exit(0 if result["passed"] else 1)


if __name__ == "__main__":
    main()
