#!/usr/bin/env python3
"""Measure real Granite generation alongside the ordinary M28 four-app flow."""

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

from boot_acceptance import _parse_newc_records
from m28_real_ai_evidence import (
    CONTROL_ARGUMENT, CONTROL_READY, CONTROL_SAMPLE, CONTROL_STOPPED, GUEST_MEMORY_MIB,
    LOGIN_REVOKED, MEASUREMENT_ENGINE, MEASUREMENT_VCPUS, OOM, READY, SAMPLE, STOPPED,
    MeasurementRejected, assess, assess_control, model_pin, require_measurement_preflight,
    stage_model_disk,
)
from run_main_image_baseline import (
    BUNDLE_FILES, LOGIN_AUTHENTICATED, LOGIN_COMMITTED, LOGIN_PUBLICATIONS, OPEN_SHOTS,
    TimedGuest, sha256_file, verify_bundle, with_workload,
)
from run_main_image_flow import (
    DESKTOP_READY, FAILURE_MARKERS, REGISTRATION_READY, Flow, FlowError, saved_text,
    scrub_secret,
)


REGISTRATION_FORM_PRESENTED = "NAGI_LINUX_OWNER_LANGUAGE_FRAME_PRESENTED"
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
    control = False

    def __init__(self, bundle, run, boot, control=False):
        self.control = control
        super().__init__(bundle, run, boot)

    def launch_argv(self, bundle):
        argv = super().launch_argv(bundle)
        expected = {"-smp": str(MEASUREMENT_VCPUS), "-m": str(GUEST_MEMORY_MIB)}
        for option, value in expected.items():
            if argv.count(option) != 1:
                raise ValueError("missing or repeated measurement machine parameter")
            index = argv.index(option)
            if argv[index + 1:index + 2] != [value]:
                raise ValueError("QEMU arguments differ from the reported measurement machine")
        cmdline_index = argv.index("-append") + 1
        if CONTROL_ARGUMENT in argv[cmdline_index].split():
            raise ValueError("base bundle unexpectedly selects the no-model control")
        if self.control:
            argv[cmdline_index] += " " + CONTROL_ARGUMENT
        return argv + [
            "-drive", "if=none,file=model.raw,format=raw,readonly=on,id=modeldisk",
            "-device", "virtio-blk-pci,drive=modeldisk",
        ]

    def _serial_lines(self, *, final=False):
        try:
            data = self.serial.read_bytes()
        except FileNotFoundError:
            return []
        complete, _, tail = data.rpartition(b"\n")
        lines = [line.removesuffix("\r")
                 for line in complete.decode(errors="replace").split("\n")] if complete else []
        if final and tail:
            partial = tail.decode(errors="replace").removesuffix("\r")
            # An interrupted final line is evidence of failure only.
            if (any(marker in partial for marker in FAILURE_MARKERS) or OOM.search(partial)
                    or partial.startswith((LOGIN_REVOKED, "nagi-m28-ai: failed "))):
                lines.append(partial)
        return lines

    def lines(self, *, final=False):
        lines = self._serial_lines(final=final)
        for line in reversed(lines):
            if line.startswith("nagi-m28-ai: failed "):
                failure = re.fullmatch(r"nagi-m28-ai: failed stage=([a-z-]{1,40}) errno=([0-9]{1,5})", line)
                if failure is None:
                    raise FlowError("measurement worker emitted an invalid failure marker")
                stage, number = failure.groups()
                raise FlowError(f"measurement worker failed at {stage} (errno {number})")
        return lines

    def wait_for(self, marker, timeout, *, serial_before_submit=None) -> list[str]:
        deadline = time.monotonic() + timeout
        previous = serial_before_submit
        after = len(serial_before_submit) if serial_before_submit is not None else 0
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise FlowError(f"QEMU exited while waiting for {marker!r}")
            observed = self.lines(final=True)
            if previous is not None:
                if observed[:len(previous)] != previous:
                    raise FlowError("serial history changed after Unlock submission")
                previous = observed
            lines = observed[after:]
            require_healthy_serial(lines, f"while waiting for {marker!r}")
            if marker in lines:
                if self.process.poll() is not None:
                    raise FlowError(f"QEMU exited while waiting for {marker!r}")
                if time.monotonic() >= deadline:
                    break
                if marker == DESKTOP_READY:
                    publications = tuple(line for line in lines if line in LOGIN_PUBLICATIONS)
                    if publications != LOGIN_PUBLICATIONS:
                        raise FlowError(
                            "Desktop frame arrived without ordered Login authentication "
                            "and Session commit from exactly one Login"
                        )
                return observed
            if marker == DESKTOP_READY:
                for line in reversed(lines):
                    detail = LOGIN_FAILURE_DETAILS.get(line)
                    if detail is not None:
                        raise FlowError(detail)
            time.sleep(0.2)
        raise FlowError(f"timed out after {timeout:.0f} s waiting for {marker!r}")


    def failure_progress(self):
        lines = self._serial_lines()
        registration_denials = {}
        for line in lines:
            if line.startswith(REGISTRATION_DENIAL_PREFIX):
                stage = line.removeprefix(REGISTRATION_DENIAL_PREFIX).partition(" ")[0]
                if stage in REGISTRATION_DENIAL_STAGES:
                    registration_denials[stage] = registration_denials.get(stage, 0) + 1
        if self.control:
            return {
                "registration_denials": registration_denials,
                "control_started": CONTROL_READY in lines,
                "control_stopped": CONTROL_STOPPED in lines,
                "control_samples": sum(CONTROL_SAMPLE.fullmatch(line) is not None for line in lines),
            }
        return {
            "registration_denials": registration_denials,
            "generation_started": READY in lines,
            "exact_reap_marker": STOPPED in lines,
            "generation_samples": sum(SAMPLE.fullmatch(line) is not None for line in lines),
            "desktop_startup": {
                name: marker in lines for name, marker in DESKTOP_STARTUP_MARKERS.items()
            },
        }


