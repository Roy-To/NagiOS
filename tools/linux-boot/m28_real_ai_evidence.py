"""Preflight and bounded serial evidence for the M28 real-AI test bundle."""

import argparse
import hashlib
import json
import math
import os
import re
import shutil
import subprocess
import tempfile
import tomllib
from pathlib import Path

from run_main_image_baseline import APPS, sha256_file
from run_main_image_flow import FAILURE_MARKERS

GUEST_MEMORY_MIB = 8192
MEASUREMENT_VCPUS = 4
MEASUREMENT_ENGINE = {"threads": 2, "context_tokens": 1024, "weight_repack": False}
READY = "nagi-m28-ai: generation=started"
STOPPED = "nagi-m28-ai: generation=stopped"
CONTROL_READY = "nagi-m28-control: sample-window=started"
CONTROL_STOPPED = "nagi-m28-control: sample-window=stopped"
CONTROL_SAMPLE = re.compile(r"nagi-m28-control: sample mem_available_kib=([1-9][0-9]*)")
CONTROL_ARGUMENT = "nagi.m28-control=1"
SAMPLE = re.compile(r"nagi-m28-ai: sample mem_available_kib=([1-9][0-9]*) "
                    r"engine_rss_kib=([1-9][0-9]*) output_bytes=([1-9][0-9]*)")
MEMORY_PHASE = re.compile(
    r"nagi-m28-ai: memory phase=(before-load|pre-output-minimum|after-reap) "
    r"mem_available_kib=([1-9][0-9]*)")
OOM = re.compile(r"out of memory|oom-kill|oom_reaper", re.I)
LOGIN_REVOKED = "nagi-init: release Login revoked stage="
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


class MeasurementRejected(ValueError):
    """Serial evidence that cannot be assessed, with a fixed reason for the receipt."""

    def __init__(self, reason, detail):
        super().__init__(detail)
        self.reason = reason


def window(lines, ready, stopped):
    start = [i for i, line in enumerate(lines) if line == ready]
    stop = [i for i, line in enumerate(lines) if line == stopped]
    if len(start) != 1 or len(stop) != 1 or start[0] >= stop[0]:
        raise MeasurementRejected("measurement-window", "expected one ordered measurement window")
    return start[0], stop[0]


def app_measurements(app_samples, samples):
    valid_apps = {
        app: (index, first, settled)
        for app, (index, first, settled) in app_samples.items()
        if app in APPS and index in samples
        and math.isfinite(first) and math.isfinite(settled) and 0 <= first <= settled
    }
    order = [valid_apps[app][0] for app in APPS if app in valid_apps]
    valid = sorted(set(order)) == order and len(order) == len(APPS) == len(app_samples)
    return valid_apps, order, valid


def assess_control(lines, app_samples, stored, desktop_continued):
    """Verify the control window without claiming generation."""
    if any(line.startswith("nagi-m28-ai: ") for line in lines):
        raise MeasurementRejected("control-has-ai-evidence", "AI evidence appeared in the no-model control")
    start, stop = window(lines, CONTROL_READY, CONTROL_STOPPED)
    samples = {}
    for index, line in enumerate(lines):
        if not line.startswith("nagi-m28-control: sample "):
            continue
        match = CONTROL_SAMPLE.fullmatch(line)
        if match is None or not start < index < stop:
            raise MeasurementRejected("sample-record", "invalid control memory sample or measurement window")
        available = int(match[1])
        if available > GUEST_MEMORY_MIB * 1024:
            raise MeasurementRejected("sample-range", "control memory sample exceeds the machine allocation")
        samples[index] = available
    valid_apps, _, valid = app_measurements(app_samples, samples)
    no_oom = not any(OOM.search(line) for line in lines)
    no_revocation = not any(line.startswith(LOGIN_REVOKED) for line in lines)
    no_fatal_error = not any(marker in line for line in lines for marker in FAILURE_MARKERS)
    stored_results = {app: stored.get(app) is True for app in ("notes", "calendar", "files")}
    persistence = set(stored) == set(stored_results) and all(stored_results.values())
    continued = desktop_continued is True and no_revocation and no_fatal_error
    return {
        "no_guest_oom_seen": no_oom,
        "no_guest_fatal_error_seen": no_fatal_error,
        "no_login_revocation_seen": no_revocation,
        "app_memory": {
            app: {"available_kib": samples[index], "first_change_seconds": first,
                  "settled_view_seconds": settled}
            for app, (index, first, settled) in valid_apps.items()
        },
        "minimum_available_kib_during_control": min(samples.values(), default=None),
        "stored": stored_results,
        "desktop_continued_after_control": continued,
        "passed": valid and no_oom and persistence and continued,
    }


