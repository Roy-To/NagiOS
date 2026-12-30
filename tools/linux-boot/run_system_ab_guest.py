"""Observe readiness of one selected System bundle over a fresh serial log."""

import os
from pathlib import Path
import re
import subprocess
import time

from run_main_image_flow import DESKTOP_READY, FAILURE_MARKERS, REGISTRATION_READY, qemu_argv
from system_ab_trial_boot import READBACK_PREFIX, ProjectedTrialBoot
from system_ab_update import BootHealth, BootPlan


# These PID 1 messages identify a stopped startup stage. Do not forward their details.
PID1_STAGE_FAILURES = (
    ("nagi-init: release boot package inputs rejected (", "boot-package-inputs"),
    ("nagi-init: failed to mount devtmpfs (", "devtmpfs"),
    ("nagi-init: procfs/sysfs prerequisites failed (", "procfs-sysfs"),
    ("nagi-init: System boot stopped (", "system-mount"),
    ("nagi-init: Data mount stopped (", "data-mount"),
    ("nagi-init: release Data package store unavailable (", "data-package-store"),
    ("nagi-init: boot package-store directory descriptor unavailable", "package-store-fd-missing"),
    ("nagi-init: cannot retain boot package directory (", "package-store-fd-retain"),
    ("nagi-init: package-store directory descriptor rejected (", "package-store-fd-rejected"),
    ("nagi-init: package-store restore/admission unavailable (", "package-store-restore"),
    ("nagi-init: release System package admission failed (", "system-package-admission"),
    ("nagi-init: release Identity recovery rejected (", "identity-recovery"),
    ("nagi-init: release Identity retirement unavailable (", "identity-retirement"),
)
PID1_CHECKPOINTS = (
    ("nagi-init: devtmpfs mounted before service startup", "devtmpfs-mounted"),
    ("nagi-init: procfs/sysfs mount prerequisites verified before service startup (", "procfs-sysfs-verified"),
    ("nagi-init: boot service package verified generation=", "boot-service-verified"),
    ("nagi-init: release Identity recovery and live C3 continuation verified", "identity-recovered"),
)
OOM = re.compile(r"out of memory|oom-kill|oom_reaper", re.IGNORECASE)


class GuestStartupFailure(RuntimeError):
    """A Linux startup failure was reported in this boot's serial log."""

    def __init__(self, message: str, reason: str):
        super().__init__(message)
        self.reason = reason


class GuestExitedBeforeReady(RuntimeError):
    """QEMU exited before a complete readiness line."""


class GuestExitAfterReady(RuntimeError):
    """QEMU did not return a successful status after readiness."""


class GuestReadinessTimeout(TimeoutError):
    """The guest did not report readiness by the deadline."""


def guest_argv(plan: BootPlan) -> list[str]:
    argv = qemu_argv(plan.system)
    qmp = argv.index("-qmp")
    del argv[qmp:qmp + 2]
    data_drive = argv.index("if=none,file=data.raw,format=raw,id=datadisk")
    data = str(plan.data).replace(",", ",,")
    argv[data_drive] = f"if=none,file={data},format=raw,id=datadisk"
    return argv


def add_checkpoint(failure: Exception, serial_text: str) -> None:
    checkpoint = "none-observed"
    for line in serial_text.split("\n")[:-1]:
        for prefix, name in PID1_CHECKPOINTS:
            if line.startswith(prefix):
                checkpoint = name
    failure.last_pid1_checkpoint = checkpoint
    failure.add_note(f"Last PID 1 checkpoint before failure: {checkpoint}")