def require_healthy_serial(lines, phase):
    if any(marker in line for line in lines for marker in FAILURE_MARKERS):
        raise FlowError(f"guest reported a boot failure {phase}")
    if any(OOM.search(line) for line in lines):
        raise FlowError(f"guest reported an out-of-memory condition {phase}")
    if any(line.startswith(LOGIN_REVOKED) for line in lines):
        raise FlowError(f"guest reported Login revocation {phase}")


class MeasurementFlow(Flow):
    ready, stopped, sample = READY, STOPPED, SAMPLE

    def __init__(self, bundle, output, locale, control=False):
        super().__init__(bundle, output, locale)
        self.samples = {}
        self.sample_history = []
        self.post_reap_history = []
        self.post_reap_login_observed = False
        self.ready, self.stopped, self.sample = (
            (CONTROL_READY, CONTROL_STOPPED, CONTROL_SAMPLE) if control
            else (READY, STOPPED, SAMPLE)
        )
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

    def _submit_unlock(self, guest, *, after_reap=False):
        phase = "before post-reap Login" if after_reap else "before initial Login"
        before_typing = self._check_guest_health(guest, phase)
        if after_reap:
            self.verify_sample_history(before_typing)
            self.verify_post_reap_history(before_typing)
        guest.type(self.password)
        before_submit = self._check_guest_health(guest, phase)
        if before_submit[:len(before_typing)] != before_typing:
            raise FlowError("serial history changed before Unlock submission")
        if any(line in LOGIN_PUBLICATIONS for line in before_submit[len(before_typing):]):
            raise FlowError("Login evidence appeared before Unlock submission")
        guest.keys("ret")
        return guest.wait_for(DESKTOP_READY, 120, serial_before_submit=before_submit)

    @staticmethod
    def _check_guest_health(guest, phase):
        lines = guest.lines(final=True)
        require_healthy_serial(lines, phase)
        if guest.process.poll() is not None:
            raise FlowError(f"QEMU exited {phase}")
        return lines

    def verify_sample_history(self, lines):
        if lines[:len(self.sample_history)] != self.sample_history:
            raise FlowError("serial history changed after an app sample was credited")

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
            observed_at = time.monotonic()
            if observed_at >= deadline:
                raise FlowError(f"no screen change for {name}")
            response_seconds = round(observed_at - guest.input_started, 3)
            # Require a fresh sample after the first pixels, while the engine
            # is still alive. The existing flow also captures the settled view.
            previous = guest.lines()
            self.verify_sample_history(previous)
            first_new_line = len(previous)
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                lines = guest.lines()
                if lines[:len(previous)] != previous:
                    raise FlowError(f"serial history changed before the generation sample for {name}")
                previous = lines
                if self.stopped in lines:
                    raise FlowError(f"engine stopped during {name}")
                for i in range(first_new_line, len(lines)):
                    if self.sample.fullmatch(lines[i]):
                        if time.monotonic() >= deadline:
                            raise FlowError(f"no fresh generation sample for {name}")
                        image = super().shot(guest, name, step, require_stable=True)
                        settled_seconds = round(time.monotonic() - guest.input_started, 3)
                        settled_lines = guest.lines(final=True)
                        require_healthy_serial(settled_lines, f"before accepting the settled view for {name}")
                        if settled_lines[:len(lines)] != lines:
                            raise FlowError(f"serial history changed before the settled view for {name}")
                        if guest.process.poll() is not None:
                            raise FlowError(f"QEMU exited before accepting the settled view for {name}")
                        if self.stopped in settled_lines:
                            raise FlowError(f"engine stopped before the settled view for {name}")
                        if image == prior_frame:
                            raise FlowError(f"settled view returned to the prior frame for {name}")
                        self.samples[OPEN_SHOTS[name]] = (i, response_seconds, settled_seconds)
                        self.sample_history = settled_lines
                        return image
                time.sleep(0.05)
            raise FlowError(f"no fresh generation sample for {name}")
        image = super().shot(guest, name, step)
        if name == "create-account-filled":
            self.registration_form = image
        if name == "desktop":
            guest.wait_for(self.ready, 610)
        return image

    def confirm_after_reap(self, guest):
        self.post_reap_history = guest.wait_for(self.stopped, 400)
        login_serial = self._submit_unlock(guest, after_reap=True)
        desktop = self.shot(guest, "post-stop-desktop", "Desktop after engine reap")
        self.post_reap_history = login_serial
        self.post_reap_login_observed = True
        before_notes = self._check_guest_health(guest, "before opening Notes after engine reap")
        self.verify_post_reap_history(before_notes)
        self.post_reap_history = before_notes
        guest.keys("ret")
        notes = self.shot(guest, "post-stop-notes", "Notes after engine reap")
        notes_serial = self._check_guest_health(guest, "before accepting Notes after engine reap")
        self.verify_post_reap_history(notes_serial)
        self.post_reap_history = notes_serial
        return notes != desktop and notes == self.reopened["notes"]

    def verify_post_reap_history(self, lines):
        if lines[:len(self.post_reap_history)] != self.post_reap_history:
            raise FlowError("post-reap serial history changed after the reap or Login was observed")
        if self.post_reap_login_observed and any(
            line in LOGIN_PUBLICATIONS for line in lines[len(self.post_reap_history):]
        ):
            raise FlowError("unexpected Login publication outside the post-reap Unlock")


