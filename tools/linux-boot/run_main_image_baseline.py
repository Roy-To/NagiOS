#!/usr/bin/env python3
"""Run the four-app M28 baseline with private, bounded guest load."""
import argparse
import hashlib
import json
import math
import os
import re
import shutil
import subprocess
import time
from dataclasses import dataclass
from pathlib import Path
from tempfile import TemporaryDirectory

from boot_acceptance import _parse_newc_records
from build_main_image import newc
from run_main_image_flow import (
    DESKTOP_READY, FAILURE_MARKERS, Flow, FlowError, Guest, saved_text, scrub_secret,
)

BUNDLE_FILES = ("kernel.bzImage", "initramfs.cpio", "system.raw", "data-template.raw")
START = "nagi-m28: workload=started memory_mib=512 cpu_workers=1 io=initramfs"
STOP = "nagi-m28: workload=stopped signal=15"
LOGIN_AUTHENTICATED = "nagi-init: release Login authenticated"
LOGIN_COMMITTED = "nagi-init: release Login session committed"
LOGIN_PUBLICATIONS = (LOGIN_AUTHENTICATED, LOGIN_COMMITTED, DESKTOP_READY)
APPS = ("notes", "calendar", "files", "settings")
OPEN_SHOTS = {"notes-empty": "notes", "calendar-empty": "calendar",
              "files": "files", "settings": "settings"}


def load_window(lines):
    starts = [i for i, line in enumerate(lines) if line.strip() == START]
    stops = [i for i, line in enumerate(lines) if line.strip() == STOP]
    if len(starts) != 1 or len(stops) != 1 or starts[0] >= stops[0]:
        raise ValueError("expected one ordered start/stop pair")
    return starts[0], stops[0]


def desktop_publications(lines):
    return sum(line == DESKTOP_READY for line in lines)


def guest_health(lines):
    no_oom = not any(re.search(r"out of memory|oom-kill|oom_reaper", row, re.I)
                     for row in lines)
    no_fatal_error = not any(marker in row for row in lines for marker in FAILURE_MARKERS)
    return {"no_guest_oom_seen": no_oom, "no_guest_fatal_error_seen": no_fatal_error}


def require_live_guest(guest):
    if guest.process.poll() is not None:
        raise FlowError("QEMU exited before the baseline continuation was observed")


def require_login_progress(lines, tail):
    if any(line.startswith("nagi-init: release Login revoked") for line in (*lines, tail)):
        raise FlowError("Session continuity was revoked after submitting Unlock")
    publications = tuple(line for line in lines if line in LOGIN_PUBLICATIONS)
    if publications != LOGIN_PUBLICATIONS[:len(publications)]:
        raise FlowError("expected one ordered Login authentication, Session commit and Desktop publication")


def healthy_serial(guest, result, *, after_unlock=None):
    lines, tail = guest.serial_snapshot()
    health = guest_health([*lines, tail])
    if not all(health.values()):
        result.update(health)
        raise FlowError("guest reported a fatal condition after the workload stopped")
    if after_unlock is not None:
        require_login_progress(lines[after_unlock:], tail)
    require_live_guest(guest)
    return lines


def continued_serial(guest, result, previous, after_unlock):
    lines = healthy_serial(guest, result, after_unlock=after_unlock)
    if lines[:len(previous)] != previous:
        raise FlowError("serial history changed after submitting Unlock")
    return lines


def assess(lines, timings, saved, continued, *, qemu_returncode):
    load_window(lines)
    health = guest_health(lines)
    all_samples = set(timings) == set(APPS) and all(
        type(t) in (int, float) and math.isfinite(t) and t >= 0 for t in timings.values())
    persistence = set(saved) == {"notes", "calendar", "files"} and all(
        observed is True for observed in saved.values())
    clean_exit = type(qemu_returncode) is int and qemu_returncode == 0
    return {"qemu_returncode": qemu_returncode,
            **health,
            "app_first_change_seconds": timings,
            "stored": saved, "desktop_continued_after_synthetic_stop": continued,
            "passed": (clean_exit and all(health.values())
                       and all_samples and persistence and continued is True)}


