#!/usr/bin/env python3
"""Measure real Granite generation alongside the ordinary M28 four-app flow."""

import argparse
import hashlib
import json
import re
import shutil
import subprocess
import time
from pathlib import Path

from boot_acceptance import _parse_newc_records
from m28_real_ai_evidence import (
    GUEST_MEMORY_MIB, READY, SAMPLE, STOPPED, assess, model_pin, stage_model_disk,
)
from run_main_image_baseline import (
    BUNDLE_FILES, OPEN_SHOTS, TimedGuest, sha256_file, verify_bundle, with_workload,
)
from run_main_image_flow import (
    DESKTOP_READY, FAILURE_MARKERS, REGISTRATION_READY, Flow, FlowError, saved_text,
    scrub_secret,
)


MEASUREMENT_VCPUS = 4
REGISTRATION_FORM_PRESENTED = "NAGI_LINUX_OWNER_LANGUAGE_FRAME_PRESENTED"
LOGIN_AUTHENTICATED = "nagi-init: release Login authenticated"
LOGIN_COMMITTED = "nagi-init: release Login session committed"
DESKTOP_STARTUP_MARKERS = {
    "registration_ready": REGISTRATION_READY,
    "registration_language_input_accepted": "NAGI_LINUX_OWNER_LANGUAGE_INPUT_ACCEPTED",
    "registration_language_confirmed": "NAGI_LINUX_OWNER_LANGUAGE_CONFIRMED",
    "registration_language_frame_failed": "NAGI_LINUX_OWNER_LANGUAGE_FRAME_FAILED",
    "registration_form_presented": REGISTRATION_FORM_PRESENTED,
    "login_authenticated": LOGIN_AUTHENTICATED,
    "login_committed": LOGIN_COMMITTED,
    "desktop_entered": "nagi-init: release Desktop entered",
    "desktop_frame_committed": DESKTOP_READY,
}
REGISTRATION_SCREENSHOTS = {
    "language_selection": "language.png",
    "account_form": "create-account.png",
    "filled_account_form": "create-account-filled.png",
    "unlock_candidate": "unlock.png",
}
REGISTRATION_DENIAL_PREFIX = "nagi-init: owner registration denied stage="
REGISTRATION_DENIAL_STAGES = (
    "c1-admission", "c1-c3-correlation", "c1-provision", "c3-continuation",
    "c3-receipt", "console", "derive", "identity", "account-store", "locale-store",
)
LOGIN_FAILURE_DETAILS = {
    "nagi-init: release Login authentication denied": "Login authentication denied",
    "nagi-init: release Login throttle persistence unavailable": "Login throttle store unavailable",
    **{
        f"nagi-init: release Login session rejected stage={stage}": f"Login session rejected at {stage}"
        for stage in ("stage", "commit", "checked-context", "revalidation", "rollback")
    },
}