BOOT_EXECUTABLES = ("nagi-m28-product-init", "nagi-m28-ai-completion")


def verify_test_bundle(bundle, original, wrapper_sha, completion_sha, archive_sha):
    archive = (bundle / "initramfs.cpio").read_bytes()
    actual_archive_sha = hashlib.sha256(archive).hexdigest()
    if actual_archive_sha != archive_sha:
        raise ValueError("assembled initramfs changed before verification")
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
    return {**immutable, "initramfs.cpio": actual_archive_sha}


def reuse_preflight_disk(receipt, receipt_sha256, output, expected_source, artifacts):
    receipt_bytes = receipt.read_bytes()
    if hashlib.sha256(receipt_bytes).hexdigest() != receipt_sha256:
        raise ValueError("preflight receipt differs from its independently fixed SHA-256")
    previous = json.loads(receipt_bytes)
    require_measurement_preflight(previous)
    if (previous.get("source") != expected_source
            or any(previous.get(key) != value for key, value in artifacts.items())):
        raise ValueError("preflight receipt differs from the fixed measurement inputs")
    expected_digest = previous.get("model_disk_sha256")
    if not isinstance(expected_digest, str) or not re.fullmatch(r"[0-9a-f]{64}", expected_digest):
        raise ValueError("preflight receipt lacks a fixed model disk digest")
    with tempfile.TemporaryDirectory(dir=output) as workspace:
        candidate = Path(workspace) / "model.raw"
        shutil.copyfile(receipt.parent / "model.raw", candidate)
        if sha256_file(candidate) != expected_digest:
            raise ValueError("model disk differs from the preflight receipt")
        candidate.chmod(0o400)
        os.link(candidate, output / "model.raw")
    return {"model_disk_sha256": expected_digest,
            "reused_preflight_sha256": receipt_sha256}


