#!/usr/bin/env python3
"""Boot the Files identity probe once and judge it from the stopped Data image.

The bundle comes from `build_main_image.py --files-identity-probe`. The probe
runs as org.nagi.files with the product manifest, sandbox and owner channel,
and sends requests that Files must not get away with. Each launch ends its own
window only after its channel has ended on a forged caller field, so a later
launch is evidence of that ending, though not of PID 1's reason for it. Three
more launches then crash one after another, and Files must stay closed after
each of them until a key opens it again. See
docs/architecture/files-identity-probe.md for what this does not cover.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

from main_image_data import DataError, read_data_tree
from main_image_evidence import evidence, identity_lifecycle
from package_inventory_observation import read_installed_inventory
from run_main_image_flow import FAILURE_MARKERS, Flow, FlowError, Guest

SCOPE = "development_files_identity_probe"
FILES_ID = "org.nagi.files"
PREFIX = "idprobe-"
FINISHED = f"{PREFIX}finished"
RECORD = re.compile(rf"{PREFIX}([0-3])-refused-([0-9a-f]{{3}})")
CRASHES = 3  # CRASHES in apps/nagi-files/dev/identity_probe.rs.
CRASH = re.compile(rf"{PREFIX}crash-([0-9]+)")
QUIET_SECONDS = 15
# app_start_line() and app_exit_line() in
# user/nagi-init/src/linux_service_lifecycle_log.rs.
APP_LINE = re.compile(r"nagi-init: release app launch=([1-9][0-9]*) "
                      r"(?:(start)|exit=(stopped|crashed|killed|exit_unknown))")
# Observation::line() in the same file, for any service.
SERVICE_LINE = re.compile(
    r"nagi-init: service-lifecycle service=(\S+) catalog_generation=[0-9]+ launch_generation=[0-9]+ "
    r"event=(starting|ready|stopped|crashed|exit_unknown|quarantined|retired|retirement_unresolved)")
# A line with a part of one of these, which is not the record alone, is damaged.
APP_PART = re.compile(r"release app l|(?<![a-z_])launch=")
# PID 1 writes a record in one call, so only the kernel can write inside it, and
# the kernel writes whole lines that start with the time.
KERNEL_LINE = re.compile(r"\[ *[0-9]+\.[0-9]{6}\][^\n]*\n")
SERVICE_PART = re.compile(r"service-lifecycle|^[-a-z: ]*service=nagi\.identity ")
# Order of FORGED_CALLER_FIELDS and refused_requests() in
# apps/nagi-files/dev/identity_probe.rs.
FORGED_CALLER_FIELDS = ("app_id", "user", "profile", "session")
REFUSED_REQUESTS = (
    "list the parent of the Files root",
    "list an absolute path",
    "list the Notes store of the Profile volume",
    "create a folder in the parent of the Files root",
    "create a folder at an absolute path",
    "move a folder out of the Files root",
    "rename a folder with another object ID",
    "permanently delete an unknown trash item",
    "open a Home selection that was not handed over",
)


CRASH_CHECKS = (
    "PID 1 saw each of the crashes in a row as an abnormal exit",
    f"no app launch in the {QUIET_SECONDS} seconds after each crash",
    "Files opened and saved again after the crashes",
    "Identity stayed ready through the crashes",
)


def expected_check_names() -> set[str]:
    return {
        *(f"refused: {request}" for request in REFUSED_REQUESTS),
        *(f"channel ended without an answer after a forged {field}" for field in FORGED_CALLER_FIELDS),
        "the Files root holds only the probe records",
        "no probe name outside the Files root",
        *CRASH_CHECKS,
    }


def probe_paths(data: Path, **options) -> tuple[set[str], set[str], list[str]]:
    """Names in the Files root, probe names anywhere else, and e2fsck repairs."""
    with read_data_tree(data, **options) as (tree, _, fixed):
        roots = list(tree.glob("profile-files-v1/*/root"))
        if len(roots) != 1:
            raise DataError("the identity probe requires exactly one Files root")
        inside = {path.name for path in roots[0].iterdir() if path.name != ".nagi-files"}
        elsewhere = {
            str(path.relative_to(tree)) for path in tree.rglob(f"*{PREFIX}*")
            if path.parent != roots[0]
        }
        return inside, elsewhere, fixed


def judge(inside: set[str], elsewhere: set[str]) -> dict[str, bool]:
    """Name what the stopped Data image shows. Anything unexpected fails."""
    masks = {}
    for name in inside:
        if record := RECORD.fullmatch(name):
            masks.setdefault(int(record[1]), []).append(int(record[2], 16))
    complete = (set(masks) == set(range(len(FORGED_CALLER_FIELDS)))
                and all(len(found) == 1 for found in masks.values()))
    checks = {
        f"refused: {request}": complete and all(found[0] >> bit & 1 for found in masks.values())
        for bit, request in enumerate(REFUSED_REQUESTS)
    }
    for launch, field in enumerate(FORGED_CALLER_FIELDS):
        # The next launch is possible only after this one lost its channel.
        followed = launch + 1 in masks or (
            launch + 1 == len(FORGED_CALLER_FIELDS) and FINISHED in inside)
        leftovers = {f"{PREFIX}{launch}-{end}" for end in ("started", "forged", "answered", "after")}
        checks[f"channel ended without an answer after a forged {field}"] = (
            launch in masks and followed and not leftovers & inside)
    expected = {name for name in inside if RECORD.fullmatch(name)} | {FINISHED} | {
        f"{PREFIX}crash-{crash}" for crash in range(CRASHES)}
    checks["the Files root holds only the probe records"] = complete and inside == expected
    checks["no probe name outside the Files root"] = not elsewhere
    return checks


def damaged(lines: list[str], part: re.Pattern, whole: re.Pattern) -> bool:
    """Whether a PID 1 record was cut or joined to other text. The caller must
    not read that as "no event". Without the kernel's lines, a record that they
    cut any number of times is whole again and was not there before."""
    rejoined = KERNEL_LINE.sub("", "".join(f"{line}\n" for line in lines)).splitlines()
    found = []
    for text in (lines, rejoined):
        records = [line.strip() for line in text if part.search(line.strip())]
        if not all(whole.fullmatch(record) for record in records):
            return True
        found.append(records)
    return found[0] != found[1]


def app_launches(lines: list[str]) -> tuple[list[int], list[tuple[int, str]]]:
    """PID 1's own record: every launch it attempted, and how the ended ones ended."""
    events = [match.groups() for line in lines if (match := APP_LINE.fullmatch(line.strip()))]
    return ([int(number) for number, start, _ in events if start],
            [(int(number), end) for number, _, end in events if end])