class MeasurementGuest(TimedGuest):
    def launch_argv(self, bundle):
        argv = super().launch_argv(bundle)
        expected = {"-smp": str(MEASUREMENT_VCPUS), "-m": str(GUEST_MEMORY_MIB)}
        for option, value in expected.items():
            if argv.count(option) != 1:
                raise ValueError("missing or repeated measurement machine parameter")
            index = argv.index(option)
            if argv[index + 1:index + 2] != [value]:
                raise ValueError("QEMU arguments differ from the reported measurement machine")
        return argv + [
            "-drive", "if=none,file=model.raw,format=raw,readonly=on,id=modeldisk",
            "-device", "virtio-blk-pci,drive=modeldisk",
        ]

    def _complete_serial_lines(self):
        try:
            data = self.serial.read_bytes()
        except FileNotFoundError:
            return []
        complete = data.rpartition(b"\n")[0]
        if not complete:
            return []
        return [line.removesuffix("\r") for line in complete.decode(errors="replace").split("\n")]

    def lines(self):
        lines = self._complete_serial_lines()
        for line in reversed(lines):
            if line.startswith("nagi-m28-ai: failed "):
                failure = re.fullmatch(r"nagi-m28-ai: failed stage=([a-z-]{1,40}) errno=([0-9]{1,5})", line)
                if failure is None:
                    raise FlowError("measurement worker emitted an invalid failure marker")
                stage, number = failure.groups()
                raise FlowError(f"measurement worker failed at {stage} (errno {number})")
        return lines

    def wait_for(self, marker, timeout, *, after=0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise FlowError(f"QEMU exited while waiting for {marker!r}")
            lines = self.lines()[after:]
            if marker in lines:
                if marker == DESKTOP_READY:
                    frame = lines.index(DESKTOP_READY)
                    try:
                        authenticated = lines.index(LOGIN_AUTHENTICATED, 0, frame)
                        lines.index(LOGIN_COMMITTED, authenticated + 1, frame)
                    except ValueError:
                        raise FlowError(
                            "Desktop frame arrived without ordered Login authentication and Session commit"
                        ) from None
                return
            if marker == DESKTOP_READY:
                for line in reversed(lines):
                    detail = LOGIN_FAILURE_DETAILS.get(line)
                    if detail is not None:
                        raise FlowError(detail)
            for failure in FAILURE_MARKERS:
                if any(failure in line for line in lines):
                    raise FlowError(f"guest reported {failure!r} while waiting for {marker!r}")
            time.sleep(0.2)
        raise FlowError(f"timed out after {timeout:.0f} s waiting for {marker!r}")


    def failure_progress(self):
        lines = self._complete_serial_lines()
        registration_denials = {}
        for line in lines:
            if line.startswith(REGISTRATION_DENIAL_PREFIX):
                stage = line.removeprefix(REGISTRATION_DENIAL_PREFIX).partition(" ")[0]
                if stage in REGISTRATION_DENIAL_STAGES:
                    registration_denials[stage] = registration_denials.get(stage, 0) + 1
        return {
            "registration_denials": registration_denials,
            "generation_started": READY in lines,
            "exact_reap_marker": STOPPED in lines,
            "generation_samples": sum(SAMPLE.fullmatch(line) is not None for line in lines),
            "desktop_startup": {
                name: marker in lines for name, marker in DESKTOP_STARTUP_MARKERS.items()
            },
        }


class MeasurementFlow(Flow):
    def __init__(self, bundle, output, locale):
        super().__init__(bundle, output, locale)
        self.samples = {}
        self.registration_form = None

    def registration_screenshots(self):
        # Flow records a shot only after the frame has been captured and saved.
        names = {step["screen"].partition("-")[2] for step in self.steps}
        return {key: name in names for key, name in REGISTRATION_SCREENSHOTS.items()}

    def unlock(self, guest, when):
        frame = self.shot(guest, "unlock", f"Unlock {when}")
        if when == "after registration":
            if self.registration_form is None:
                raise FlowError("registration form was not captured")
            if frame == self.registration_form:
                raise FlowError("registration form did not change after submission")
        self._submit_unlock(guest)

    def _submit_unlock(self, guest):
        after = len(guest.lines())
        guest.type(self.password)
        guest.keys("ret")
        guest.wait_for(DESKTOP_READY, 120, after=after)

    def shot(self, guest, name, step):
        if name == "create-account":
            guest.wait_for(REGISTRATION_FORM_PRESENTED, 120)
        if name in OPEN_SHOTS:
            deadline = time.monotonic() + 30
            screen = guest.run / "pending.png"
            prior_frame = guest.last
            while guest.screen(screen) == prior_frame:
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
                if STOPPED in lines:
                    raise FlowError(f"engine stopped during {name}")
                for i in range(first_new_line, len(lines)):
                    if SAMPLE.fullmatch(lines[i]):
                        image = super().shot(guest, name, step, require_stable=True)
                        if STOPPED in guest.lines():
                            raise FlowError(f"engine stopped before the settled view for {name}")
                        if image == prior_frame:
                            raise FlowError(f"settled view returned to the prior frame for {name}")
                        self.samples[OPEN_SHOTS[name]] = (i, response_seconds)
                        return image
                time.sleep(0.05)
            raise FlowError(f"no fresh generation sample for {name}")
        image = super().shot(guest, name, step)
        if name == "create-account-filled":
            self.registration_form = image
        if name == "desktop":
            guest.wait_for(READY, 610)
        return image

    def confirm_after_reap(self, guest):
        guest.wait_for(STOPPED, 400)
        self._submit_unlock(guest)
        desktop = self.shot(guest, "post-stop-desktop", "Desktop after engine reap")
        guest.keys("ret")
        notes = self.shot(guest, "post-stop-notes", "Notes after engine reap")
        return notes != desktop and notes == self.reopened["notes"]


BOOT_EXECUTABLES = ("nagi-m28-product-init", "nagi-m28-ai-completion")


def verify_test_bundle(bundle, original, wrapper_sha, completion_sha, *, derived_archive_sha=None):
    archive = (bundle / "initramfs.cpio").read_bytes()
    archive_sha = hashlib.sha256(archive).hexdigest()
    if derived_archive_sha is not None and archive_sha != derived_archive_sha:
        raise ValueError("measurement archive differs from the composed archive")
    init, records = _parse_newc_records(archive, retain_payloads=set(BOOT_EXECUTABLES))
    if hashlib.sha256(init).hexdigest() != wrapper_sha:
        raise ValueError("measurement init differs from its fixed input")
    expected = dict(zip(BOOT_EXECUTABLES, (original["init"], completion_sha)))
    actual = {name: hashlib.sha256(payload).hexdigest() for name, fields, payload in records
              if name in expected and fields[1] == 0o100755}
    if actual != expected:
        raise ValueError("retained product init or completion differs from its fixed input")
    immutable = {name: sha256_file(bundle / name) for name in BUNDLE_FILES
                 if name != "initramfs.cpio"}
    if any(original[name] != digest for name, digest in immutable.items()):
        raise ValueError("measurement kernel, System or Data template changed")
    return {**immutable, "initramfs.cpio": archive_sha}


def prepare(bundle, wrapper, completion, model, output, expected_source):
    original = verify_bundle(bundle, expected_source)
    wrapper_sha = sha256_file(wrapper)
    engine = completion.read_bytes()
    completion_sha = hashlib.sha256(engine).hexdigest()
    test_bundle = output / "bundle"
    derived_archive_sha = with_workload(
        bundle, wrapper, test_bundle, ((BOOT_EXECUTABLES[1], 0o100755, engine),),
        original_archive_sha=original["initramfs.cpio"],
    )
    test_artifacts = verify_test_bundle(
        test_bundle, original, wrapper_sha, completion_sha, derived_archive_sha=derived_archive_sha,
    )
    pin = model_pin()
    model_disk = stage_model_disk(model, output / "model.raw", pin)
    return {
        "original_artifacts": original,
        "test_artifacts": test_artifacts,
        "wrapper_sha256": wrapper_sha,
        "completion_sha256": completion_sha,
        "model_source_sha256": pin["sha256"],
        "model_disk_sha256": model_disk,
    }


def run(bundle, wrapper, completion, model, output, expected_source, prepare_only):
    output.mkdir(mode=0o700)
    result = {"scope": "test_only_guest", "source": expected_source, "passed": False,
              "machine": {"vcpus": MEASUREMENT_VCPUS, "memory_mib": GUEST_MEMORY_MIB},
              "engine": {"threads": 2, "context_tokens": 1024, "weight_repack": False},
              "guest_started": False, "prepared": False}
    evidence_dir = output / "evidence"
    data = evidence_dir / "run/data.raw"
    flow = None
    guest = None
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
        flow_completed = False
        try:
            flow.first_boot(guest)
            continued = flow.confirm_after_reap(guest)
            flow_completed = True
        finally:
            try:
                guest.stop()
            except (OSError, RuntimeError) as cleanup_error:
                result["guest_cleanup_error_type"] = type(cleanup_error).__name__
                if flow_completed:
                    raise
        result.update(assess(guest.lines(), flow.samples, saved_text(data), continued))
    except (OSError, RuntimeError, subprocess.CalledProcessError, ValueError) as error:
        result["error_type"] = type(error).__name__
        if isinstance(error, FlowError):
            result["error"] = str(error)
        if guest is not None:
            try:
                result["failure_progress"] = guest.failure_progress()
                result["failure_progress"]["app_frames_sampled"] = len(flow.samples)
                result["failure_progress"]["registration_screenshots"] = flow.registration_screenshots()
            except OSError:
                result["failure_progress"] = None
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
