"""Observe readiness of one selected System bundle over a fresh serial log."""

from pathlib import Path
import re
import subprocess
import time

from run_main_image_flow import DESKTOP_READY, FAILURE_MARKERS, REGISTRATION_READY, qemu_argv
from system_ab_update import BootHealth, BootPlan


# These PID 1 messages identify a stopped startup stage. Do not forward their details.
PID1_STAGE_FAILURES = (
    ("nagi-init: release boot package inputs rejected (", "boot-package-inputs"),
    ("nagi-init: failed to mount devtmpfs (", "devtmpfs"),
    ("nagi-init: procfs/sysfs prerequisites failed (", "procfs-sysfs"),
    ("nagi-init: System boot stopped (", "system-mount"),
    ("nagi-init: Data mount stopped (", "data-mount"),
    ("nagi-init: release Data package store unavailable (", "data-package-store"),
    ("nagi-init: release System package admission failed (", "system-package-admission"),
    ("nagi-init: release Identity retirement unavailable (", "identity-retirement"),
)
OOM = re.compile(r"out of memory|oom-kill|oom_reaper", re.IGNORECASE)


class GuestStartupFailure(RuntimeError):
    """A Linux startup failure was reported in this boot's serial log."""


def guest_argv(plan: BootPlan) -> list[str]:
    argv = qemu_argv(plan.system)
    qmp = argv.index("-qmp")
    del argv[qmp:qmp + 2]
    data_drive = argv.index("if=none,file=data.raw,format=raw,id=datadisk")
    data = str(plan.data).replace(",", ",,")
    argv[data_drive] = f"if=none,file={data},format=raw,id=datadisk"
    return argv


def reject_startup_failure(serial_text: str) -> None:
    for line in serial_text.splitlines():
        for prefix, stage in PID1_STAGE_FAILURES:
            if line.startswith(prefix):
                raise GuestStartupFailure(
                    f"System trial reported a Linux startup failure (pid1:{stage})"
                )
    for marker in FAILURE_MARKERS:
        if marker in serial_text:
            # Preserve the fixed marker, without forwarding the raw serial line.
            raise GuestStartupFailure(f"System trial reported a Linux startup failure ({marker!r})")
    if OOM.search(serial_text):
        raise GuestStartupFailure("System trial reported a Linux startup failure (out of memory)")


def wait_for_ready(process: subprocess.Popen, serial: Path, timeout: float) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        exited = process.poll() is not None
        complete_lines = []
        if serial.exists():
            # A trailing CR can be the first byte of a still-pending CRLF.
            content = serial.read_bytes().decode("utf-8", errors="replace")
            reject_startup_failure(content)
            complete_lines = [line.rstrip("\r") for line in content.split("\n")[:-1]]
        if exited:
            raise RuntimeError("System trial QEMU exited before readiness")
        if any(line in (REGISTRATION_READY, DESKTOP_READY) for line in complete_lines):
            return
        time.sleep(0.2)
    raise TimeoutError("System trial did not report readiness before the deadline")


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


def observe_guest(
    plan: BootPlan, directory: Path, *, commit_ready: bool = True, timeout: float = 120
) -> BootHealth | None:
    """Run one isolated development boot and return readiness for this attempt."""
    directory.mkdir(mode=0o700)
    serial = directory / "serial.log"
    with (directory / "qemu.log").open("xb") as log:
        process = subprocess.Popen(
            guest_argv(plan), cwd=directory, stdin=subprocess.DEVNULL,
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
    reject_startup_failure(serial.read_text(encoding="utf-8", errors="replace"))
    if exit_code != 0:
        raise RuntimeError("System trial QEMU did not exit successfully after readiness")
    if commit_ready and plan.attempt is not None:
        return BootHealth(plan.bundle, plan.attempt)
    return None