def judge_crashes(inside: set[str], lines: list[str], unprompted: bool) -> dict[str, bool]:
    """`lines` is the serial log of the whole boot, `unprompted` whether PID 1
    started an app in a quiet time. The last launch is still open at the end.
    A damaged record fails the checks that rest on it."""
    starts, exits = app_launches(lines)
    ends = [end for _, end in exits]
    ended = len(FORGED_CALLER_FIELDS) + CRASHES
    recorded = {int(match[1]) for name in inside if (match := CRASH.fullmatch(name))}
    in_turn = (len(starts) == ended + 1 and starts == list(range(starts[0], starts[0] + ended + 1))
               and [number for number, _ in exits] == starts[:-1])
    crashed = (recorded == set(range(CRASHES)) and len(ends) == ended
               and ends[-CRASHES:] == ["crashed"] * CRASHES and "crashed" not in ends[:-CRASHES])
    identity = identity_lifecycle("".join(f"{line}\n" for line in lines))
    # identity_lifecycle() skips the states that it does not know, such as retired.
    services = [match.groups() for line in lines if (match := SERVICE_LINE.fullmatch(line.strip()))]
    only_ready = [event for service, event in services if service == "nagi.identity"] == ["starting", "ready"]
    return dict(zip(CRASH_CHECKS, (
        crashed,
        in_turn and not unprompted and not damaged(lines, APP_PART, APP_LINE),
        crashed and FINISHED in inside,
        crashed and only_ready and identity == {"ready": True, "terminal": None}
        and not damaged(lines, SERVICE_PART, SERVICE_LINE),
    ), strict=True))


def require_one_running_pid1(lines: list[str]) -> None:
    """One kernel start means one PID 1. Its Files owner is a thread, so a crash
    there would also end a channel; Rust reports it on the serial console.
    damaged() needs the time on the kernel's lines."""
    started = [line for line in lines if "Linux version " in line]
    if (len(started) != 1 or not KERNEL_LINE.search(f"{started[0]}\n")
            or any(marker in line for line in lines
                   for marker in (*FAILURE_MARKERS, "panicked at "))):
        raise ValueError("the launches were not all served by one PID 1 without a crash")


def wait_for_name(data: Path, wanted, timeout: float) -> bool:
    """Read copies of Data while the guest runs until a matching name appears."""
    deadline = time.monotonic() + timeout
    while True:
        try:
            if any(wanted(name) for name in probe_paths(data)[0]):
                return True
        except DataError:
            pass  # A copy taken during a write; read it again.
        if time.monotonic() >= deadline:
            return False
        time.sleep(1.0)