def prepare(bundle, wrapper, completion, model, output, expected_source, *,
            reuse_preflight=None, reuse_preflight_sha256=None):
    if (reuse_preflight is None) != (reuse_preflight_sha256 is None):
        raise ValueError("preflight reuse requires both the receipt and its fixed SHA-256")
    original = verify_bundle(bundle, expected_source)
    wrapper_sha = sha256_file(wrapper)
    engine = completion.read_bytes()
    completion_sha = hashlib.sha256(engine).hexdigest()
    test_bundle = output / "bundle"
    assembled = with_workload(
        bundle, wrapper, test_bundle, ((BOOT_EXECUTABLES[1], 0o100755, engine),),
        expected_cpio=original["initramfs.cpio"],
    )
    test_artifacts = verify_test_bundle(
        test_bundle, original, wrapper_sha, completion_sha, assembled.archive_sha256,
    )
    pin = model_pin()
    artifacts = {
        "original_artifacts": original,
        "test_artifacts": test_artifacts,
        "wrapper_sha256": wrapper_sha,
        "completion_sha256": completion_sha,
        "model_source_sha256": pin["sha256"],
    }
    if reuse_preflight is not None:
        if model.stat().st_size != pin["size_bytes"] or sha256_file(model) != pin["sha256"]:
            raise ValueError("model does not match the pinned GGUF")
        reused = reuse_preflight_disk(
            reuse_preflight, reuse_preflight_sha256, output, expected_source, artifacts,
        )
        return {**artifacts, **reused}
    return {**artifacts, "model_disk_sha256": stage_model_disk(model, output / "model.raw", pin)}


