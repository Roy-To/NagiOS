"""Observe readiness of one selected System bundle over a fresh serial log."""

from pathlib import Path
import subprocess
import time

from run_main_image_flow import DESKTOP_READY, FAILURE_MARKERS, REGISTRATION_READY, qemu_argv
from system_ab_update import BootHealth, BootPlan


class GuestStartupFailure(RuntimeError):
    """PID 1 failure or kernel panic was reported in this boot's serial log."""


def guest_argv(plan: BootPlan) -> list[str]:
    argv = qemu_argv(plan.system)
    qmp = argv.index("-qmp")
    del argv[qmp:qmp + 2]
    data_drive = argv.index("if=none,file=data.raw,format=raw,id=datadisk")
    data = str(plan.data).replace(",", ",,")
    argv[data_drive] = f"if=none,file={data},format=raw,id=datadisk"
    return argv


def reject_startup_failure(lines: list[str]) -> None:
    for marker in FAILURE_MARKERS:
        if any(marker in line for line in lines):
            # Preserve the fixed marker, without forwarding the raw serial line.
            raise GuestStartupFailure(f"System trial reported a Linux startup failure ({marker!r})")


def wait_for_ready(process: subprocess.Popen, serial: Path, timeout: float) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        exited = process.poll() is not None
        complete_lines = []
        if serial.exists():
            content = serial.read_text(encoding="utf-8", errors="replace")
            complete_lines = [line.rstrip("\r") for line in content.split("\n")[:-1]]
        reject_startup_failure(complete_lines)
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
    reject_startup_failure(serial.read_text(encoding="utf-8", errors="replace").split("\n"))
    if exit_code != 0:
        raise RuntimeError("System trial QEMU did not exit successfully after readiness")
    if commit_ready and plan.attempt is not None:
        return BootHealth(plan.bundle, plan.attempt)
    return None
