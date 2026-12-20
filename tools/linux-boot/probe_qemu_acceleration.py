"""Time a synthetic x86 BIOS boot with the current user's QEMU accelerators."""

import hashlib
import os
import platform
from pathlib import Path
import stat
import statistics
import subprocess
import tempfile
import time


SAMPLES = 3
TIMEOUT_SECONDS = 15
# Real mode: mov dx, 0xf4; mov ax, 0x10; out dx, ax; cli; hlt.
# isa-debug-exit reports (0x10 << 1) | 1 as the process exit code.
BOOT_CODE = bytes.fromhex("ba f4 00 b8 10 00 ef fa f4")
EXPECTED_EXIT = 33
BOOT_IMAGE = (BOOT_CODE.ljust(510, b"\x00") + b"\x55\xaa").ljust(1440 * 1024, b"\x00")


def kvm_device_status():
    device = Path("/dev/kvm")
    try:
        if not stat.S_ISCHR(device.stat().st_mode):
            return "not a character device"
        fd = os.open(device, os.O_RDWR)
    except OSError as error:
        return error.strerror
    os.close(fd)
    return "opened read/write"


def measure(qemu, accelerator, directory):
    command = [
        qemu, "-machine", "pc", "-accel", accelerator, "-cpu", "qemu64",
        "-smp", "1", "-m", "128", "-display", "none", "-monitor", "none",
        "-serial", "none", "-nic", "none", "-no-reboot", "-boot", "a",
        "-drive", "file=boot.img,format=raw,if=floppy,readonly=on",
        "-device", "isa-debug-exit,iobase=0xf4,iosize=4",
    ]
    elapsed_times = []
    for sample in range(1, SAMPLES + 1):
        start = time.monotonic()
        try:
            result = subprocess.run(
                command, cwd=directory, capture_output=True, text=True,
                timeout=TIMEOUT_SECONDS, check=False,
            )
        except subprocess.TimeoutExpired:
            print(f"{accelerator} sample {sample}: timeout ({TIMEOUT_SECONDS} s)")
            return False
        elapsed = time.monotonic() - start
        if result.returncode != EXPECTED_EXIT:
            print(f"{accelerator} sample {sample}: exit {result.returncode} ({elapsed:.3f} s)")
            print(result.stderr.strip())
            return False
        elapsed_times.append(elapsed)
        print(f"{accelerator} sample {sample}: {elapsed:.3f} s")
    print(f"{accelerator} median ({SAMPLES} samples): {statistics.median(elapsed_times):.3f} s")
    return True


def main():
    qemu = "qemu-system-x86_64"
    print(f"Host: {platform.system()} {platform.release()} {platform.machine()}")
    version = subprocess.check_output([qemu, "--version"], text=True).splitlines()[0]
    print(version)
    print(f"Boot image SHA-256: {hashlib.sha256(BOOT_IMAGE).hexdigest()}")
    print(f"Settings: pc/qemu64, 1 vCPU, 128 MiB, BIOS defaults, no network, {TIMEOUT_SECONDS}s timeout")

    with tempfile.TemporaryDirectory(prefix="nagi-qemu-probe-") as directory:
        (Path(directory) / "boot.img").write_bytes(BOOT_IMAGE)
        kvm_status = kvm_device_status()
        print(f"/dev/kvm: {kvm_status}")
        kvm_boot_failed = False
        if kvm_status == "opened read/write":
            kvm_boot_failed = not measure(qemu, "kvm", directory)
            print(f"KVM boot: {'failed' if kvm_boot_failed else 'available'}")
        else:
            print("KVM boot: unavailable")
        # Measure TCG on both hosts even if KVM works, for a comparable baseline.
        tcg_usable = measure(qemu, "tcg", directory)
        print(f"TCG boot: {'available' if tcg_usable else 'unavailable'}")
    return int(kvm_boot_failed or not tcg_usable)


if __name__ == "__main__":
    raise SystemExit(main())