def run(bundle, wrapper, completion, model, output, expected_source, prepare_only, control=False,
        *, reuse_preflight=None, reuse_preflight_sha256=None):
    output.mkdir(mode=0o700)
    result = {"scope": "test_only_guest", "source": expected_source, "passed": False,
              "machine": {"vcpus": MEASUREMENT_VCPUS, "memory_mib": GUEST_MEMORY_MIB},
              "engine": dict(MEASUREMENT_ENGINE),
              "guest_started": False, "prepared": False}
    if control:
        result.update(scope="test_only_guest_no_model_control", engine=None)
    evidence_dir = output / "evidence"
    data = evidence_dir / "run/data.raw"
    flow = None
    guest = None
    stage = "preflight"
    try:
        result.update(prepare(bundle, wrapper, completion, model, output, expected_source,
                              reuse_preflight=reuse_preflight, reuse_preflight_sha256=reuse_preflight_sha256))
        result["prepared"] = True
        if prepare_only:
            return result
        stage = "guest_setup"
        flow = MeasurementFlow(output / "bundle", evidence_dir, "en", control=control)
        evidence_dir.mkdir(mode=0o700)
        data.parent.mkdir(mode=0o700)
        shutil.copyfile(bundle / "data-template.raw", data)
        with data.open("rb") as initial:
            initial_identity = os.fstat(initial.fileno())
            initial_digest = hashlib.file_digest(initial, "sha256").hexdigest()
            if initial_digest != result["original_artifacts"]["data-template.raw"]:
                raise ValueError("initial Data copy differs from the verified template")
            (data.parent / "model.raw").symlink_to(output / "model.raw")
            if not os.path.samestat(initial_identity, data.lstat()):
                raise FlowError("the original Data copy was replaced before launch")
            guest = MeasurementGuest(flow.bundle, data.parent, 1, control=control)
            result["guest_started"] = True
            flow_completed = False
            try:
                stage = "boot_media"
                boot_media = guest.boot_media(flow.bundle, model=output / "model.raw")
                if not os.path.samestat(initial_identity, data.lstat()):
                    raise FlowError("the original Data copy was replaced before measurement")
                result["boot_media"] = boot_media
                stage = "measurement"
                flow.first_boot(guest)
                stage = "post_reap"
                continued = flow.confirm_after_reap(guest)
                flow_completed = True
            finally:
                if flow_completed:
                    stage = "guest_stop"
                try:
                    result["qemu_clean_stop"] = guest.stop() is True
                except (OSError, RuntimeError) as cleanup_error:
                    result["guest_cleanup_error_type"] = type(cleanup_error).__name__
                    if flow_completed:
                        raise
                finally:
                    returncode = guest.process.returncode
                    if type(returncode) is int:
                        result["qemu_returncode"] = returncode
            if result.get("qemu_returncode") != 0:
                raise FlowError("QEMU did not exit successfully after measurement")
            if result.get("qemu_clean_stop") is not True:
                raise FlowError("QMP did not acknowledge the guest stop after measurement")
            if not os.path.samestat(initial_identity, data.lstat()):
                raise FlowError("the original Data copy was replaced")
            stage = "final_serial"
            lines = guest.lines(final=True)
            require_healthy_serial(lines, "in final serial")
            flow.verify_sample_history(lines)
            flow.verify_post_reap_history(lines)
            stage = "data_readback"
            persisted = saved_text(data, expected_identity=initial_identity)
            if not os.path.samestat(initial_identity, data.lstat()):
                raise FlowError("the original Data copy was replaced during readback")
            stage = "assessment"
            assessor = assess_control if control else assess
            result.update(assessor(lines, flow.samples, persisted, continued))
            if not result["passed"]:
                result["failure_stage"] = stage
    except (OSError, RuntimeError, subprocess.CalledProcessError, ValueError) as error:
        result["error_type"] = type(error).__name__
        result["failure_stage"] = stage
        if isinstance(error, MeasurementRejected):
            result["rejection"] = error.reason
        if isinstance(error, FlowError):
            detail = str(error)
            if flow is None or flow.password not in detail:
                result["error"] = detail
        if guest is not None:
            try:
                result["failure_progress"] = guest.failure_progress()
                result["failure_progress"]["app_frames_sampled"] = len(flow.samples)
                result["failure_progress"]["registration_screenshots"] = flow.registration_screenshots()
            except OSError:
                result["failure_progress"] = None
    finally:
        cleanup_errors = {}
        if flow is not None:
            for medium in (data, data.parent / "model.raw"):
                try:
                    medium.unlink(missing_ok=True)
                except OSError as error:
                    cleanup_errors[medium.name] = type(error).__name__
        if cleanup_errors:
            result["passed"] = False
            result.setdefault("failure_stage", "media_cleanup")
            result["media_cleanup_error_types"] = cleanup_errors
        # The workflow never uploads this private tree. Leave unreadable media alone.
        elif flow is not None:
            try:
                leaked = scrub_secret(evidence_dir, flow.password)
            except OSError as error:
                result["passed"] = False
                result.setdefault("failure_stage", "evidence_scrub")
                result["evidence_scrub_error_type"] = type(error).__name__
            else:
                if leaked:
                    result["passed"] = False
                    result.setdefault("failure_stage", "evidence_scrub")
                    result.setdefault("error_type", "secret_scrubbed")
                    result["evidence_secret_scrubbed"] = True
                    result.pop("error", None)
        with tempfile.TemporaryDirectory(dir=output, prefix=".m28-result-") as directory:
            staged = Path(directory) / "result.json"
            staged.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
            os.link(staged, output / staged.name)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("bundle", "wrapper", "completion", "model", "output"):
        parser.add_argument(arg, type=Path)
    parser.add_argument("--expected-source", required=True)
    parser.add_argument("--prepare-only", action="store_true")
    parser.add_argument("--no-model-control", action="store_true",
                        help="keep the test boot inputs and attached drive, but leave the model unused")
    parser.add_argument("--reuse-preflight", type=Path,
                        help="copy the verified model disk beside the given no-start result.json")
    parser.add_argument("--reuse-preflight-sha256",
                        help="SHA-256 recorded independently for that no-start result.json")
    options = parser.parse_args()
    if (options.reuse_preflight is None) != (options.reuse_preflight_sha256 is None):
        parser.error("--reuse-preflight and --reuse-preflight-sha256 must be supplied together")
    result = run(options.bundle.resolve(), options.wrapper.resolve(), options.completion.resolve(),
                 options.model.resolve(), options.output.resolve(), options.expected_source,
                 options.prepare_only, options.no_model_control, reuse_preflight=options.reuse_preflight,
                 reuse_preflight_sha256=options.reuse_preflight_sha256)
    print(json.dumps(result))
    raise SystemExit(0 if result["prepared" if options.prepare_only else "passed"] else 1)


if __name__ == "__main__":
    main()