def assess(lines, app_samples, stored, desktop_continued):
    start, stop = window(lines, READY, STOPPED)
    phases = []
    for i, line in enumerate(lines):
        if line.startswith("nagi-m28-ai: memory "):
            phase = MEMORY_PHASE.fullmatch(line)
            if phase is None:
                raise MeasurementRejected("memory-phase-record", "invalid guest memory phase")
            phases.append((i, *phase.groups()))
    phase_names = [name for _, name, _ in phases]
    if (phase_names not in (["before-load", "after-reap"],
                            ["before-load", "pre-output-minimum", "after-reap"])
            or not phases[-2][0] < start < stop < phases[-1][0]):
        raise MeasurementRejected(
            "memory-phase-order", "expected ordered memory phases before generation and after exact reap")

    phase_values = {name: int(value) for _, name, value in phases}
    if max(phase_values.values()) > GUEST_MEMORY_MIB * 1024:
        raise MeasurementRejected("memory-phase-range", "guest memory phase exceeds the machine allocation")
    samples = {}
    previous_output = 0
    for i, line in enumerate(lines):
        if not line.startswith("nagi-m28-ai: sample "):
            continue
        match = SAMPLE.fullmatch(line)
        if match is None or not start < i < stop:
            raise MeasurementRejected("sample-record", "invalid guest memory sample or generation window")
        available, rss, emitted = map(int, match.groups())
        if max(available, rss) > GUEST_MEMORY_MIB * 1024:
            raise MeasurementRejected("sample-range", "guest memory sample exceeds the machine allocation")
        if emitted < previous_output:
            raise MeasurementRejected(
                "output-decreased", "engine output count decreased during the generation window")
        previous_output = emitted
        samples[i] = {"available_kib": available, "engine_rss_kib": rss,
                      "output_bytes": emitted}
    valid_apps, order, valid = app_measurements(app_samples, samples)
    progress = valid and samples[order[-1]]["output_bytes"] > samples[order[0]]["output_bytes"]
    no_oom = not any(OOM.search(line) for line in lines)
    stored_results = {app: stored.get(app) is True for app in ("notes", "calendar", "files")}
    persistence = set(stored) == set(stored_results) and all(stored_results.values())
    no_revocation = not any(line.startswith(LOGIN_REVOKED) for line in lines)
    no_fatal_error = not any(marker in line for line in lines for marker in FAILURE_MARKERS)
    continued = desktop_continued is True and no_revocation and no_fatal_error
    return {
        "no_guest_oom_seen": no_oom,
        "no_guest_fatal_error_seen": no_fatal_error,
        "no_login_revocation_seen": no_revocation,
        "available_kib_before_load": phase_values["before-load"],
        "minimum_available_kib_before_first_output": phase_values.get("pre-output-minimum"),
        "available_kib_after_reap": phase_values["after-reap"],
        "generation_progress_during_app_flow": progress,
        "app_memory": {
            app: dict(samples[index], first_change_seconds=first, settled_view_seconds=settled)
            for app, (index, first, settled) in valid_apps.items()
        },
        "generation_max_sampled_engine_rss_kib": max(
            (sample["engine_rss_kib"] for sample in samples.values()), default=None),
        "minimum_available_kib_during_generation": min(
            (sample["available_kib"] for sample in samples.values()), default=None),
        "stored": stored_results,
        "desktop_continued_after_engine_reap": continued,
        "passed": progress and no_oom and persistence and continued,
    }


def matches_settings(observed, expected):
    return (isinstance(observed, dict) and observed == expected
            and all(type(observed[key]) is type(value) for key, value in expected.items()))