def reject_startup_failure(serial_text: str) -> None:
    for line in serial_text.splitlines():
        for prefix, stage in PID1_STAGE_FAILURES:
            if line.startswith(prefix):
                failure = GuestStartupFailure(
                    f"System trial reported a Linux startup failure (pid1:{stage})",
                    f"pid1:{stage}",
                )
                add_checkpoint(failure, serial_text.partition(line)[0])
                raise failure
    for marker in FAILURE_MARKERS:
        if marker in serial_text:
            failure = GuestStartupFailure(
                f"System trial reported a Linux startup failure ({marker!r})",
                "pid1-startup" if marker == "nagi-init: startup failed" else "kernel-panic",
            )
            add_checkpoint(failure, serial_text.partition(marker)[0])
            raise failure
    if match := OOM.search(serial_text):
        failure = GuestStartupFailure(
            "System trial reported a Linux startup failure (out of memory)", "out-of-memory"
        )
        add_checkpoint(failure, serial_text[:match.start()])
        raise failure


def wait_for_ready(process: subprocess.Popen, serial: Path, timeout: float) -> None:
    deadline = time.monotonic() + timeout
    content = ""
    while time.monotonic() < deadline:
        exited = process.poll() is not None
        complete_lines = []
        if serial.exists():
            # A trailing CR can be the first byte of a still-pending CRLF.
            content = serial.read_bytes().decode("utf-8", errors="replace")
            reject_startup_failure(content)
            complete_lines = [line.rstrip("\r") for line in content.split("\n")[:-1]]
        if exited:
            failure = GuestExitedBeforeReady("System trial QEMU exited before readiness")
            add_checkpoint(failure, content)
            raise failure
        if any(line in (REGISTRATION_READY, DESKTOP_READY) for line in complete_lines):
            return
        time.sleep(0.2)
    failure = GuestReadinessTimeout("System trial did not report readiness before the deadline")
    add_checkpoint(failure, content)
    raise failure


def reap_guest(process: subprocess.Popen) -> int | None:
    exit_code = process.poll()
    if exit_code is not None:
        return exit_code
    process.terminate()
    try:
        return process.wait(timeout=20)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=20)
        return None


def private_file(name: str, flags: int) -> int:
    return os.open(name, flags, 0o600)


def observe_guest(
    plan: BootPlan, directory: Path, *, commit_ready: bool = True, timeout: float = 120,
    projected_trial: ProjectedTrialBoot | None = None,
) -> BootHealth | None:
    """Run one isolated development boot and return readiness for this attempt."""
    directory.mkdir(mode=0o700)
    serial = directory / "serial.log"
    argv = guest_argv(plan)
    if projected_trial is not None:
        archive = directory / "trial-initramfs.cpio"
        with open(archive, "xb", opener=private_file) as stream:
            stream.write(projected_trial.archive)
        argv[argv.index("-initrd") + 1] = str(archive.resolve())
    with (directory / "qemu.log").open("xb") as log:
        process = subprocess.Popen(
            argv, cwd=directory, stdin=subprocess.DEVNULL,
            stdout=log, stderr=subprocess.STDOUT,
        )
        try:
            wait_for_ready(process, serial, timeout)
        except BaseException as failure:
            try:
                reap_guest(process)
            except (OSError, subprocess.SubprocessError) as cleanup:
                failure.add_note(f"QEMU cleanup failed ({type(cleanup).__name__})")
            raise
        exit_code = reap_guest(process)
    content = serial.read_text(encoding="utf-8", errors="replace")
    reject_startup_failure(content)
    if exit_code != 0:
        failure = GuestExitAfterReady("System trial QEMU did not exit successfully after readiness")
        add_checkpoint(failure, content)
        raise failure
    if projected_trial is not None:
        complete, _, incomplete = content.rpartition("\n")
        seen = [line.rstrip("\r") for line in complete.split("\n") if line.startswith(READBACK_PREFIX)]
        expected = projected_trial.expected_readback
        if seen != ([] if expected is None else [expected]) or incomplete.startswith(READBACK_PREFIX):
            failure = GuestStartupFailure(
                "System trial did not report an exact C3 journal readback", "c3-journal-readback",
            )
            add_checkpoint(failure, content)
            raise failure
    if commit_ready and plan.attempt is not None:
        return BootHealth(plan.bundle, plan.attempt)
    return None