def wait_for_exit(guest: Guest, ended: int, timeout: float) -> None:
    deadline = time.monotonic() + timeout
    while len(app_launches(guest.lines())[1]) < ended:
        if time.monotonic() >= deadline:
            raise FlowError(f"PID 1 did not report the end of Files launch {ended}")
        time.sleep(0.2)


def launch_probes(guest: Guest, data: Path, *, attempts: int = 3, timeout: float = 30.0,
                  quiet: float = QUIET_SECONDS) -> bool:
    """Open Files until every launch has left its record. True if PID 1 started
    an app in the `quiet` seconds after it reaped a crash, with no key pressed.
    PID 1's start lines decide this, so an unreadable Data copy cannot hide one.
    A damaged line may be a start line and counts as one.

    Return pressed while the previous window is still open does nothing there:
    the list in that window is empty.
    """
    forged = len(FORGED_CALLER_FIELDS)
    for launch in range(forged + CRASHES + 1):
        def recorded(name: str, launch: int = launch) -> bool:
            if record := RECORD.fullmatch(name):
                return int(record[1]) >= launch
            if crash := CRASH.fullmatch(name):
                return forged + int(crash[1]) >= launch
            return name == FINISHED

        for _ in range(attempts):
            guest.keys("ret")
            if wait_for_name(data, recorded, timeout):
                break
        else:
            raise FlowError(f"Files launch {launch + 1} left no probe record")
        if launch == forged + CRASHES:
            break  # This one stays open.
        wait_for_exit(guest, launch + 1, timeout)
        if launch >= forged:
            time.sleep(quiet)
            lines = guest.lines()
            if (len(app_launches(lines)[0]) != launch + 1
                    or damaged(lines, APP_PART, APP_LINE)):
                return True
        guest.pause()
    return False


def run(bundle: Path, scratch: Path, source: str, public_key: Path, receipt_tool: Path) -> dict:
    identity = evidence(bundle, source, files_identity_probe=True)
    build = json.loads((bundle / "build.json").read_text())
    data = scratch / "data.raw"
    shutil.copyfile(bundle / "data-template.raw", data)
    with data.open("rb") as original:
        before = os.fstat(original.fileno())
        if (hashlib.file_digest(original, "sha256").hexdigest()
                != identity["artifacts"]["data-template.raw"]):
            raise ValueError("the Data copy differs from the verified template")
        guest = Guest(bundle, scratch, 1)
        try:
            media = guest.boot_media(bundle)
            Flow(bundle, scratch, "en").register_and_unlock(guest)
            for _ in ("calendar", "files"):  # Notes has the focus first.
                guest.keys("tab")
                guest.pause()
            unprompted = launch_probes(guest, data)
        except BaseException as primary:
            try:
                guest.stop()
            except (OSError, RuntimeError, subprocess.SubprocessError) as cleanup:
                primary.add_note(f"QEMU cleanup failed ({type(cleanup).__name__})")
            raise
        if not guest.stop():
            raise ValueError("QEMU did not confirm a clean quit")
        lines = guest.lines()
        require_one_running_pid1(lines)
        installed = read_installed_inventory(
            data, bundle / "system.raw", public_key, receipt_tool, lines,
            expected_data_identity=before,
        )[FILES_ID]
        inside, elsewhere, fixed = probe_paths(data, expected_identity=before)
        if fixed:
            raise DataError("the stopped Data image needed filesystem repairs")
    if evidence(bundle, source, files_identity_probe=True) != identity:
        raise ValueError("the bundle changed during the run")
    # read_installed_inventory has matched this entry to the built ELF.
    if installed["executable_sha256"] != build["system_packages"]["files.xapp"]["executable_sha256"]:
        raise ValueError("the installed Files executable is not the built probe")
    checks = judge(inside, elsewhere) | judge_crashes(inside, lines, unprompted)
    return {
        **identity, "scope": SCOPE, "passed": all(checks.values()), "release_accepted": False,
        "boot_media": media, "boot_count": 1, "installed_files": installed, "checks": checks,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("bundle", type=Path)
    parser.add_argument("result", type=Path, help="new path for the JSON receipt")
    parser.add_argument("--source", required=True)
    parser.add_argument("--public-key", type=Path, required=True)
    parser.add_argument("--receipt-tool", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="nagi-identity-probe-") as directory:
        result = run(args.bundle.resolve(), Path(directory), args.source,
                     args.public_key.resolve(), args.receipt_tool.resolve())
    with args.result.open("x", encoding="utf-8") as stream:
        json.dump(result, stream, indent=2)
        stream.write("\n")
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
