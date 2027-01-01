#!/usr/bin/env python3
"""Long use of a main-branch Minagi bundle in QEMU: many saves and restarts.

Two parts, both on one Data image:

  cycles  Each cycle starts Minagi, unlocks, opens Notes, Calendar and Files,
          adds one note, one event and one Files item, signs out (the Unlock
          screen must come back) and switches the guest off. After every
          cycle the Data image itself is read (main_image_data.py): every
          note, event and item from earlier cycles must still be there with
          the text that was typed, and e2fsck must find nothing to repair
          beyond the journal replay that every switch-off leaves.
  sizes   A note title and body, an event title and a Files name are typed
          ten ASCII characters past the app's limit. Each must be saved cut
          exactly at the limit (the keys past it are ignored), and everything
          from the cycles must still be there.

Timing is recorded for every cycle: from QEMU start to the serial line that
says the display was taken (result=ok), from Enter on Unlock to the Desktop,
and from Enter on an app to its first screen. Memory is the resident size of
the QEMU process on the host, which includes the guest's RAM as far as the
guest has touched it. Minagi does not report its own memory use on the
serial console, so the guest's view is not measured, and because every cycle
is a fresh boot this shows whether more saved data costs more memory, not
whether memory grows during one long session. With 11 or more cycles (the
first, which registers, is left out) the run fails when the median of the
last five is more than 1.5 times the first five plus half a second (a
slowdown), or memory grows by more than 25%. With fewer, result.json says
the trend was not judged.

The optional same-boot phase repeats the Desktop activation and return input without
signing out, and samples host QEMU RSS and open file descriptors after
each return to the same Desktop. This measures a host process trend under the
development workload. The intervening screen, guest process resources, and
the full M28 load remain unverified.

This takes long, so it runs only from a manually started workflow. It is a
check of main, not 0.2 release acceptance.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import shutil
import statistics
import subprocess
import sys
import time
from collections import Counter
from collections.abc import Callable
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory

from main_image_data import DataError, calendar_titles, read_data
from main_image_evidence import OPTIONAL_CHILD_REAPED, evidence
from run_main_image_flow import (
    DESKTOP_READY, DISPLAY_READY, FAILURE_MARKERS, FlowError, Guest, qcode, scrub_secret,
)
from run_main_image_scenarios import Scenario, guard_guest_input, guard_guest_text

LOGIN_COMMITTED = "nagi-init: release Login session committed"
LOGIN_REVOKED = "nagi-init: release Login revoked stage="
OOM = re.compile(r"out of memory|oom-kill|oom_reaper", re.I)

# Notes: MAX_TITLE_INPUT_BYTES and MAX_BODY_INPUT_BYTES (bytes; the body
# limit is per paragraph) in user/nagi-notes/src/product_surface.rs.
# Calendar: 64 characters in a title, crates/nagi-calendar-input-adapter/src/
# editor.rs. Files: NAME_LIMIT (bytes) in apps/nagi-files/src/key_input.rs.
# Only ASCII is typed, so bytes and characters are the same here; how a
# multi-byte character at the limit is handled is not tested.
NOTE_TITLE_LIMIT = 128
NOTE_BODY_LIMIT = 4096
EVENT_TITLE_LIMIT = 64
FILES_NAME_LIMIT = 255


def type_long(guest: Guest, text: str, *, before_key: Callable[[], None]) -> None:
    """Type long text at Guest.type's pace, checking before each key.

    After every 50 keys the guest is given time to draw what it has
    (Guest.pause). Faster typing (some 14 keys a second) lost keys after
    many saved notes in QEMU's software CPU. The saved text is read back
    from Data afterwards, so a lost key shows up as a failed check, not as
    a silent pass.
    """
    keys = guard_guest_input(guest.keys, before_key)
    for index, char in enumerate(text, start=1):
        keys(qcode(char))
        if index % 50 == 0:
            guest.pause()
    if len(text) % 50:
        guest.pause()


def calendar_title(snapshot: bytes, start: bytes) -> str | None:
    """The first stored Calendar title that begins with the requested bytes."""
    return next((title for title in calendar_titles(snapshot)
                 if title.encode().startswith(start)), None)


def rss_kib(guest: Guest) -> int:
    status = Path(f"/proc/{guest.process.pid}/status").read_text()
    for line in status.splitlines():
        fields = line.split()
        if len(fields) == 3 and fields[0] == "VmRSS:" and fields[2] == "kB":
            value = int(fields[1])
            if value > 0:
                return value
    raise ValueError("missing or invalid host QEMU resident memory")


def descriptor_kind(target: str) -> str:
    if target.startswith("socket:["):
        return "socket"
    if target.startswith("pipe:["):
        return "pipe"
    if target.startswith(("memfd:", "/memfd:")):
        return "memfd"
    if target.startswith("anon_inode:kvm"):
        return "kvm"
    if target.startswith("anon_inode:"):
        name = target.removeprefix("anon_inode:").strip("[]")
        if name in ("eventfd", "eventpoll", "timerfd", "signalfd", "io_uring", "inotify"):
            return name
        return "anon_inode_other"
    return "path" if target.startswith("/") else "other"


def descriptor_counts(directory: Path) -> dict[str, int]:
    # Sample the directory once. A raced readlink still contributes to the
    # original total, with an unknown kind. Never record descriptor targets.
    counts: Counter[str] = Counter()
    for entry in list(directory.iterdir()):
        try:
            kind = descriptor_kind(str(entry.readlink()))
        except OSError:
            kind = "unavailable"
        counts[kind] += 1
    return dict(sorted(counts.items()))


def qemu_resources(guest: Guest) -> tuple[int, dict[str, int]]:
    if guest.process.poll() is not None:
        raise FlowError("QEMU stopped before a resource sample")
    rss = rss_kib(guest)
    counts = descriptor_counts(Path(f"/proc/{guest.process.pid}/fd"))
    if guest.process.poll() is not None or not counts:
        raise FlowError("QEMU did not have a live descriptor sample")
    return rss, counts


def first_change(guest: Guest, key: str, scratch: Path, timeout: float = 30.0, *,
                 before_input: Callable[[], None] | None = None) -> float:
    """Seconds from pressing key until the screen first differs."""
    before = guest.screen(scratch)
    if before_input is not None:
        before_input()
    started = time.monotonic()
    guest.keys(key)
    while time.monotonic() - started < timeout:
        if guest.screen(scratch) != before:
            elapsed = time.monotonic() - started
            if elapsed >= timeout:
                break
            return round(elapsed, 2)
        time.sleep(0.05)
    raise FlowError(f"the screen did not change within {timeout:.0f} s of {key}")


def wait_timed(guest: Guest, marker: str, started: float, timeout: float) -> float:
    deadline = started + timeout
    remaining = deadline - time.monotonic()
    if remaining > 0:
        guest.wait_for(marker, remaining)
        observed = time.monotonic()
        if observed < deadline:
            return round(observed - started, 2)
    raise FlowError(f"timed out after {timeout:.0f} s waiting for {marker!r}")


class LongRun:
    def __init__(self, bundle: Path, output: Path, locale: str, cycles: int) -> None:
        self.s = Scenario(bundle, output, locale)
        self.cycles = cycles
        self.timings: list[dict] = []
        self.boot_media: list[dict] = []
        self.checks: dict[str, bool] = {}
        self.sizes: dict[str, object] = {}
        self.repairs: dict[str, list[str]] = {}  # e2fsck repairs, by when
        self.unlock_screen = b""
        self.same_boot_samples: list[dict[str, int | dict[str, int]]] = []

    def start(self, cycle: int) -> tuple[Guest, dict]:
        s = self.s
        started = time.monotonic()
        guest = s.boot()
        try:
            disks = guest.boot_media(s.bundle)
            s.verify_data_identity()
            self.boot_media.append({"cycle": cycle, "disks": disks})
            timing: dict[str, float] = {"cycle": cycle}
            if cycle == 1:
                s.register(guest)
            else:
                timing["to display taken"] = wait_timed(guest, DISPLAY_READY, started, 120)
                line = [line for line in guest.lines() if DISPLAY_READY in line][-1]
                if not line.rstrip().endswith("result=ok"):
                    raise FlowError(f"the display did not start in cycle {cycle}: {line.strip()}")
            self.unlock_screen = guest.settle(s.run / "pending.png")
            self.require_pending_unlock(guest)
            guest.type(s.password)
            self.require_pending_unlock(guest)
            unlock = time.monotonic()
            guest.keys("ret")
            desktop_latency = wait_timed(guest, DESKTOP_READY, unlock, 120)
            self.require_original_session(guest)
            guest.settle(s.run / "pending.png")
            self.require_original_session(guest)
            if guest.process.poll() is not None:
                raise FlowError("guest exited before Desktop timing was confirmed")
            resident_kib = rss_kib(guest)
            self.require_original_session(guest)
            if guest.process.poll() is not None:
                raise FlowError("guest exited while measuring Desktop memory")
            timing["unlock to desktop"] = desktop_latency
            timing["qemu rss mib at desktop"] = round(resident_kib / 1024, 1)
        except BaseException as startup_error:
            try:
                guest.stop()
            except (OSError, RuntimeError, TimeoutError) as cleanup_error:
                raise startup_error from cleanup_error
            raise
        return guest, timing

    def require_pending_unlock(self, guest: Guest) -> None:
        lines = guest.lines()
        self.require_healthy_serial(lines, guest.boot)
        if any(line in (LOGIN_COMMITTED, DESKTOP_READY) for line in lines):
            raise FlowError("Session or Desktop already started before Unlock input")
        if guest.process.poll() is not None:
            raise FlowError("guest exited before Unlock input")

    @staticmethod
    def require_clean_stop(guest: Guest) -> None:
        if guest.process.returncode != 0:
            raise FlowError(f"boot {guest.boot} did not stop cleanly (exit {guest.process.returncode})")
        LongRun.require_healthy_serial(guest.lines(), guest.boot)

    @staticmethod
    @contextmanager
    def stop_after_operations(guest: Guest):
        try:
            yield
        except BaseException as operation_error:
            try:
                guest.stop()
            except (OSError, RuntimeError, TimeoutError, subprocess.SubprocessError) as cleanup_error:
                raise operation_error from cleanup_error
            raise
        else:
            clean_stop = guest.stop()
            if guest.process.returncode == 0 and clean_stop is not True:
                raise FlowError(f"QMP did not acknowledge the stop for boot {guest.boot}")

    @staticmethod
    def require_healthy_serial(lines: list[str], boot: int) -> None:
        if any(marker in line for line in lines for marker in FAILURE_MARKERS):
            raise FlowError(f"boot {boot} serial reports a fatal guest error")
        if any(OOM.search(line) for line in lines):
            raise FlowError(f"boot {boot} serial reports a guest OOM")

    def open_app(self, guest: Guest, timing: dict, app: str, tab: bool) -> None:
        if tab:
            self.require_original_session(guest)
            if guest.process.poll() is not None:
                raise FlowError("guest exited before app selection")
            guest.keys("tab")
            guest.pause()
        def require_activation() -> None:
            self.require_original_session(guest)
            if guest.process.poll() is not None:
                raise FlowError("guest exited before app activation")

        require_activation()
        latency = first_change(guest, "ret", self.s.run / "pending.png",
                               before_input=require_activation)
        guest.settle(self.s.run / "pending.png")
        self.require_original_session(guest)
        if guest.process.poll() is not None:
            raise FlowError("guest exited before the app frame was confirmed")
        timing[f"open {app}"] = latency

    def send_sign_out(self, guest: Guest) -> None:
        for group in (("esc",), ("tab", "tab"), ("ret",)):
            for key in group:
                self.require_live_session(guest, "sign-out input")
                guest.keys(key)
            if group != ("ret",):
                guest.pause()

    def require_live_session(self, guest: Guest, stage: str) -> None:
        self.require_original_session(guest)
        if guest.process.poll() is not None:
            raise FlowError(f"guest exited before {stage}")

    def cycle(self, number: int) -> None:
        s = self.s
        guest, timing = self.start(number)

        def require_cycle_input() -> None:
            self.require_live_session(guest, "cycle input")

        keys = guard_guest_input(guest.keys, require_cycle_input)
        type_text = guard_guest_text(guest, require_cycle_input)
        with self.stop_after_operations(guest):
            self.open_app(guest, timing, "notes", tab=False)
            s.note(guest, f"Cycle {number:02d}", f"Saved in cycle {number}.",
                   first=number == 1, before_input=require_cycle_input)
            guest.pause()
            keys("esc")
            guest.pause()
            self.open_app(guest, timing, "calendar", tab=True)
            keys("n")
            guest.pause()
            type_text(f"Cycle {number:02d} review")
            keys("ret")
            guest.pause()
            keys("esc")  # event view -> day view
            guest.pause()
            keys("esc")
            guest.pause()
            self.open_app(guest, timing, "files", tab=True)
            keys("n")
            guest.pause()
            type_text(f"cycle-{number:02d}")
            keys("ret")
            guest.pause()
            resident_kib = rss_kib(guest)
            self.require_original_session(guest)
            if guest.process.poll() is not None:
                raise FlowError("guest exited while measuring memory after apps")
            timing["qemu rss mib after apps"] = round(resident_kib / 1024, 1)
            if number in (1, self.cycles):
                s.shot(guest, f"files-cycle-{number:02d}", f"Files in cycle {number}")
            self.send_sign_out(guest)
            sign_out_frame = guest.settle(s.run / "pending.png")
            self.require_live_session(guest, "confirming sign-out")
            if sign_out_frame != self.unlock_screen:
                raise FlowError(f"cycle {number} sign-out did not return to Unlock")
        self.require_clean_stop(guest)
        self.require_original_session(guest)
        s.verify_data_identity()
        view = read_data(s.data, expected_identity=s.data_identity)
        s.verify_data_identity()
        if view.repairs:
            self.repairs[f"after cycle {number}"] = view.repairs
        if not self.kept(view, number):
            self.checks[f"everything from cycles 1-{number} kept after cycle {number}"] = False
            raise FlowError(f"Data lost something saved in cycles 1-{number}")
        timing["signed out"] = True
        self.timings.append(timing)

    @staticmethod
    def kept(view, upto: int) -> bool:
        """Every note, event and item from cycles 1 to upto, with its text."""
        return all(
            (note := view.note(f"Cycle {earlier:02d}")) is not None
            and note.body == f"Saved in cycle {earlier}." and not note.deleted
            and view.event(f"Cycle {earlier:02d} review")
            and f"cycle-{earlier:02d}" in view.files
            for earlier in range(1, upto + 1))

    def sizes_part(self) -> None:
        s = self.s
        # Ten characters past each limit, so that a lost key cannot make text
        # without a limit look cut at it. The last character kept is not a space.
        past = "X" * 10
        title = ("Long title " * 20)[:NOTE_TITLE_LIMIT] + past
        body = ("Notes body text. " * 300)[:NOTE_BODY_LIMIT] + past
        event = ("Long event " * 40)[:EVENT_TITLE_LIMIT] + past
        name = ("long-name-" * 30)[:FILES_NAME_LIMIT] + past.lower()
        guest, timing = self.start(self.cycles + 1)

        def require_size_input() -> None:
            self.require_live_session(guest, "size-limit input")

        keys = guard_guest_input(guest.keys, require_size_input)
        def confirm_sign_out() -> None:
            self.require_live_session(guest, "confirming sign-out")
            if guest.last != self.unlock_screen:
                raise FlowError("size-limit sign-out did not return to Unlock")

        with self.stop_after_operations(guest):
            keys("ret")  # Notes
            guest.pause()
            keys("n")
            guest.pause()
            type_long(guest, title, before_key=require_size_input)
            keys("ret")
            guest.pause()
            keys("tab")
            guest.pause()
            type_long(guest, body, before_key=require_size_input)
            keys("ret")
            s.shot(guest, "notes-at-limit", "note title and body typed past their limits")
            keys("esc")
            guest.pause()
            keys("tab")
            guest.pause()
            keys("ret")  # Calendar
            guest.pause()
            keys("n")
            guest.pause()
            type_long(guest, event, before_key=require_size_input)
            keys("ret")
            s.shot(guest, "calendar-long-title", "long event title")
            keys("esc")
            guest.pause()
            keys("esc")
            guest.pause()
            keys("tab")
            guest.pause()
            keys("ret")  # Files
            guest.pause()
            keys("n")
            guest.pause()
            type_long(guest, name, before_key=require_size_input)
            keys("ret")
            s.shot(guest, "files-long-name", "Files name typed past 255 bytes")
            self.send_sign_out(guest)
            s.shot(
                guest, "signed-out-after-sizes", "signed out",
                before_publish=confirm_sign_out,
            )
        self.require_clean_stop(guest)
        self.require_original_session(guest)
        s.verify_data_identity()
        view = read_data(s.data, expected_identity=s.data_identity)
        s.verify_data_identity()
        if view.repairs:
            self.repairs["after the size limits"] = view.repairs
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
        self.checks["everything from the cycles kept after the size limits"] = self.kept(
            view, self.cycles)

    def trends(self) -> dict[str, object]:
        """Compare the first and last five cycles after the first one.

        Needs 11 cycles so that the two groups do not overlap.
        """
        complete = len(self.timings) == self.cycles and all(
            type(timing.get("cycle")) is int and timing["cycle"] == cycle
            for cycle, timing in enumerate(self.timings, start=1)
        )
        if not complete:
            self.checks["trend cycles are complete and ordered"] = False
            return {"not judged": "cycle identities are incomplete or unordered"}
        if self.cycles < 11:
            return {"not judged": f"{self.cycles} cycles; 11 or more are needed"}
        self.checks["trend cycles are complete and ordered"] = True
        report: dict[str, object] = {}
        for key in (
            "to display taken", "unlock to desktop", "qemu rss mib at desktop",
            "open notes", "open calendar", "open files", "qemu rss mib after apps",
        ):
            values = [timing.get(key) for timing in self.timings[1:]]
            if not all(type(value) in (int, float) and math.isfinite(value) and value >= 0
                       for value in values):
                report[key] = {"not judged": "incomplete samples"}
                self.checks[f"{key} does not grow with use"] = False
                continue
            first, last = statistics.median(values[:5]), statistics.median(values[-5:])
            limit = first * 1.25 if key.startswith("qemu rss") else first * 1.5 + 0.5
            report[key] = {"first five": first, "last five": last, "limit": round(limit, 2)}
            self.checks[f"{key} does not grow with use"] = last <= limit
        return report

    @staticmethod
    def require_original_session(guest: Guest) -> None:
        LongRun.require_original_session_lines(guest.lines(), guest.boot)

    @staticmethod
    def require_original_session_lines(lines: list[str], boot: int) -> None:
        LongRun.require_healthy_serial(lines, boot)
        if any(line.startswith("nagi-init: release application rejected (") for line in lines):
            raise FlowError("boot serial reports that a Desktop application was rejected")
        if any(line.startswith(LOGIN_REVOKED) for line in lines):
            raise FlowError("boot serial reports that Session continuity was revoked")
        lifecycle = [line for line in lines if line in (LOGIN_COMMITTED, DESKTOP_READY)]
        if lifecycle != [LOGIN_COMMITTED, DESKTOP_READY]:
            raise FlowError("boot serial does not show the original Session and Desktop")

    @staticmethod
    def optional_child_reaped(observed: bytes, boot: int) -> bool:
        serial = observed.decode(errors="replace")
        LongRun.require_original_session_lines(serial.splitlines(), boot)
        complete, _, trailing = serial.rpartition("\n")
        lifecycle = [
            line for raw in complete.split("\n")
            if (line := raw.rstrip("\r")) in (LOGIN_COMMITTED, DESKTOP_READY, OPTIONAL_CHILD_REAPED)
        ]
        expected = [LOGIN_COMMITTED, DESKTOP_READY]
        if lifecycle == expected:
            return False
        if lifecycle != [*expected, OPTIONAL_CHILD_REAPED] or trailing.startswith(OPTIONAL_CHILD_REAPED):
            raise FlowError("optional child exact reap receipt was duplicated or out of order")
        return True

    def same_boot_part(self, *, require_optional_child_failure: bool = False) -> None:
        guest, _ = self.start(self.s.boots + 1)
        scratch = self.s.run / "pending.png"
        previous_serial = b""

        def observe_optional_child() -> bool:
            nonlocal previous_serial
            observed = guest.serial.read_bytes()
            if not observed.startswith(previous_serial):
                raise FlowError("optional child serial prefix changed")
            reaped = self.optional_child_reaped(observed, guest.boot)
            previous_serial = observed
            return reaped

        def require_continuity(*, guest_stopped: bool = False) -> None:
            if require_optional_child_failure:
                if not observe_optional_child():
                    raise FlowError("missing complete optional child exact reap receipt")
            else:
                self.require_original_session(guest)
            if not guest_stopped and guest.process.poll() is not None:
                raise FlowError("QEMU exited before a Desktop round trip completed")

        with self.stop_after_operations(guest):
            desktop = guest.last
            if not desktop:
                raise FlowError("missing opening Desktop frame")
            if require_optional_child_failure:
                deadline = time.monotonic() + 10
                while not observe_optional_child():
                    if guest.process.poll() is not None or time.monotonic() >= deadline:
                        raise FlowError("missing complete optional child exact reap receipt")
                    time.sleep(0.2)
                if time.monotonic() >= deadline:
                    raise FlowError("optional child exact reap receipt was observed after the deadline")
                require_continuity()
            for cycle in range(13):
                if cycle > 0:
                    require_continuity()
                    guest.keys("ret")
                    if guest.settle(scratch, require_stable=True) == desktop:
                        raise FlowError("activation did not change the Desktop frame")
                    require_continuity()
                    guest.keys("esc")
                    if guest.settle(scratch, require_stable=True) != desktop:
                        raise FlowError("the round trip did not return to the opening Desktop")
                rss, counts = qemu_resources(guest)
                require_continuity()
                self.same_boot_samples.append({
                    "cycle": cycle, "rss_kib": rss,
                    "open_fds": sum(counts.values()), "fd_kinds": counts,
                })
        self.require_clean_stop(guest)
        # The reaped guest can have emitted more serial after the last sample.
        require_continuity(guest_stopped=True)
        if require_optional_child_failure:
            self.checks["Desktop app round trips after optional child exit"] = True

        # The first three app returns let the caches and display warm up.
        # Compare non-overlapping windows from the same QEMU child.
        early = self.same_boot_samples[4:8]
        late = self.same_boot_samples[9:13]
        self.checks["host QEMU RSS is bounded within one boot"] = (
            statistics.median(sample["rss_kib"] for sample in late)
            <= 1.25 * statistics.median(sample["rss_kib"] for sample in early)
        )
        descriptor_baseline = statistics.median(sample["open_fds"] for sample in early)
        late_descriptors = [sample["open_fds"] for sample in late]
        # Allow an isolated excursion only if the count returns to baseline.
        self.checks["host QEMU descriptors return to their baseline"] = (
            sum(count > descriptor_baseline for count in late_descriptors) <= 1
            and late_descriptors[-1] <= descriptor_baseline
        )

    def same_boot_descriptor_trends(self) -> dict | None:
        if [sample["cycle"] for sample in self.same_boot_samples] != list(range(13)):
            return None
        early = [sample["fd_kinds"] for sample in self.same_boot_samples[4:8]]
        late = [sample["fd_kinds"] for sample in self.same_boot_samples[9:13]]
        kinds = sorted({kind for counts in early + late for kind in counts})
        # Category changes can be hidden by the total. Keep this diagnostic
        # separate from the existing pass/fail check on total descriptors.
        return {
            kind: {
                "early_median": statistics.median(counts.get(kind, 0) for counts in early),
                "late_counts": [counts.get(kind, 0) for counts in late],
            }
            for kind in kinds
        }

    def run(self, expected_source: str, *, measure_same_boot: bool = False,
            require_optional_child_failure: bool = False) -> dict:
        s = self.s
        s.run.mkdir(mode=0o700, parents=True)
        result: dict = {"scope": "development_guest", "locale": s.locale,
                        "cycles": self.cycles, "release_accepted": False,
                        "note": "Check of main. Not 0.2 release acceptance."}
        try:
            result.update(evidence(s.bundle, expected_source))
            bundle_has_optional_failure = result.get("optional_child_failure") is True
            if bundle_has_optional_failure != require_optional_child_failure or (
                require_optional_child_failure and not measure_same_boot
            ):
                raise ValueError("optional child failure needs its development bundle and same-boot measurement")
            shutil.copyfile(s.bundle / "data-template.raw", s.data)
            with s.data.open("rb") as data:
                # Keep the verified inode alive across all boots and readbacks.
                copied_digest = hashlib.file_digest(data, "sha256").hexdigest()
                if copied_digest != result["artifacts"]["data-template.raw"]:
                    raise ValueError("initial Data copy differs from the verified template")
                s.data_identity = os.fstat(data.fileno())
                for number in range(1, self.cycles + 1):
                    self.cycle(number)
                self.checks[f"everything from {self.cycles} cycles kept"] = True
                self.checks["signed out in every cycle"] = all(
                    timing["signed out"] for timing in self.timings)
                self.sizes_part()
                if measure_same_boot:
                    self.same_boot_part(require_optional_child_failure=require_optional_child_failure)
                s.verify_data_identity()
            self.checks["no file system damage"] = not self.repairs
            result["trends"] = self.trends()
            result["passed"] = all(self.checks.values())
        except (FlowError, DataError, OSError, RuntimeError, TimeoutError, ValueError) as error:
            result["passed"] = False
            result["error_type"] = type(error).__name__
            detail = str(error)
            if s.password not in detail:
                result["error"] = detail
        finally:
            result.update(checks=self.checks, sizes=self.sizes, timings=self.timings,
                          boot_media=self.boot_media,
                          e2fsck_repairs=self.repairs,
                          steps=s.steps, memory_note="QEMU process RSS on the host, "
                          "not the guest's own memory use")
            if measure_same_boot:
                result["same_boot_host_qemu_samples"] = self.same_boot_samples
                result["same_boot_workload"] = "desktop_activation_and_return"
                trends = self.same_boot_descriptor_trends()
                if trends is not None:
                    result["same_boot_host_qemu_fd_kind_trends"] = trends
            for leftover in ("data.raw", "pending.png", "serial.log", "qmp.sock"):
                (s.run / leftover).unlink(missing_ok=True)
            for log in s.run.glob("serial-boot*.log"):
                shutil.move(log, s.output / log.name)
            leaked = scrub_secret(s.output, s.password)
            if leaked:
                result["passed"] = False
                result.setdefault("error_type", "secret_scrubbed")
                result["evidence_secret_scrubbed"] = True
            with TemporaryDirectory(dir=s.output, prefix=".result-", ignore_cleanup_errors=True) as temp:
                pending = Path(temp) / "result.json"
                pending.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
                pending.replace(s.output / pending.name)
        return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("bundle", type=Path)
    parser.add_argument("output", type=Path, help="new directory")
    parser.add_argument("--locale", choices=("en", "ja"), required=True)
    parser.add_argument("--cycles", type=int, default=30)
    parser.add_argument("--measure-same-boot", action="store_true",
                        help="measure host QEMU once per Desktop activation and return in one boot")
    parser.add_argument("--require-optional-child-failure", action="store_true",
                        help="require exact reap of the development SDK child before same-boot input")
    args = parser.parse_args()
    if args.cycles < 1:
        parser.error("--cycles must be at least 1")
    args.output.mkdir(mode=0o700)
    expected_source = os.environ.get("GITHUB_SHA") or subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=Path(__file__).resolve().parent,
        text=True,
    ).strip()
    result = LongRun(args.bundle.resolve(), args.output.resolve(), args.locale, args.cycles).run(
        expected_source, measure_same_boot=args.measure_same_boot,
        require_optional_child_failure=args.require_optional_child_failure,
    )
    print(json.dumps({key: result.get(key) for key in ("locale", "cycles", "passed", "error",
                                                       "trends", "sizes")}))
    sys.exit(0 if result["passed"] else 1)


if __name__ == "__main__":
    main()
