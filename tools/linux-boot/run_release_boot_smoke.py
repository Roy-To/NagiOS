#!/usr/bin/env python3
"""Boot a public Minagi x86-64 release on a fresh Data copy and capture setup."""

import argparse
import shutil
import subprocess
import time
from pathlib import Path

from run_qemu_child import qmp_command

REGISTRATION_READY = "NAGI_LINUX_OWNER_REGISTRATION_WAITING_FOR_INPUT"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path, help="verified release asset directory")
    parser.add_argument("output", type=Path, help="new run directory")
    args = parser.parse_args()

    bundle = args.bundle.resolve()
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    shutil.copyfile(bundle / "data-template.raw", output / "data.raw")
    serial = output / "serial.log"
    socket = output / "qmp.sock"
    argv = [
        "qemu-system-x86_64", "-machine", "q35", "-accel", "tcg,thread=multi",
        "-cpu", "max", "-smp", "4", "-m", "8192",
        "-kernel", str(bundle / "kernel.bzImage"),
        "-initrd", str(bundle / "initramfs.cpio"),
        "-append", "console=ttyS0 rdinit=/init",
        "-drive", f"if=none,file={bundle / 'system.raw'},format=raw,readonly=on,id=systemdisk",
        "-device", "virtio-blk-pci,drive=systemdisk",
        "-drive", "if=none,file=data.raw,format=raw,id=datadisk",
        "-device", "virtio-blk-pci,drive=datadisk",
        "-vga", "none", "-device", "VGA,xres=640,yres=480,edid=on",
        "-display", "none", "-nic", "none", "-serial", "file:serial.log",
        "-monitor", "none", "-no-reboot", "-qmp", "unix:qmp.sock,server=on,wait=off",
    ]

    with (output / "qemu.log").open("wb") as log:
        start = time.monotonic()
        guest = subprocess.Popen(
            argv, cwd=output, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT
        )
        try:
            while time.monotonic() - start < 90:
                if guest.poll() is not None:
                    raise RuntimeError(f"QEMU exited before setup: {guest.returncode}")
                if serial.exists():
                    lines = serial.read_text(errors="replace").splitlines()
                    if REGISTRATION_READY in lines:
                        elapsed = time.monotonic() - start
                        qmp_command(
                            socket, "screendump", timeout=5,
                            arguments={"filename": "first-owner.png", "format": "png"},
                        )
                        print(f"TCG boot to first-owner registration: {elapsed:.3f} s")
                        return
                    if any("Kernel panic - not syncing:" in line for line in lines):
                        raise RuntimeError("Guest kernel panicked before setup")
                time.sleep(0.1)
            raise TimeoutError("Guest did not reach first-owner registration within 90 s")
        finally:
            if guest.poll() is None:
                guest.terminate()
                try:
                    guest.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    guest.kill()
                    guest.wait()


if __name__ == "__main__":
    main()