FAILURE_DIAGNOSTICS = frozenset({
    "error", "error_type", "failure_stage", "failure_progress", "rejection", "guest_cleanup_error_type",
    "media_cleanup_error_types", "evidence_scrub_error_type", "evidence_secret_scrubbed",
})


def require_measurement_preflight(receipt):
    if (not isinstance(receipt, dict) or receipt.get("scope") != "test_only_guest"
            or receipt.get("prepared") is not True or receipt.get("guest_started") is not False
            or receipt.get("passed") is not False or FAILURE_DIAGNOSTICS.intersection(receipt)):
        raise ValueError("expected a successful no-start preflight receipt")
    machine = {"vcpus": MEASUREMENT_VCPUS, "memory_mib": GUEST_MEMORY_MIB}
    if not matches_settings(receipt.get("machine"), machine):
        raise ValueError("unexpected M28 preflight machine")
    if not matches_settings(receipt.get("engine"), MEASUREMENT_ENGINE):
        raise ValueError("unexpected M28 engine settings: preflight")


def compare_measurements(preflight, generation, control, receipt_sha256):
    """Report paired measurements only after both runs accept the same inputs."""
    require_measurement_preflight(preflight)
    shared = (
        "source", "original_artifacts", "test_artifacts", "wrapper_sha256",
        "completion_sha256", "model_source_sha256", "model_disk_sha256",
    )
    if any(not preflight.get(key) for key in shared):
        raise ValueError("missing fixed M28 inputs")
    if not matches_settings(generation.get("engine"), MEASUREMENT_ENGINE):
        raise ValueError("unexpected M28 engine settings: generation")
    if "engine" not in control or control["engine"] is not None:
        raise ValueError("M28 control must report no engine")
    if any(key in control for key in (
        "available_kib_before_load", "available_kib_after_reap",
        "minimum_available_kib_before_first_output", "minimum_available_kib_during_generation",
        "generation_max_sampled_engine_rss_kib", "generation_progress_during_app_flow",
        "desktop_continued_after_engine_reap",
    )):
        raise ValueError("M28 control must not report engine measurements")
    boot_media = ["system", "data", "model"]
    app_memory = {app: {} for app in APPS}
    for mode, result, scope in (
        ("generation", generation, "test_only_guest"),
        ("control", control, "test_only_guest_no_model_control"),
    ):
        if (result.get("scope") != scope or result.get("passed") is not True
                or result.get("prepared") is not True or result.get("guest_started") is not True
                or result.get("qemu_clean_stop") is not True
                or type(result.get("qemu_returncode")) is not int or result["qemu_returncode"] != 0
                or FAILURE_DIAGNOSTICS.intersection(result)):
            raise ValueError(f"incomplete M28 result: {scope}")
        if (result.get("reused_preflight_sha256") != receipt_sha256
                or not matches_settings(result.get("machine"), preflight["machine"])
                or any(result.get(key) != preflight[key] for key in shared)):
            raise ValueError(f"M28 result differs from the fixed preflight: {scope}")
        if result.get("boot_media") != boot_media:
            raise ValueError(f"unexpected M28 boot media: {scope}")
        witnesses = ("no_guest_oom_seen", "no_guest_fatal_error_seen", "no_login_revocation_seen")
        if mode == "generation":
            witnesses += ("desktop_continued_after_engine_reap", "generation_progress_during_app_flow")
        else:
            witnesses += ("desktop_continued_after_control",)
        stored = result.get("stored")
        if (any(result.get(key) is not True for key in witnesses)
                or not isinstance(stored, dict) or set(stored) != {"notes", "calendar", "files"}
                or any(value is not True for value in stored.values())):
            raise ValueError(f"failed or missing M28 acceptance evidence: {scope}")
        samples = result.get("app_memory")
        if not isinstance(samples, dict) or set(samples) != set(APPS):
            raise ValueError(f"incomplete M28 app samples: {scope}")
        for app, sample in samples.items():
            error = f"invalid M28 app sample for {app}: {scope}"
            if not isinstance(sample, dict):
                raise ValueError(error)
            available = sample.get("available_kib")
            first_change = sample.get("first_change_seconds")
            settled_view = sample.get("settled_view_seconds")
            if (type(available) is not int or not 0 <= available <= GUEST_MEMORY_MIB * 1024
                    or type(first_change) not in (int, float)
                    or type(settled_view) not in (int, float)
                    or not 0 <= first_change <= settled_view < math.inf):
                raise ValueError(error)
            app_memory[app][mode] = {
                "available_kib": available,
                "first_change_seconds": first_change,
                "settled_view_seconds": settled_view,
            }
            if mode == "generation":
                rss = sample.get("engine_rss_kib")
                if type(rss) is not int or not 0 < rss <= GUEST_MEMORY_MIB * 1024:
                    raise ValueError(f"missing or invalid M28 engine RSS sample: {app}")
                app_memory[app][mode]["engine_rss_kib"] = rss
                output_bytes = sample.get("output_bytes")
                if type(output_bytes) is not int or output_bytes <= 0:
                    raise ValueError(f"missing or invalid M28 engine output sample: {app}")
                app_memory[app][mode]["output_bytes"] = output_bytes
            elif "output_bytes" in sample:
                raise ValueError(f"M28 control must not report engine output: {app}")
            elif "engine_rss_kib" in sample:
                raise ValueError(f"M28 control must not report engine RSS: {app}")

    output_counts = [app_memory[app]["generation"]["output_bytes"] for app in APPS]
    if output_counts != sorted(output_counts) or output_counts[0] == output_counts[-1]:
        raise ValueError("M28 engine output did not advance in app order")

    maximum_rss = generation.get("generation_max_sampled_engine_rss_kib")
    maximum_rss_at_app = max(sample["generation"]["engine_rss_kib"] for sample in app_memory.values())
    if (type(maximum_rss) is not int
            or not maximum_rss_at_app <= maximum_rss <= GUEST_MEMORY_MIB * 1024):
        raise ValueError("missing or invalid M28 maximum sampled engine RSS")

    minima = {}
    for result, key, report_key, app_mode in (
        (generation, "minimum_available_kib_before_first_output", "before_first_output_kib", None),
        (generation, "minimum_available_kib_during_generation", "generation_minimum_kib", "generation"),
        (control, "minimum_available_kib_during_control", "control_minimum_kib", "control"),
    ):
        value = result.get(key)
        if type(value) is not int or not 0 <= value <= GUEST_MEMORY_MIB * 1024:
            raise ValueError(f"missing or invalid M28 memory sample: {key}")
        if app_mode is not None and value > min(
            sample[app_mode]["available_kib"] for sample in app_memory.values()
        ):
            raise ValueError(f"M28 window minimum exceeds an app sample: {key}")
        minima[report_key] = value

    generation_endpoints = {}
    for key, report_key in (
        ("available_kib_before_load", "generation_before_load_kib"),
        ("available_kib_after_reap", "generation_after_reap_kib"),
    ):
        value = generation.get(key)
        if type(value) is not int or not 0 < value <= GUEST_MEMORY_MIB * 1024:
            raise ValueError(f"missing or invalid M28 memory sample: {key}")
        generation_endpoints[report_key] = value

    return {
        "scope": "test_only_guest_comparison",
        "source": preflight["source"],
        "preflight_sha256": receipt_sha256,
        "model_disk_sha256": preflight["model_disk_sha256"],
        "machine": preflight["machine"],
        "engine": dict(MEASUREMENT_ENGINE),
        "boot_media": boot_media,
        "generation_max_sampled_engine_rss_kib": maximum_rss,
        **generation_endpoints,
        **minima,
        "app_memory": app_memory,
    }


def main():
    parser = argparse.ArgumentParser(description="Compare two completed M28 development measurements.")
    parser.add_argument("preflight", type=Path)
    parser.add_argument("generation", type=Path)
    parser.add_argument("control", type=Path)
    parser.add_argument("--preflight-sha256", required=True)
    args = parser.parse_args()
    receipt = args.preflight.read_bytes()
    if hashlib.sha256(receipt).hexdigest() != args.preflight_sha256:
        parser.error("the M28 preflight receipt differs from its fixed SHA-256")
    generation = json.loads(args.generation.read_bytes())
    control = json.loads(args.control.read_bytes())
    comparison = compare_measurements(json.loads(receipt), generation, control, args.preflight_sha256)
    print(json.dumps(comparison, indent=2))


if __name__ == "__main__":
    main()
