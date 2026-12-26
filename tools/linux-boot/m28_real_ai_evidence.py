"""Preflight and bounded serial evidence for the M28 real-AI test bundle."""

import math
import os
import re
import shutil
import subprocess
import tempfile
import tomllib
from pathlib import Path

from run_main_image_baseline import APPS, sha256_file

GUEST_MEMORY_MIB = 8192
READY = "nagi-m28-ai: generation=started"
STOPPED = "nagi-m28-ai: generation=stopped"
SAMPLE = re.compile(r"nagi-m28-ai: sample mem_available_kib=([1-9][0-9]*) "
                    r"engine_rss_kib=([1-9][0-9]*) output_bytes=([1-9][0-9]*)")
MEMORY_PHASE = re.compile(
    r"nagi-m28-ai: memory phase=(before-load|after-reap) mem_available_kib=([1-9][0-9]*)")
OOM = re.compile(r"out of memory|oom-kill|oom_reaper", re.I)
MODEL_LOCK = Path(__file__).resolve().parents[2] / "third_party/models.lock"


def model_pin(lock=MODEL_LOCK):
    with lock.open("rb") as stream:
        return tomllib.load(stream)["models"]["granite_4_2_3b"]


def stage_model_disk(model, destination, pin):
    """Populate a private filesystem image for the separate read-only test drive."""
    if model.stat().st_size != pin["size_bytes"]:
        raise ValueError("model does not match the pinned GGUF")
    with tempfile.TemporaryDirectory(dir=destination.parent) as temporary:
        temporary = Path(temporary)
        stage = temporary / "stage"
        stage.mkdir(mode=0o755)
        staged_model = stage / "granite.gguf"
        shutil.copyfile(model, staged_model)
        if staged_model.stat().st_size != pin["size_bytes"] or sha256_file(staged_model) != pin["sha256"]:
            raise ValueError("staged model does not match the pinned GGUF")
        staged_model.chmod(0o444)
        disk = temporary / "model.raw"
        with disk.open("xb") as stream:
            stream.truncate(pin["size_bytes"] + 128 * 1024 * 1024)
        # Pin the filesystem geometry for this read-only disk. Image data and
        # ext4 metadata get the full capacity without a size-dependent journal.
        subprocess.run(["mke2fs", "-q", "-F", "-t", "ext4", "-b", "4096", "-m", "0",
                        "-i", "65536", "-O", "^has_journal",
                        "-L", "NAGI_M28_MODEL", "-d", stage, disk], check=True)
        # Do not allow a second invocation to replace an existing receipt input.
        os.link(disk, destination)
    return sha256_file(destination)


def assess(lines, app_samples, stored, desktop_continued):
    start = [i for i, line in enumerate(lines) if line == READY]
    stop = [i for i, line in enumerate(lines) if line == STOPPED]
    if len(start) != 1 or len(stop) != 1 or start[0] >= stop[0]:
        raise ValueError("expected one ordered generation and reap window")
    phases = []
    for i, line in enumerate(lines):
        if line.startswith("nagi-m28-ai: memory "):
            phase = MEMORY_PHASE.fullmatch(line)
            if phase is None:
                raise ValueError("invalid guest memory phase")
            phases.append((i, *phase.groups()))
    if (len(phases) != 2 or phases[0][1] != "before-load" or phases[1][1] != "after-reap"
            or not phases[0][0] < start[0] < stop[0] < phases[1][0]):
        raise ValueError("expected one memory sample before load and one after exact reap")

    before, after = (int(phase[2]) for phase in phases)
    if max(before, after) > GUEST_MEMORY_MIB * 1024:
        raise ValueError("guest memory phase exceeds the machine allocation")
    samples = {}
    previous_output = 0
    for i, line in enumerate(lines):
        if not line.startswith("nagi-m28-ai: sample "):
            continue
        match = SAMPLE.fullmatch(line)
        if match is None or not start[0] < i < stop[0]:
            raise ValueError("invalid guest memory sample or generation window")
        available, rss, emitted = map(int, match.groups())
        if max(available, rss) > GUEST_MEMORY_MIB * 1024:
            raise ValueError("guest memory sample exceeds the machine allocation")
        if emitted < previous_output:
            raise ValueError("engine output count decreased during the generation window")
        previous_output = emitted
        samples[i] = {"available_kib": available, "engine_rss_kib": rss,
                      "output_bytes": emitted}
    valid_apps = {
        app: (index, seconds)
        for app, (index, seconds) in app_samples.items()
        if app in APPS and index in samples and math.isfinite(seconds) and seconds >= 0
    }
    order = [valid_apps[app][0] for app in APPS if app in valid_apps]
    valid = sorted(set(order)) == order and len(order) == len(APPS) == len(app_samples)
    progress = valid and samples[order[-1]]["output_bytes"] > samples[order[0]]["output_bytes"]
    no_oom = not any(OOM.search(line) for line in lines)
    stored_results = {app: stored.get(app) is True for app in ("notes", "calendar", "files")}
    persistence = set(stored) == set(stored_results) and all(stored_results.values())
    continued = desktop_continued is True
    return {
        "no_guest_oom_seen": no_oom,
        "available_kib_before_load": before,
        "available_kib_after_reap": after,
        "generation_progress_during_app_flow": progress,
        "app_memory": {app: dict(samples[index], first_change_seconds=seconds)
                       for app, (index, seconds) in valid_apps.items()},
        "minimum_available_kib_during_generation": min(
            (sample["available_kib"] for sample in samples.values()), default=None),
        "stored": stored_results,
        "desktop_continued_after_engine_reap": continued,
        "passed": progress and no_oom and persistence and continued,
    }
