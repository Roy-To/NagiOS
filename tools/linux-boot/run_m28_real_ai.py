#!/usr/bin/env python3
"""Measure real Granite generation alongside the ordinary M28 four-app flow."""

import argparse
import json
import shutil
import subprocess
import time
from pathlib import Path

from m28_real_ai_evidence import READY, SAMPLE, STOPPED, assess, model_pin, stage_model_disk
from run_main_image_baseline import (
    BUNDLE_FILES, OPEN_SHOTS, TimedGuest, sha256_file, verify_bundle, with_workload,
)
from run_main_image_flow import DESKTOP_READY, Flow, FlowError, saved_text, scrub_secret


class MeasurementGuest(TimedGuest):
    def launch_argv(self, bundle):
        return super().launch_argv(bundle) + [
            "-drive", "if=none,file=model.raw,format=raw,readonly=on,id=modeldisk",
            "-device", "virtio-blk-pci,drive=modeldisk",
        ]

    def wait_for(self, marker, timeout):
        super().wait_for(marker, timeout)
        if any(line.startswith("nagi-m28-ai: failed ") for line in self.lines()):
            raise FlowError("guest measurement worker failed")


class MeasurementFlow(Flow):
    def __init__(self, bundle, output, locale):
        super().__init__(bundle, output, locale)
        self.samples = {}

    def shot(self, guest, name, step):
        if name in OPEN_SHOTS:
            deadline = time.monotonic() + 30
            screen = guest.run / "pending.png"
            while guest.screen(screen) == guest.last:
                if time.monotonic() >= deadline:
                    raise FlowError(f"no screen change for {name}")
                time.sleep(0.05)
            response_seconds = round(time.monotonic() - guest.input_started, 3)
            # Require a fresh sample after the first pixels, while the engine
            # is still alive. The existing flow also captures the settled view.
            first_new_line = len(guest.lines())
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                lines = guest.lines()
                if STOPPED in lines or any(line.startswith("nagi-m28-ai: failed ") for line in lines):
                    raise FlowError(f"engine stopped during {name}")
                for i in range(first_new_line, len(lines)):
                    if SAMPLE.fullmatch(lines[i]):
                        self.samples[OPEN_SHOTS[name]] = (i, response_seconds)
                        return super().shot(guest, name, step)
                time.sleep(0.05)
            raise FlowError(f"no fresh generation sample for {name}")
        image = super().shot(guest, name, step)
        if name == "desktop":
            guest.wait_for(READY, 610)
        return image

    def confirm_after_reap(self, guest):
        guest.wait_for(STOPPED, 400)
        count = sum(DESKTOP_READY in line for line in guest.lines())
        guest.type(self.password)
        guest.keys("ret")
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            if sum(DESKTOP_READY in line for line in guest.lines()) > count:
                desktop = self.shot(guest, "post-stop-desktop", "Desktop after engine reap")
                guest.keys("ret")
                notes = self.shot(guest, "post-stop-notes", "Notes after engine reap")
                return notes != desktop and notes == self.reopened["notes"]
            time.sleep(0.1)
        return False


def prepare(bundle, wrapper, completion, model, output, expected_source):
    original = verify_bundle(bundle, expected_source)
    pin = model_pin()
    model_disk = stage_model_disk(model, output / "model.raw", pin)
    with_workload(bundle, wrapper, output / "bundle", (
        ("nagi-m28-ai-completion", 0o100755, completion.read_bytes()),
    ))
    return {
        "original_artifacts": original,
        "test_artifacts": {name: sha256_file(output / "bundle" / name) for name in BUNDLE_FILES},
        "wrapper_sha256": sha256_file(wrapper),
        "completion_sha256": sha256_file(completion),
        "model_source_sha256": pin["sha256"],
        "model_disk_sha256": model_disk,
    }


def run(bundle, wrapper, completion, model, output, expected_source, prepare_only):
    output.mkdir(mode=0o700)
    result = {"scope": "test_only_guest", "source": expected_source, "passed": False,
              "machine": {"vcpus": 4, "memory_mib": 8192},
              "engine": {"threads": 2, "context_tokens": 1024, "weight_repack": False},
              "guest_started": False, "prepared": False}
    evidence_dir = output / "evidence"
    data = evidence_dir / "run/data.raw"
    flow = None
    try:
        result.update(prepare(bundle, wrapper, completion, model, output, expected_source))
        result["prepared"] = True
        if prepare_only:
            return result
        flow = MeasurementFlow(output / "bundle", evidence_dir, "en")
        evidence_dir.mkdir(mode=0o700)
        data.parent.mkdir(mode=0o700)
        shutil.copyfile(bundle / "data-template.raw", data)
        if sha256_file(data) != result["original_artifacts"]["data-template.raw"]:
            raise ValueError("initial Data copy differs from the verified template")
        (data.parent / "model.raw").symlink_to(output / "model.raw")
        guest = MeasurementGuest(flow.bundle, data.parent, 1)
        result["guest_started"] = True
        try:
            flow.first_boot(guest)
            continued = flow.confirm_after_reap(guest)
        finally:
            guest.stop()
        result.update(assess(guest.lines(), flow.samples, saved_text(data), continued))
    except (OSError, RuntimeError, subprocess.CalledProcessError, ValueError) as error:
        result["error_type"] = type(error).__name__
        if isinstance(error, FlowError):
            result["error"] = str(error)
    finally:
        data.unlink(missing_ok=True)
        if flow is not None:
            (data.parent / "model.raw").unlink(missing_ok=True)
        if flow is not None and scrub_secret(evidence_dir, flow.password):
            result["passed"] = False
            result["error_type"] = "secret_scrubbed"
            result.pop("error", None)
        (output / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("bundle", "wrapper", "completion", "model", "output"):
        parser.add_argument(arg, type=Path)
    parser.add_argument("--expected-source", required=True)
    parser.add_argument("--prepare-only", action="store_true")
    options = parser.parse_args()
    result = run(options.bundle.resolve(), options.wrapper.resolve(), options.completion.resolve(),
                 options.model.resolve(), options.output.resolve(), options.expected_source,
                 options.prepare_only)
    print(json.dumps(result))
    raise SystemExit(0 if result["prepared" if options.prepare_only else "passed"] else 1)


if __name__ == "__main__":
    main()