@dataclass(frozen=True)
class WorkloadArchive:
    workload_sha256: str
    archive_sha256: str


def with_workload(bundle, worker, output, extra_files=(), *, expected_cpio=None):
    output.mkdir(mode=0o700)
    # QEMU opens the kernel and System after preflight. Pin the verified bytes
    # into the private run bundle so a later source-path replacement cannot
    # change what the guest actually boots.
    for name in ("kernel.bzImage", "system.raw"):
        shutil.copyfile(bundle / name, output / name)
    (output / "data-template.raw").symlink_to(bundle / "data-template.raw")
    cpio = (bundle / "initramfs.cpio").read_bytes()
    if expected_cpio is not None and hashlib.sha256(cpio).hexdigest() != expected_cpio:
        raise ValueError("source initramfs changed after bundle verification")
    _, entries = _parse_newc_records(cpio)
    names = {name for name, _, _ in entries}
    if ({"nagi-m28-product-init", "tmp/m28-workload"} |
            {name for name, _, _ in extra_files}) & names:
        raise ValueError("the workload paths already exist in the bundle")
    files = [("nagi-m28-product-init" if name == "init" else name,
              fields[1], payload) for name, fields, payload in entries
             if name != "TRAILER!!!"]
    devices = {name: (fields[9], fields[10]) for name, fields, _ in entries
               if fields[1] & 0o170000 in (0o020000, 0o060000)}
    workload = worker.read_bytes()
    files.append(("init", 0o100755, workload))
    archive = newc(files + list(extra_files), devices)
    (output / "initramfs.cpio").write_bytes(archive)
    return WorkloadArchive(hashlib.sha256(workload).hexdigest(),
                           hashlib.sha256(archive).hexdigest())


class TimedGuest(Guest):
    def serial_snapshot(self):
        if not self.serial.exists():
            return [], ""
        with self.serial.open(encoding="utf-8", errors="replace", newline="") as stream:
            *complete, tail = stream.read().split("\n")
        return [line.removesuffix("\r") for line in complete], tail

    def complete_lines(self):
        complete, _ = self.serial_snapshot()
        return complete

    def wait_for(self, marker: str, timeout: float) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise FlowError(f"QEMU exited while waiting for {marker!r}")
            lines, tail = self.serial_snapshot()
            if not all(guest_health([*lines, tail]).values()):
                raise FlowError(f"guest reported a fatal condition while waiting for {marker!r}")
            if marker in lines:
                if self.process.poll() is not None:
                    raise FlowError(f"QEMU exited while waiting for {marker!r}")
                if time.monotonic() < deadline:
                    return
                break
            time.sleep(0.2)
        raise FlowError(f"timed out waiting for {marker!r}")

    def wait_for_workload_stop(self, timeout):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise FlowError("QEMU exited before the workload stopped")
            lines, tail = self.serial_snapshot()
            if not all(guest_health([*lines, tail]).values()):
                raise FlowError("guest reported a fatal condition before the workload stopped")
            if STOP in lines:
                load_window(lines)
                if self.process.poll() is not None:
                    raise FlowError("QEMU exited before the workload stopped")
                if time.monotonic() < deadline:
                    return
                break
            time.sleep(0.2)
        raise FlowError("timed out waiting for the workload to stop")

    def keys(self, *names):
        self.input_started = time.monotonic()
        super().keys(*names)


def require_running_workload(guest, name):
    lines, tail = guest.serial_snapshot()
    if not all(guest_health([*lines, tail]).values()):
        raise FlowError(f"guest reported a fatal condition during {name}")
    if guest.process.poll() is not None:
        raise FlowError(f"QEMU exited during {name}")
    if lines.count(START) != 1 or STOP in lines:
        raise FlowError(f"expected one running workload during {name}")


