#!/usr/bin/env python3
"""Run the four-app M28 baseline with private, bounded guest load."""
import argparse
import hashlib
import json
import math
import re
import shutil
import stat
import time
from pathlib import Path

from boot_acceptance import _parse_newc_records
from build_main_image import newc
from run_main_image_flow import (
    DESKTOP_READY, Flow, FlowError, Guest, saved_text, scrub_secret,
)

PRODUCT_INIT = "nagi-m28-product-init"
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
        type(t) in (int, float) and math.isfinite(t) and t >= 0 for t in timings.values())
    persistence = set(saved) == {"notes", "calendar", "files"} and all(
        stored is True for stored in saved.values())
    continued = continued is True
    return {"no_guest_oom_seen": no_oom, "app_first_change_seconds": timings,
            "stored": saved, "desktop_continued_after_synthetic_stop": continued,
            "passed": no_oom and all_samples and persistence and continued}


def with_workload(bundle, worker, output, extra_files=(), *, original_archive_sha=None):
    output.mkdir(mode=0o700)
    for name in ("kernel.bzImage", "system.raw", "data-template.raw"):
        (output / name).symlink_to(bundle / name)
    archive = (bundle / "initramfs.cpio").read_bytes()
    if (original_archive_sha is not None
            and hashlib.sha256(archive).hexdigest() != original_archive_sha):
        raise ValueError("source archive changed after manifest verification")
    _, entries = _parse_newc_records(archive)
    names = {name for name, _, _ in entries}
    extras = tuple(extra_files)
    extra_names = {name for name, _, _ in extras}
    workload_paths = {PRODUCT_INIT, "tmp/m28-workload"}
    modes = {name: fields[1] for name, fields, _ in entries}
    modes.update({name: mode for name, mode, _ in extras})
    if (workload_paths & names or extra_names & (names | workload_paths)
            or ("tmp" in modes and not stat.S_ISDIR(modes["tmp"]))
            or len(extra_names) != len(extras)
            or any(name.startswith(path + "/")
                   for name in names | extra_names for path in workload_paths)):
        raise ValueError("the workload paths already exist in the bundle")
    files = [(PRODUCT_INIT if name == "init" else name,
              fields[1], payload) for name, fields, payload in entries
             if name != "TRAILER!!!"]
    devices = {name: (fields[9], fields[10]) for name, fields, _ in entries
               if fields[1] & 0o170000 in (0o020000, 0o060000)}
    files.append(("init", 0o100755, worker.read_bytes()))
    derived = newc(files + list(extras), devices)
    (output / "initramfs.cpio").write_bytes(derived)
    return hashlib.sha256(derived).hexdigest()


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
    if not isinstance(build, dict):
        raise ValueError("bundle manifest must be a JSON object")
    if build.get("source") != expected_source:
        raise ValueError("bundle source differs from the expected source")
    artifacts = {name: sha256_file(bundle / name)
                 for name in BUNDLE_FILES if name != "initramfs.cpio"}
    archive = (bundle / "initramfs.cpio").read_bytes()
    artifacts["initramfs.cpio"] = hashlib.sha256(archive).hexdigest()
    init, _ = _parse_newc_records(archive, retain_payloads=set())
    artifacts["init"] = hashlib.sha256(init).hexdigest()
    if any(build.get(name) != digest for name, digest in artifacts.items()):
        raise ValueError("bundle content differs from the build receipt")
    return artifacts



def verify_wrapped_bundle(bundle, original, worker_digest, *, derived_archive_sha=None):
    artifacts = {}
    for name in BUNDLE_FILES:
        if name == "initramfs.cpio":
            continue
        artifacts[name] = sha256_file(bundle / name)
        if artifacts[name] != original[name]:
            raise ValueError(f"wrapped bundle changes {name}")

    archive = (bundle / "initramfs.cpio").read_bytes()
    archive_sha = hashlib.sha256(archive).hexdigest()
    if derived_archive_sha is not None and archive_sha != derived_archive_sha:
        raise ValueError("wrapped archive differs from the composed archive")
    _, entries = _parse_newc_records(archive, retain_payloads={PRODUCT_INIT})
    executables = {name: (mode[1], payload) for name, mode, payload in entries
                   if name in ("init", PRODUCT_INIT)}
    for name, digest in (("init", worker_digest), (PRODUCT_INIT, original["init"])):
        mode, payload = executables.get(name, (0, b""))
        if mode != 0o100755:
            raise ValueError(f"wrapped bundle is missing an executable {name}")
        if hashlib.sha256(payload).hexdigest() != digest:
            raise ValueError(f"wrapped bundle changes {name}")

    artifacts["initramfs.cpio"] = archive_sha
    artifacts["workload"] = worker_digest
    artifacts["product_init"] = original["init"]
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
        worker_digest = sha256_file(worker)
        derived_archive_sha = with_workload(
            bundle, worker, output / "bundle",
            original_archive_sha=result["original_artifacts"]["initramfs.cpio"],
        )
        result["artifacts"] = verify_wrapped_bundle(
            output / "bundle", result["original_artifacts"], worker_digest,
            derived_archive_sha=derived_archive_sha,
        )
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
