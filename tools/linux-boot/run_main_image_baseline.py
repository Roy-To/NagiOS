#!/usr/bin/env python3
"""Run the four-app M28 baseline with private, bounded guest load."""
import argparse
import hashlib
import json
import math
import re
import shutil
import time
from pathlib import Path

from boot_acceptance import _parse_newc_records
from build_main_image import newc
from run_main_image_flow import (
    DESKTOP_READY, Flow, FlowError, Guest, saved_text, scrub_secret,
)

BUNDLE_FILES = ("kernel.bzImage", "initramfs.cpio", "system.raw", "data-template.raw")
START = "nagi-m28: workload=started memory_mib=512 cpu_workers=1 io=initramfs"
STOP = "nagi-m28: workload=stopped signal=15"
APPS = ("notes", "calendar", "files", "settings")
OPEN_SHOTS = {"notes-empty": "notes", "calendar-empty": "calendar",
              "files": "files", "settings": "settings"}


def load_window(lines):
    starts = [i for i, line in enumerate(lines) if line.strip() == START]
    stops = [i for i, line in enumerate(lines) if line.strip() == STOP]
    if len(starts) != 1 or len(stops) != 1 or starts[0] >= stops[0]:
        raise ValueError("expected one ordered start/stop pair")
    return starts[0], stops[0]


def assess(lines, timings, saved, continued):
    load_window(lines)
    no_oom = not any(re.search(r"out of memory|oom-kill|oom_reaper", row, re.I)
                     for row in lines)
    all_samples = set(timings) == set(APPS) and all(
        math.isfinite(t) and t >= 0 for t in timings.values())
    persistence = set(saved) == {"notes", "calendar", "files"} and all(saved.values())
    return {"no_guest_oom_seen": no_oom, "app_first_change_seconds": timings,
            "stored": saved, "desktop_continued_after_synthetic_stop": continued,
            "passed": no_oom and all_samples and persistence and continued}


def with_workload(bundle, worker, output, extra_files=()):
    output.mkdir(mode=0o700)
    for name in ("kernel.bzImage", "system.raw", "data-template.raw"):
        (output / name).symlink_to(bundle / name)
    _, entries = _parse_newc_records((bundle / "initramfs.cpio").read_bytes())
    names = {name for name, _, _ in entries}
    if ({"nagi-m28-product-init", "tmp/m28-workload"} |
            {name for name, _, _ in extra_files}) & names:
        raise ValueError("the workload paths already exist in the bundle")
    files = [("nagi-m28-product-init" if name == "init" else name,
              fields[1], payload) for name, fields, payload in entries
             if name != "TRAILER!!!"]
    devices = {name: (fields[9], fields[10]) for name, fields, _ in entries
               if fields[1] & 0o170000 in (0o020000, 0o060000)}
    files.append(("init", 0o100755, worker.read_bytes()))
    (output / "initramfs.cpio").write_bytes(newc(files + list(extra_files), devices))


class TimedGuest(Guest):
    def keys(self, *names):
        self.input_started = time.monotonic()
        super().keys(*names)


class Baseline(Flow):
    def __init__(self, bundle, output, locale):
        super().__init__(bundle, output, locale)
        self.samples = {}

    def shot(self, guest, name, step):
        if name in OPEN_SHOTS:
            lines = guest.lines()
            if START not in lines or STOP in lines:
                raise FlowError(f"workload absent during {name}")
            scratch = guest.run / "baseline.png"
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                if guest.screen(scratch) != guest.last:
                    if STOP in guest.lines():
                        raise FlowError(f"workload ended before {name} rendered")
                    self.samples[OPEN_SHOTS[name]] = round(time.monotonic() -
                                                           guest.input_started, 3)
                    break
                time.sleep(0.05)
            else:
                raise FlowError(f"missing screen change for {name}")
        return super().shot(guest, name, step)


def sha256_file(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify_bundle(bundle, expected_source):
    if not re.fullmatch(r"[0-9a-f]{40}", expected_source):
        raise ValueError("expected a fixed Git source")
    build = json.loads((bundle / "build.json").read_text())
    if build.get("source") != expected_source:
        raise ValueError("bundle source differs from the expected source")
    artifacts = {name: sha256_file(bundle / name) for name in BUNDLE_FILES}
    init, _ = _parse_newc_records((bundle / "initramfs.cpio").read_bytes())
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
        result["original_artifacts"] = verify_bundle(bundle, expected_source)
        result["source"] = expected_source
        with_workload(bundle, worker, output / "bundle")
        result["artifacts"] = {name: sha256_file(output / "bundle" / name)
                               for name in BUNDLE_FILES}
        result["artifacts"]["workload"] = sha256_file(worker)
        flow = Baseline(output / "bundle", output, locale)
        run_dir = data.parent
        run_dir.mkdir(mode=0o700)
        shutil.copyfile(bundle / "data-template.raw", data)
        if sha256_file(data) != result["original_artifacts"]["data-template.raw"]:
            raise ValueError("initial Data copy differs from the verified template")
        guest = TimedGuest(flow.bundle, run_dir, 1)
        try:
            flow.first_boot(guest)
            guest.wait_for(STOP, 330)
            # first_boot leaves the sign-out screen. Require a fresh Desktop
            # publication after stop and an app view different from Desktop.
            previous_count = sum(DESKTOP_READY in line for line in guest.lines())
            guest.type(flow.password)
            guest.keys("ret")
            deadline = time.monotonic() + 120
            continued = False
            while time.monotonic() < deadline:
                if sum(DESKTOP_READY in line for line in guest.lines()) > previous_count:
                    desktop = flow.shot(guest, "post-stop-desktop", "Desktop after workload stop")
                    guest.keys("ret")
                    notes = flow.shot(guest, "post-stop-notes", "Notes after workload stop")
                    continued = notes != desktop and notes == flow.reopened["notes"]
                    break
                time.sleep(0.1)
        finally:
            guest.stop()
        result.update(assess(guest.lines(), flow.samples, saved_text(data), continued))
    except (FlowError, OSError, RuntimeError, TimeoutError, ValueError) as error:
        result["error_type"] = type(error).__name__
    finally:
        data.unlink(missing_ok=True)
        if flow is not None and scrub_secret(output, flow.password):
            result["passed"] = False
            result["error_type"] = "secret_scrubbed"
        (output / "result.json").write_text(json.dumps(result, indent=2) + "\n")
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