class Baseline(Flow):
    def __init__(self, bundle, output, locale):
        super().__init__(bundle, output, locale)
        self.samples = {}

    def shot(self, guest, name, step, *, require_stable=False):
        if name in OPEN_SHOTS:
            require_running_workload(guest, name)
            scratch = guest.run / "baseline.png"
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                if guest.screen(scratch) != guest.last:
                    require_running_workload(guest, name)
                    observed = time.monotonic()
                    if observed >= deadline:
                        raise FlowError(f"missing screen change for {name}")
                    self.samples[OPEN_SHOTS[name]] = round(observed - guest.input_started, 3)
                    break
                time.sleep(0.05)
            else:
                raise FlowError(f"missing screen change for {name}")
        return super().shot(guest, name, step, require_stable=require_stable)


def sha256_file(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify_bundle(bundle, expected_source):
    if not re.fullmatch(r"[0-9a-f]{40}", expected_source):
        raise ValueError("expected a fixed Git source")
    build = json.loads((bundle / "build.json").read_text())
    if build.get("source") != expected_source:
        raise ValueError("bundle source differs from the expected source")
    archive = (bundle / "initramfs.cpio").read_bytes()
    artifacts = {name: sha256_file(bundle / name) for name in BUNDLE_FILES
                 if name != "initramfs.cpio"}
    artifacts["initramfs.cpio"] = hashlib.sha256(archive).hexdigest()
    init, _ = _parse_newc_records(archive)
    artifacts["init"] = hashlib.sha256(init).hexdigest()
    if any(build.get(name) != digest for name, digest in artifacts.items()):
        raise ValueError("bundle content differs from the build receipt")
    return artifacts


def run(bundle, worker, output, locale, expected_source):
    output.mkdir(mode=0o700)
    result = {"scope": "development_guest", "passed": False, "locale": locale,
              "machine": {"vcpus": 4, "memory_mib": 8192},
              "fault_target": "synthetic initramfs workload",
              "audio": "unmeasured: baseline QEMU argv has no audio device"}
    data = output / "run/data.raw"
    flow = None
    try:
        original = verify_bundle(bundle, expected_source)
        result["original_artifacts"] = original
        result["source"] = expected_source
        assembled = with_workload(bundle, worker, output / "bundle",
                                  expected_cpio=original["initramfs.cpio"])
        result["artifacts"] = {name: sha256_file(output / "bundle" / name)
                               for name in BUNDLE_FILES}
        for name in ("kernel.bzImage", "system.raw"):
            if result["artifacts"][name] != original[name]:
                raise ValueError(f"{name} changed after bundle verification")
        if result["artifacts"]["initramfs.cpio"] != assembled.archive_sha256:
            raise ValueError("assembled initramfs changed before verification")
        result["artifacts"]["workload"] = assembled.workload_sha256
        flow = Baseline(output / "bundle", output, locale)
        run_dir = data.parent
        run_dir.mkdir(mode=0o700)
        shutil.copyfile(bundle / "data-template.raw", data)
        with data.open("rb") as initial:
            initial_identity = os.fstat(initial.fileno())
            if hashlib.file_digest(initial, "sha256").hexdigest() != result["original_artifacts"]["data-template.raw"]:
                raise ValueError("initial Data copy differs from the verified template")
            if not os.path.samestat(initial_identity, data.lstat()):
                raise FlowError("the original Data copy was replaced before launch")
            guest = TimedGuest(flow.bundle, run_dir, 1)
            try:
                boot_media = guest.boot_media(flow.bundle)
                if not os.path.samestat(initial_identity, data.lstat()):
                    raise FlowError("the original Data copy was replaced before measurement")
                result["boot_media"] = boot_media
                flow.first_boot(guest)
                guest.wait_for_workload_stop(330)
                # first_boot leaves the sign-out screen. Require a fresh Desktop
                # publication after stop and an app view different from Desktop.
                before_typing = healthy_serial(guest, result)
                guest.type(flow.password)
                before_submit = healthy_serial(guest, result)
                if (before_submit[:len(before_typing)] != before_typing
                        or any(line in LOGIN_PUBLICATIONS
                               for line in before_submit[len(before_typing):])):
                    raise FlowError("Login evidence changed before submitting Unlock")
                guest.keys("ret")
                deadline = time.monotonic() + 120
                continued = False
                previous_serial = before_submit
                after_unlock = len(before_submit)
                while time.monotonic() < deadline:
                    previous_serial = continued_serial(guest, result, previous_serial, after_unlock)
                    if desktop_publications(previous_serial[after_unlock:]):
                        if time.monotonic() >= deadline:
                            break
                        desktop = flow.shot(guest, "post-stop-desktop", "Desktop after workload stop")
                        previous_serial = continued_serial(guest, result, previous_serial, after_unlock)
                        if time.monotonic() >= deadline:
                            break
                        guest.keys("ret")
                        notes = flow.shot(guest, "post-stop-notes", "Notes after workload stop")
                        previous_serial = continued_serial(guest, result, previous_serial, after_unlock)
                        continued = (time.monotonic() < deadline
                                     and notes != desktop and notes == flow.reopened["notes"])
                        break
                    time.sleep(0.1)
            except BaseException:
                try:
                    guest.stop()
                except (OSError, RuntimeError, subprocess.SubprocessError) as cleanup_error:
                    result["cleanup_error_type"] = type(cleanup_error).__name__
                raise
            else:
                result["qemu_clean_stop"] = guest.stop() is True
            finally:
                returncode = guest.process.returncode
                if type(returncode) is int:
                    result["qemu_returncode"] = returncode
            if result.get("qemu_returncode") != 0:
                raise FlowError("QEMU did not exit successfully after the baseline")
            if result["qemu_clean_stop"] is not True:
                raise FlowError("QMP did not acknowledge the guest stop after the baseline")
            if not os.path.samestat(initial_identity, data.lstat()):
                raise FlowError("the original Data copy was replaced")
            lines, incomplete = guest.serial_snapshot()
            health = guest_health([*lines, incomplete])
            if not all(health.values()):
                result.update(health)
                raise FlowError("guest reported a fatal condition before Data readback")
            if lines[:len(previous_serial)] != previous_serial:
                raise FlowError("final serial history does not preserve the Unlock observations")
            require_login_progress(lines[after_unlock:], incomplete)
            load_window(lines)
            persisted = saved_text(data, expected_identity=initial_identity)
            if not os.path.samestat(initial_identity, data.lstat()):
                raise FlowError("the original Data copy was replaced during readback")
            result.update(assess(lines, flow.samples, persisted, continued,
                                 qemu_returncode=result["qemu_returncode"]))
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        result["error_type"] = type(error).__name__
    finally:
        try:
            data.unlink(missing_ok=True)
        except OSError as error:
            result["passed"] = False
            result["media_cleanup_error_type"] = type(error).__name__
        else:
            if flow is not None:
                try:
                    leaked = scrub_secret(output, flow.password)
                except OSError as error:
                    result["passed"] = False
                    result["evidence_scrub_error_type"] = type(error).__name__
                else:
                    if leaked:
                        result["passed"] = False
                        result.setdefault("error_type", "secret_scrubbed")
                        result["evidence_secret_scrubbed"] = True
        with TemporaryDirectory(dir=output, prefix=".result-") as directory:
            pending = Path(directory) / "result.json"
            pending.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
            os.link(pending, output / pending.name)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("worker", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--locale", choices=("en", "ja"), default="en")
    parser.add_argument("--expected-source", required=True)
    args = parser.parse_args()
    report = run(args.bundle.resolve(), args.worker.resolve(), args.output.resolve(), args.locale,
                 args.expected_source)
    print(json.dumps(report))
    raise SystemExit(0 if report["passed"] else 1)


if __name__ == "__main__":
    main()
