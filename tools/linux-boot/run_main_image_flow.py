#!/usr/bin/env python3
"""Drive a main-branch Minagi bundle through the everyday user flow in QEMU.

Register "demo" -> Unlock -> Notes, Calendar, Files and Settings one at a time
-> sign out -> reboot with the same Data -> Unlock -> reopen each saved item.
Each stage is kept as a PNG. An item counts as kept when its reopened screen
differs from the app's screen before any input (so the item is visible) and is
identical before sign-out and after the reboot.

The password is random for every run, kept only in memory, typed through QMP
and never written to a log, screen or file (the form masks it). This is a
scheduled check of main, not 0.2 release acceptance.
"""

from __future__ import annotations

import argparse
import os
import hashlib
import json
import secrets
import shutil
import socket
import string
import subprocess
from tempfile import TemporaryDirectory
import time
from functools import partial
from pathlib import Path
from typing import Callable
from uuid import UUID

from home_focus_frames import HOME_CANVAS, has_focus_setting, has_home_title
from main_image_evidence import (
    IDENTITY_LIFECYCLE_BOOTS, INPUT_ACCEPTANCE_APPS, evidence, identity_lifecycle,
    input_acceptance_preflight, require_app_input_steps, require_boot_media, require_guest_check,
    require_profile_settings,
)
from main_image_data import DataError, SettingsReadback, read_data, read_ext4_uuid, read_profile_settings
from notification_snapshot_receipt import (
    PinnedNotificationData, read_focus_paint, redact_focus_paint, require_focus_notices,
)
from package_inventory_observation import (
    read_installed_inventory, require_inventory_readback, seed_bootstrap_residue,
)
from run_qemu_child import QmpConnection, qmp_command
from task24_rfb_automatic import is_unlock_screen, l9_surface_pixels

REGISTRATION_READY = "NAGI_LINUX_OWNER_REGISTRATION_WAITING_FOR_INPUT"
DESKTOP_READY = "nagi-init: release Desktop initial frame committed"
DISPLAY_READY = "NAGI_LINUX_DISPLAY_VT_MODE phase=acquire"
FAILURE_MARKERS = ("Kernel panic - not syncing:", "nagi-init: startup failed")
# Release Desktop tile centers, in the guest's 320 × 200 logical surface.
DESKTOP_TILES = {"notes": (160, 59), "calendar": (56, 59), "files": (160, 139),
                 "settings": (264, 59), "home": (56, 139)}
# Close controls in the Calendar and Files bottom rows at 320 × 200.
POINTER_CLOSE = {"calendar": (274, 190), "files": (290, 190)}
DESKTOP_SIGN_OUT = (281, 10)  # Center of the release Desktop Sign out button.
NOTES_POINTER_CLOSE = {"en": (225, 55), "ja": (195, 55)}
HOME_FOOTER_BORDER = bytes((207, 219, 220))  # Home uses the light UI palette.
# Desktop may reserve 24 pixels below the Home child for notifications.
HOME_SURFACE_HEIGHTS = (200, 176)
APP_INPUT_CAPTURES = {
    "calendar": ("calendar-empty", "calendar-saved", "calendar-closed"),
    "files": ("files", "files-created", "files-closed"),
    "home": ("home", "home-search", "home-closed"),
    "notes": ("notes-empty", "notes-saved", "notes-closed"),
    "settings": ("settings", "settings-dark", "settings-closed"),
}


class FlowError(RuntimeError):
    pass


# Fictional content, also used for screenshots that introduce Minagi.
# Notes and Calendar take capital letters and signs since #1107 and #1108.
NOTE_TITLE = "Weekly plan 2027"
NOTE_BODY = "Review tasks, then book a room."
EVENT_TITLE = "Project review: Q1"
FOLDER = "trip-ideas"
# US layout, as the guest's shared key map assumes.
QCODES = {" ": "spc", "-": "minus", ".": "dot", ",": "comma", "/": "slash",
          "'": "apostrophe", ";": "semicolon", ":": "shift+semicolon", "!": "shift+1",
          "?": "shift+slash", "(": "shift+9", ")": "shift+0"}


def is_desktop_sign_out_frame(frame: bytes) -> bool:
    pixel = l9_surface_pixels(frame)
    if pixel is None:
        return False
    # Sample Canvas, SurfaceSunken and Accent from Desktop chrome. The two
    # Accent pixels sit clear of the localized Sign out and Notes labels.
    palettes = (
        (bytes((243, 247, 247)), bytes((232, 239, 239)), bytes((8, 119, 110))),
        (bytes((17, 25, 36)), bytes((11, 17, 26)), bytes((48, 157, 145))),
    )
    return any(
        pixel(0, 195) == pixel(319, 195) == canvas
        and pixel(7, 6) == top_bar
        and pixel(312, 9) == pixel(197, 32) == accent
        for canvas, top_bar, accent in palettes
    )


def is_signed_out_unlock_frame(frame: bytes) -> bool:
    if not is_unlock_screen(frame):
        return False
    pixel = l9_surface_pixels(frame)
    # After the account name, Unlock has one focused 200×16 password field.
    # Check its border and the blank row below it to distinguish registration.
    focus = bytes((0, 116, 108))
    return (
        pixel(60, 77) == pixel(259, 77) == pixel(60, 92) == focus
        and pixel(100, 93) == bytes((255, 255, 255))
    )


def qcode(char: str) -> str:
    if char in QCODES:
        return QCODES[char]
    if char.isascii() and char.isupper():
        return "shift+" + char.lower()
    if char.isascii() and char.isalnum():
        return char
    raise FlowError(f"no key for {char!r}")


def qemu_argv(bundle: Path) -> list[str]:
    return [
        "qemu-system-x86_64", "-machine", "q35", "-accel", "tcg,thread=multi",
        "-cpu", "max", "-smp", "4", "-m", "8192",
        "-kernel", str(bundle / "kernel.bzImage"), "-initrd", str(bundle / "initramfs.cpio"),
        "-append", "console=ttyS0 rdinit=/init",
        "-drive", f"if=none,file={bundle / 'system.raw'},format=raw,readonly=on,id=systemdisk",
        "-device", "virtio-blk-pci,drive=systemdisk",
        "-drive", "if=none,file=data.raw,format=raw,id=datadisk",
        "-device", "virtio-blk-pci,drive=datadisk",
        "-vga", "none", "-device", "VGA,xres=640,yres=480,edid=on",
        "-display", "none", "-nic", "none", "-serial", "file:serial.log",
        "-monitor", "none", "-no-reboot", "-qmp", "unix:qmp.sock,server=on,wait=off",
    ]


def query_block_devices(socket_path: Path, timeout: float = 15) -> object:
    """Read the attached disks of a development guest using the existing QMP transport."""
    deadline = time.monotonic() + timeout
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("QMP boot media connection deadline exceeded")
            connection.settimeout(remaining)
            try:
                connection.connect(str(socket_path))
                break
            except (FileNotFoundError, ConnectionRefusedError):
                time.sleep(min(remaining, 0.05))

        stream = QmpConnection(connection)
        greeting = json.loads(stream.readline(deadline))
        if not isinstance(greeting, dict) or "QMP" not in greeting:
            raise FlowError("QMP boot media greeting missing")
        for command in ("qmp_capabilities", "query-block"):
            stream.write_json({"execute": command}, deadline)
            while True:
                response = json.loads(stream.readline(deadline))
                if not isinstance(response, dict):
                    raise FlowError("invalid QMP boot media response")
                if "event" in response:
                    continue
                if "error" in response or "return" not in response:
                    raise FlowError(f"QMP boot media command failed: {command}")
                break
        return response["return"]


class Guest:
    """One QEMU boot with keyboard and relative pointer input."""

    def __init__(self, bundle: Path, run: Path, boot: int, *,
                 before_key: Callable[[], None] | None = None) -> None:
        self.run, self.boot = run, boot
        self.before_key = before_key
        self.serial = run / "serial.log"
        self.serial.unlink(missing_ok=True)
        self.socket = run / "qmp.sock"
        self._qmp_directory = None
        argv = self.launch_argv(bundle)
        try:
            # BSD sockaddr_un allows at most 103 path bytes plus the terminator.
            if len(os.fsencode(self.socket.absolute())) >= 104:
                self._qmp_directory = TemporaryDirectory(prefix="nagi-dev-qmp-", dir="/tmp")
                self.socket = Path(self._qmp_directory.name) / "qmp.sock"
                argv[argv.index("-qmp") + 1] = f"unix:{self.socket},server=on,wait=off"
            else:
                self.socket.unlink(missing_ok=True)
            with (run / f"qemu-boot{boot}.log").open("wb") as log:
                self.process = subprocess.Popen(argv, cwd=run, stdin=subprocess.DEVNULL,
                                                stdout=log, stderr=subprocess.STDOUT)
        except BaseException:
            if self._qmp_directory is not None:
                self._qmp_directory.cleanup()
            raise
        self.last = b""

    def launch_argv(self, bundle: Path) -> list[str]:
        return qemu_argv(bundle)

    def boot_media(self, bundle: Path, *, model: Path | None = None) -> list[str]:
        """Check the fixed System, copied Data, and optional read-only model."""
        expected = {
            "systemdisk": (bundle / "system.raw", True),
            "datadisk": (self.run / "data.raw", False),
        }
        if model is not None:
            expected["modeldisk"] = (model, True)
        devices = query_block_devices(self.socket)
        if not isinstance(devices, list):
            raise FlowError("QMP boot media response is not a device list")
        observed = set()
        for device in devices:
            if not isinstance(device, dict):
                raise FlowError("invalid QMP boot media entry")
            if "inserted" not in device:
                continue  # An empty tray does not supply storage.
            name, qdev, inserted = device.get("device"), device.get("qdev"), device["inserted"]
            if (not isinstance(name, str) or name not in expected or name in observed
                    or not isinstance(qdev, str) or not qdev or not isinstance(inserted, dict)):
                raise FlowError("unexpected or duplicate boot media")
            path, readonly = expected[name]
            filename = inserted.get("file")
            if (not isinstance(filename, str) or not filename
                    or (self.run / filename).resolve() != path.resolve()
                    or inserted.get("ro") is not readonly
                    or inserted.get("drv") != "raw"
                    or inserted.get("backing_file_depth") != 0):
                raise FlowError(f"boot media differ from the fixed {name} image")
            observed.add(name)
        if observed != set(expected):
            raise FlowError("missing fixed boot media")
        return [name.removesuffix("disk") for name in expected]

    def lines(self) -> list[str]:
        if not self.serial.exists():
            return []
        return self.serial.read_text(errors="replace").splitlines()

    def wait_for(self, marker: str, timeout: float) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise FlowError(f"QEMU exited while waiting for {marker!r}")
            lines = self.lines()
            if any(marker in line for line in lines):
                return
            for failure in FAILURE_MARKERS:
                if any(failure in line for line in lines):
                    raise FlowError(f"guest reported {failure!r} while waiting for {marker!r}")
            time.sleep(0.2)
        raise FlowError(f"timed out after {timeout:.0f} s waiting for {marker!r}")

    def keys(self, *names: str) -> None:
        for name in names:
            keys = [{"type": "qcode", "data": part} for part in name.split("+")]
            if self.before_key is not None:
                self.before_key()
            qmp_command(self.socket, "send-key", 5, arguments={"keys": keys, "hold-time": 60})
            time.sleep(0.15)

    def type(self, text: str) -> None:
        self.keys(*(qcode(char) for char in text))

    def move_pointer(self, x: int, y: int) -> None:
        """Move to logical guest coordinates using relative device reports."""
        if not 0 <= x < 320 or not 0 <= y < 200:
            raise FlowError("pointer target is outside the Desktop surface")
        # The guest clamps at the top and left edges. Re-anchor there so an
        # app returning with a different cursor position cannot offset a click.
        for dx, dy in ((-320, -200), (x, y)):
            while dx or dy:
                step_x = max(-100, min(100, dx))
                step_y = max(-100, min(100, dy))
                events = [
                    {"type": "rel", "data": {"axis": axis, "value": value}}
                    for axis, value in (("x", step_x), ("y", step_y)) if value
                ]
                qmp_command(self.socket, "input-send-event", 5, arguments={"events": events})
                time.sleep(0.15)
                dx -= step_x
                dy -= step_y

    def click_pointer(self) -> None:
        for down in (True, False):
            event = {"type": "btn", "data": {"button": "left", "down": down}}
            qmp_command(self.socket, "input-send-event", 5, arguments={"events": [event]})
            time.sleep(0.15)

    def screen(self, path: Path) -> bytes:
        image_format = "ppm" if path.suffix == ".ppm" else "png"
        qmp_command(self.socket, "screendump", 10,
                    arguments={"filename": str(path), "format": image_format})
        return path.read_bytes()

    def home_footer(self) -> tuple[int, int]:
        return home_footer_point(self.ppm_frame())

    def ppm_frame(self) -> bytes:
        path = self.run / "input-frame.ppm"
        try:
            qmp_command(self.socket, "screendump", 10,
                        arguments={"filename": str(path), "format": "ppm"})
            return path.read_bytes()
        finally:
            path.unlink(missing_ok=True)

    def wait_for_home_notification(self, locale: str, timeout: float = 20.0) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if has_home_notification(self.ppm_frame(), locale):
                return
            time.sleep(0.25)
        raise FlowError("Home did not display both localized notification lines")

    def wait_for_dark_settings(self, timeout: float = 20.0) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if is_dark_settings_frame(self.ppm_frame()):
                return
            time.sleep(0.25)
        raise FlowError("Settings did not display the selected Dark appearance")

    def settle(self, path: Path, timeout: float = 20.0, *, require_stable: bool = False,
               accept_unchanged: bool = False,
               expected_frame: Callable[[bytes], bool] | None = None) -> bytes:
        """Save the screen once it has changed from the last one and holds still.

        Three dumps half a second apart must match. A screen that never changes
        is returned after the timeout unless the caller requires a stable capture.
        An expected frame must be recognized and stable before the same deadline.
        """
        require_stable = require_stable or expected_frame is not None
        deadline = time.monotonic() + timeout
        previous = self.screen(path)
        same = 0
        while time.monotonic() < deadline:
            time.sleep(0.5)
            current = self.screen(path)
            if require_stable and time.monotonic() >= deadline:
                break
            same = same + 1 if current == previous else 0
            if (same >= 2 and (accept_unchanged or current != self.last)
                    and (expected_frame is None or expected_frame(current))):
                self.last = current
                return current
            previous = current
        if require_stable:
            raise FlowError("screen did not settle before the capture deadline")
        self.last = previous
        return previous

    def pause(self) -> None:
        """Let the guest finish the last key before the next one."""
        self.settle(self.run / "pending.png", timeout=10.0)

    def stop(self) -> bool:
        """Archive serial and report whether QMP quit was acknowledged and exited cleanly."""
        clean = False
        if self.process.poll() is None:
            try:
                qmp_command(self.socket, "quit", 5)
                clean = self.process.wait(timeout=20) == 0
            except (OSError, RuntimeError, TimeoutError, subprocess.TimeoutExpired):
                self.process.kill()
                self.process.wait()
        try:
            shutil.copyfile(self.serial, self.run / f"serial-boot{self.boot}.log")
        finally:
            if self._qmp_directory is not None:
                self._qmp_directory.cleanup()
        return clean


# Reference glyph pixels rendered by the Desktop Painter at 320 × 200.
# Within each row, the least significant bit is the leftmost pixel (x=4).
HOME_NOTIFICATION_ROWS = {
    "en": (
        (  # Identity service
            0x20000000000008202000080e,
            0x1c380003a38f0022080021a38804,
            0x22443000644080223c30f2644b04,
            0x3e04209027c7002208202227cc84,
            0x20420502048003c082022204884,
            0x2244206024480020482122244884,
            0x1c3870602387801c3070c2238f0e,
            0x0,
            0x0,
        ),
        (  # The identity service is ready.
            0x200000000002000000200000000000082020000804000009f,
            0x11203871d00780001c380003a38f0022080021a388000038084,
            0x112c40883000430022443000644080223c30f2644b060044684,
            0x113278f8100382003e04209027c7002208202227cc84007c984,
            0x1e22440810040200020420502048003c0820222048840004884,
            0x3102264881004020022442060244800204821222448840044884,
            0x30e3c58701003c7001c3870602387801c3070c2238f0e0038884,
            0x0,
            0x0,
        ),
    ),
    "ja": (
        (  # 本人確認サービス
            0x0,
            0x10,
            0xc4000447d9ff04010,
            0x1f044000642fd7a040fe,
            0x18074000fe3d8f206038,
            0x800c3f8443f85e0a038,
            0xc00400064198fb0a054,
            0x12004000202f8fa111ff,
            0x2187c000306f85631810,
        ),
        (  # 本人確認サービスの準備ができました。
            0x0,
            0x80000000000000000000010,
            0x801010140c0621fc3f010000c4000447d9ff04010,
            0x3e0107c1f07e320523fc7c1f044000642fd7a040fe,
            0x4c01010380d02f9fb3f09218074000fe3d8f206038,
            0xa40107c1f058291fb3f8920800c3f8443f85e0a038,
            0x40101018008091fa3e88a0c00400064198fb0a054,
            0x18142107c01018099fa7fc8e12004000202f8fa111ff,
            0x14f21b0d4030700e9f6040642187c000306f85631810,
        ),
    ),
}
HOME_NOTIFICATION_BACKGROUND = bytes((28, 36, 46))
HOME_NOTIFICATION_INK = ((178, bytes((241, 244, 248))), (189, bytes((211, 221, 232))))


def home_notification_strip_visible(pixel) -> bool:
    return pixel is not None and all(pixel(319, y) == HOME_NOTIFICATION_BACKGROUND for y in range(176, 200))


def has_home_notification(frame: bytes, locale: str) -> bool:
    pixel = l9_surface_pixels(frame)
    if not home_notification_strip_visible(pixel):
        return False
    for (top, ink), expected_rows in zip(HOME_NOTIFICATION_INK, HOME_NOTIFICATION_ROWS[locale]):
        actual_rows = tuple(
            sum(1 << (x - 4) for x in range(4, 316) if pixel(x, y) == ink)
            for y in range(top, top + len(expected_rows))
        )
        if actual_rows != expected_rows:
            return False
    return True


def home_footer_point(frame: bytes) -> tuple[int, int]:
    """Locate the complete Home or Search footer button on the guest surface."""
    pixel = l9_surface_pixels(frame)
    targets = []
    if pixel is not None:
        for height in HOME_SURFACE_HEIGHTS:
            first = None
            # The final footer button starts 16px from the child bottom. Both
            # horizontal borders must match at the same candidate height.
            for x in range(321):
                border = x < 320 and pixel(x, height - 16) == pixel(x, height - 4) == HOME_FOOTER_BORDER
                if border and first is None:
                    first = x
                elif not border and first is not None:
                    if x - first >= 12:
                        targets.append(((first + x) // 2, height - 10))
                    first = None
    if len(targets) != 1:
        raise FlowError("expected exactly one complete Home or Search footer button")
    return targets[0]


def home_focus_frame(frame: bytes, locale: str, *, focus_enabled: bool) -> bool:
    """Require positive Home identity for both the suppressed and visible notice."""
    if not has_home_title(frame, locale):
        return False
    try:
        _, footer_y = home_footer_point(frame)
    except FlowError:
        return False
    if focus_enabled:
        # A full-height Home frame paints its canvas around and below the
        # footer. A residual or clipped overlay must not count as suppression.
        pixel = l9_surface_pixels(frame)
        overlay_colors = {HOME_NOTIFICATION_BACKGROUND, *(ink for _, ink in HOME_NOTIFICATION_INK)}
        return footer_y == 190 and (
            all(pixel(x, 199) == HOME_CANVAS for x in range(320))
            and all(pixel(319, y) == HOME_CANVAS for y in range(176, 200))
            and all(pixel(x, y) not in overlay_colors for y in range(176, 200) for x in range(320))
        )
    return footer_y == 166 and has_home_notification(frame, locale)


def selected_search_result_point(frame: bytes) -> tuple[int, int]:
    pixel = l9_surface_pixels(frame)
    if pixel is None:
        raise FlowError("could not read the Search surface")
    # A selected result has a complete 304×25 focus frame. The field and
    # category focus frames are shorter, even when they use the same color.
    ink = bytes((0, 116, 108))
    rows = [
        top for top in range(42, 176)
        if all(pixel(x, top) == ink and pixel(x, top + 24) == ink for x in range(8, 312))
        and all(pixel(8, y) == ink and pixel(311, y) == ink for y in range(top + 1, top + 24))
    ]
    if len(rows) != 1:
        raise FlowError("expected exactly one selected Search result")
    return 160, rows[0] + 12


def is_dark_settings_frame(frame: bytes) -> bool:
    pixel = l9_surface_pixels(frame)
    # The Settings renderer uses the dark canvas, sunken header, and selection
    # fill on the Dark row. Moving focus changes only the row outline.
    return pixel is not None and (
        pixel(4, 100) == bytes((17, 25, 36))
        and pixel(315, 4) == bytes((11, 17, 26))
        and pixel(10, 88) == bytes((37, 83, 76))
    )


def saved_text(data: Path, *, expected_identity: os.stat_result | None = None) -> dict[str, bool]:
    """Check the Data image itself for the text typed during the run."""
    view = read_data(data, expected_identity=expected_identity)
    note = view.note(NOTE_TITLE)
    return {
        "notes": note is not None and note.body == NOTE_BODY and not note.deleted,
        "calendar": view.event(EVENT_TITLE),
        "files": FOLDER in view.files,
    }


def item_kept(after_reboot: bytes, before_sign_out: bytes, before_input: bytes) -> bool:
    """The item is visible (unlike the app before any input) and survived the reboot.

    Without the first condition, input lost before saving would leave two
    identical empty screens and still pass.
    """
    return after_reboot == before_sign_out and before_sign_out != before_input


def settings_data_binding(filesystem_uuid: bytes) -> bytes:
    # The development image builder uses release-profile PID 1, which binds
    # the owner to the verified UUID independently of the device serial.
    filesystem_id = str(UUID(bytes=filesystem_uuid)).encode("ascii")
    digest = hashlib.sha256(b"nagi-notes-app-root-selected-release-data-v1\0")
    digest.update(len(filesystem_id).to_bytes(8, "little"))
    digest.update(filesystem_id)
    return digest.hexdigest().encode("ascii")


def profile_settings_receipt(
    saved: SettingsReadback, reopened: SettingsReadback, locale: str,
) -> dict:
    if reopened.owner_binding != saved.owner_binding:
        raise FlowError("the Settings owner binding changed across reboot")
    if reopened.choices != saved.choices:
        raise FlowError("the same Data did not retain its Settings across reboot")
    choices = saved.choices
    if choices.notification_focus:
        raise FlowError("Profile Settings expected Notification Focus to remain off")
    report = {
        "language": choices.language, "notifications": choices.notifications,
        "model": choices.model, "theme": choices.theme, "revision": choices.revision,
        "same_data_reboot": True,
    }
    require_profile_settings(report, locale, paired=False)
    return report


def app_input_observations(steps: list[dict]) -> dict:
    frames = {step["screen"].split("-", 1)[1].removesuffix(".png"): (index, step["sha256"])
              for index, step in enumerate(steps)}
    observations = {}
    for app, (opening, action, closing) in APP_INPUT_CAPTURES.items():
        opened = frames.get(opening)
        acted = frames.get(action)
        returned = frames.get(closing)
        action_seen = bool(opened and acted and opened[0] < acted[0] and opened[1] != acted[1])
        return_seen = bool(action_seen and returned and acted[0] < returned[0]
                           and returned[1] not in (opened[1], acted[1]))
        observations[app] = {"opened": opened is not None, "acted": action_seen,
                             "returned": return_seen}
    return observations


def next_app(guest: Guest, *, before_input: Callable[[], None] | None = None) -> None:
    """Move the Desktop focus to the next app and open it.

    The focus change is a screen of its own; wait for it so that the next
    screenshot waits for the app rather than stopping at the moved focus.
    """
    if before_input is not None:
        before_input()
    guest.keys("tab")
    guest.pause()
    if before_input is not None:
        before_input()
    guest.keys("ret")


def scrub_secret(directory: Path, secret: str) -> list[str]:
    """Delete every file under directory that contains secret; return their names."""
    leaked = sorted(path for path in directory.rglob("*")
                    if path.is_file() and secret.encode() in path.read_bytes())
    for path in leaked:
        path.unlink()
    return [str(path.relative_to(directory)) for path in leaked]


class Flow:
    def __init__(self, bundle: Path, output: Path, locale: str, *,
                 pointer_launch: bool = False, include_home: bool = False,
                 source: str | None = None,
                 inventory_inputs: tuple[Path, Path] | None = None,
                 bootstrap_recovery: bool = False, profile_settings: bool = False,
                 home_notification_display: bool = False,
                 home_focus_cycle: bool = False,
                 home_registry_open: bool = False) -> None:
        if home_notification_display and not (include_home and profile_settings):
            raise ValueError("Home notification evidence requires Home and Profile Settings")
        if home_focus_cycle and not home_notification_display:
            raise ValueError("Home focus cycle requires Home notification display evidence")
        if home_registry_open and (not include_home or profile_settings):
            raise ValueError("Home registry launch requires the standard five-app flow")
        self.bundle, self.output, self.locale = bundle, output, locale
        self.source = source
        self.inventory_inputs = inventory_inputs
        self.bootstrap_recovery = bootstrap_recovery
        self.profile_settings = profile_settings
        self.home_notification_display = home_notification_display
        self.home_focus_cycle = home_focus_cycle
        self.focus_notice: str | None = None
        self.home_registry_open = home_registry_open
        self.pointer_launch = pointer_launch
        self.include_home = include_home
        self.home_search_observed = False
        self.home_close_input = None
        self.password = "".join(secrets.choice(string.ascii_lowercase + string.digits)
                                for _ in range(20))
        self.steps: list[dict] = []
        self.reopened: dict[str, bytes] = {}
        self.opened: dict[str, bytes] = {}

    def shot(self, guest: Guest, name: str, step: str, *, require_stable: bool = False,
             expected_ppm: Callable[[bytes], bool] | None = None) -> bytes:
        suffix = "ppm" if expected_ppm is not None else "png"
        filename = f"{len(self.steps) + 1:02d}-{name}.{suffix}"
        if expected_ppm is not None:
            pending = guest.run / "evidence-frame.ppm"
            try:
                image = guest.settle(pending, require_stable=True, expected_frame=expected_ppm)
                (self.output / filename).write_bytes(image)
            finally:
                pending.unlink(missing_ok=True)
        else:
            image = guest.settle(self.output / filename, require_stable=require_stable)
        self.steps.append({"step": step, "screen": filename,
                           "sha256": hashlib.sha256(image).hexdigest()})
        return image

    def click_after_stable_frame(self, guest: Guest, point: tuple[int, int]) -> None:
        guest.move_pointer(*point)
        guest.settle(guest.run / "pending.png", require_stable=True, accept_unchanged=True)
        guest.click_pointer()

    def open_app(self, guest: Guest, app: str, *, advance: bool = False) -> None:
        if not self.pointer_launch:
            if advance:
                next_app(guest)
            else:
                guest.keys("ret")
            return

        # Focus the tile before recording the Desktop baseline. Then a focus
        # redraw alone cannot count as an application frame after the click.
        if advance:
            guest.keys("tab")
            guest.pause()
        self.click_after_stable_frame(guest, DESKTOP_TILES[app])

    def opened_app(self, guest: Guest, app: str, name: str, step: str, *,
                   advance: bool = False, require_stable: bool = False) -> bytes:
        observe_notification = app == "home" and self.home_notification_display
        witness_offset = guest.serial.stat().st_size if observe_notification and self.home_focus_cycle else None
        self.open_app(guest, app, advance=advance)
        if observe_notification:
            guest.wait_for_home_notification(self.locale)
        stable = require_stable or self.pointer_launch or self.include_home
        image = self.shot(guest, name, step, require_stable=stable)
        if observe_notification:
            try:
                if self.home_focus_cycle:
                    expected = partial(home_focus_frame, locale=self.locale, focus_enabled=False)
                else:
                    expected = partial(has_home_notification, locale=self.locale)
                self.shot(guest, "home-notification", "Localized Home notification displayed",
                          expected_ppm=expected)
                if witness_offset is not None:
                    self.focus_notice = read_focus_paint(guest.serial, witness_offset)
                    if self.focus_notice is None:
                        raise FlowError("missing initial committed Home Focus notice")
            finally:
                # The ordinary PNG remains the baseline for the Home/Search round trip.
                guest.last = image
        return image

    def register_and_unlock(self, guest: Guest) -> None:
        guest.wait_for(REGISTRATION_READY, 120)
        self.shot(guest, "language", "language selection")
        if self.locale == "ja":
            guest.keys("down")
        guest.keys("ret")
        self.shot(guest, "create-account", "create account form")
        guest.type("demo")
        guest.keys("tab")
        guest.type(self.password)
        guest.keys("tab")
        guest.type(self.password)
        self.shot(guest, "create-account-filled", "account form filled (password masked)")
        guest.keys("ret")
        guest.pause()
        self.unlock(guest, "after registration")

    def first_boot(self, guest: Guest) -> None:
        self.register_and_unlock(guest)
        self.shot(guest, "desktop", "desktop after first sign-in")

        self.opened["notes"] = self.opened_app(guest, "notes", "notes-empty", "Notes opened")
        self.exercise_notes(guest)
        self.reopen(guest, "notes")

        self.opened["calendar"] = self.opened_app(
            guest, "calendar", "calendar-empty", "Calendar opened", advance=True,
        )
        self.exercise_calendar(guest)
        self.reopen(guest, "calendar")

        self.opened["files"] = self.opened_app(guest, "files", "files", "Files opened", advance=True)
        self.exercise_files(guest)
        self.reopen(guest, "files")

        self.opened_app(guest, "settings", "settings", "Settings opened", advance=True)
        self.exercise_settings(guest)
        if self.include_home:
            self.exercise_home(guest)
        if self.home_focus_cycle:
            self.exercise_home_focus_cycle(guest)
        self.sign_out(guest)

    def sign_out(self, guest: Guest) -> None:
        if self.pointer_launch:
            guest.move_pointer(*DESKTOP_SIGN_OUT)
            self.shot(guest, "sign-out-pointer-ready", "Desktop before pointer sign-out",
                      expected_ppm=is_desktop_sign_out_frame)
            guest.click_pointer()
            self.shot(guest, "unlock-after-sign-out", "Unlock after pointer sign-out",
                      expected_ppm=is_signed_out_unlock_frame)
            return

        guest.keys("tab")
        self.shot(guest, "sign-out-focused", "Sign out focused")
        guest.keys("ret")
        self.shot(guest, "unlock-after-sign-out", "Unlock after sign-out")

    def exercise_home(self, guest: Guest) -> None:
        before = self.opened_app(guest, "home", "home", "Home opened", advance=True,
                                 require_stable=True)
        search_button = guest.home_footer()
        if self.pointer_launch:
            self.click_after_stable_frame(guest, search_button)
        else:
            guest.keys("tab")
        self.shot(guest, "home-search", "Search opened from Home", require_stable=True)
        close_button = guest.home_footer()
        if self.pointer_launch:
            self.click_after_stable_frame(guest, close_button)
        else:
            guest.keys("esc")
        returned = self.shot(guest, "home-from-search", "Returned to Home", require_stable=True)
        if returned != before:
            raise FlowError("return from Search did not restore the opening Home frame")
        # Home currently closes with Escape even when Search was used by pointer.
        guest.keys("esc")
        self.shot(guest, "home-closed", "Home closed with Escape", require_stable=True)
        if self.home_notification_display and home_notification_strip_visible(
            l9_surface_pixels(guest.ppm_frame())
        ):
            raise FlowError("the Home notification stayed visible after closing Home")
        self.home_close_input = "escape"
        self.home_search_observed = True

    def exercise_home_focus_cycle(self, guest: Guest) -> None:
        """Reopen Home after each authorized Focus toggle in the same login."""
        if self.focus_notice is None:
            raise FlowError("Home Focus cycle requires the initial committed notice")
        for enabled in (True, False):
            phase = "on" if enabled else "off"
            if not self.pointer_launch:
                # In the standard five-app image Settings immediately precedes Home.
                guest.keys("up")
            self.open_app(guest, "settings")
            guest.wait_for_dark_settings()
            self.open_profile_settings(guest, from_dark_row=False)
            self.shot(guest, f"focus-settings-before-{phase}", "Read previous Focus setting",
                      expected_ppm=lambda frame: has_focus_setting(frame, self.locale, not enabled))
            if self.pointer_launch:
                self.click_after_stable_frame(guest, (12, 66))
            else:
                guest.keys("down", "down", "ret")
            self.shot(guest, f"focus-settings-{phase}", f"Focus setting is {phase}",
                      expected_ppm=lambda frame: has_focus_setting(frame, self.locale, enabled))
            if self.pointer_launch:
                self.click_after_stable_frame(guest, (12, 86))
            else:
                guest.keys("down", "ret")
            self.shot(guest, f"focus-settings-back-{phase}", "Returned to Settings",
                      expected_ppm=is_dark_settings_frame)
            guest.keys("esc")
            guest.pause()
            witness_offset = guest.serial.stat().st_size
            self.open_app(guest, "home", advance=True)
            capture = "suppressed" if enabled else "restored"
            self.shot(guest, f"focus-home-{capture}", f"Home notice {capture}",
                      expected_ppm=partial(home_focus_frame, locale=self.locale, focus_enabled=enabled))
            # Compare PNG to PNG for the close transition.
            guest.settle(guest.run / "pending.png", require_stable=True, accept_unchanged=True)
            guest.keys("esc")
            self.shot(guest, f"focus-home-closed-{phase}", "Closed Home", require_stable=True)
            expected = None if enabled else self.focus_notice
            if read_focus_paint(guest.serial, witness_offset) != expected:
                raise FlowError(f"committed Home Focus notice differs during {phase}")

    def exercise_notes(self, guest: Guest) -> None:
        if self.pointer_launch:
            # New and both Save buttons occupy the first slot. The compact
            # body editor draws its controls at the top of the surface.
            self.click_after_stable_frame(guest, (40, 55))
            self.shot(guest, "notes-title-form", "Notes title form opened", require_stable=True)
            guest.type(NOTE_TITLE)
            self.shot(guest, "notes-title", "Notes title typed", require_stable=True)
            self.click_after_stable_frame(guest, (40, 55))
            self.shot(guest, "notes-title-saved", "Notes title saved", require_stable=True)
            self.click_after_stable_frame(guest, (105, 55))
            self.shot(guest, "notes-body-form", "Notes body form opened", require_stable=True)
            guest.type(NOTE_BODY)
            self.shot(guest, "notes-body", "Notes body typed", require_stable=True)
            self.click_after_stable_frame(guest, (40, 6))
            self.shot(guest, "notes-saved", "note saved", require_stable=True)
            return

        guest.keys("ret")
        guest.type(NOTE_TITLE)
        self.shot(guest, "notes-title", "Notes title typed")
        guest.keys("ret")
        guest.pause()
        guest.keys("tab")
        guest.pause()
        guest.type(NOTE_BODY)
        guest.keys("ret")
        self.shot(guest, "notes-saved", "note saved", require_stable=self.include_home)

    def exercise_calendar(self, guest: Guest) -> None:
        if self.pointer_launch:
            # Calendar reserves the bottom 20 pixels of its 320 × 200 frame
            # for four slots. New is the third; Save and Close use the fourth.
            self.click_after_stable_frame(guest, (198, 190))
            self.shot(guest, "calendar-editor", "Calendar editor opened by pointer", require_stable=True)
        else:
            guest.keys("n")
            guest.pause()
        guest.type(EVENT_TITLE)
        self.shot(guest, "calendar-new", "Calendar event typed", require_stable=self.pointer_launch)
        if self.pointer_launch:
            self.click_after_stable_frame(guest, (274, 190))
        else:
            guest.keys("ret")
        self.shot(guest, "calendar-saved", "event saved",
                  require_stable=self.pointer_launch or self.include_home)
        if self.pointer_launch:
            # Save shows the event detail. Back (first slot) returns to Agenda.
            self.click_after_stable_frame(guest, (46, 190))
            self.shot(guest, "calendar-agenda", "Calendar returned to Agenda", require_stable=True)
        else:
            guest.keys("esc")
            guest.pause()

    def exercise_files(self, guest: Guest) -> None:
        if self.pointer_launch:
            # The normal bottom row has seven slots, with New in the fifth.
            self.click_after_stable_frame(guest, (202, 190))
            self.shot(guest, "files-folder-form", "Files new folder opened by pointer", require_stable=True)
        else:
            guest.keys("n")
            guest.pause()
        guest.type(FOLDER)
        if self.pointer_launch:
            self.shot(guest, "files-folder-name", "Files folder name typed", require_stable=True)
            # The name form has two slots; Apply occupies the right slot.
            self.click_after_stable_frame(guest, (235, 190))
        else:
            guest.keys("ret")
        self.shot(guest, "files-created", "Files item created",
                  require_stable=self.pointer_launch or self.include_home)

    def exercise_settings(self, guest: Guest) -> None:
        if self.pointer_launch:
            # Product Settings rows have a top of 24 and a 20-pixel pitch.
            self.click_after_stable_frame(guest, (12, 86))  # Dark, row 3
            if self.include_home:
                guest.wait_for_dark_settings()
            self.shot(guest, "settings-dark", "Settings after Dark pointer press", require_stable=True)
            if self.profile_settings:
                self.exercise_profile_settings(guest)
            self.click_after_stable_frame(guest, (12, 146))  # Close, row 6
            self.shot(guest, "settings-closed", "Settings closed by pointer", require_stable=True)
            return

        guest.keys("down", "down", "down", "ret")
        if self.include_home:
            guest.wait_for_dark_settings()
        self.shot(guest, "settings-dark", "Dark theme chosen",
                  require_stable=self.include_home)
        if self.profile_settings:
            self.exercise_profile_settings(guest)
            if self.include_home:
                # Restore a PNG baseline for the keyboard Close comparison.
                guest.settle(guest.run / "pending.png", require_stable=True, accept_unchanged=True)
        guest.keys("esc")
        if self.include_home:
            self.shot(guest, "settings-closed", "Settings closed by keyboard", require_stable=True)
        else:
            guest.pause()

    def open_profile_settings(self, guest: Guest, *, from_dark_row: bool) -> None:
        if self.pointer_launch:
            self.click_after_stable_frame(guest, (12, 166))
        else:
            # From Dark, go forward to Profile; from initial focus, wrap back.
            steps = ("down",) * 4 if from_dark_row else ("up",)
            guest.keys(*steps, "ret")

    def exercise_profile_settings(self, guest: Guest) -> None:
        self.open_profile_settings(guest, from_dark_row=True)
        self.shot(guest, "settings-profile", "Profile Settings opened", require_stable=True)
        if self.pointer_launch:
            self.click_after_stable_frame(guest, (12, 26))
        else:
            guest.keys("ret")
        self.shot(guest, "settings-notifications", "Notifications toggled", require_stable=True)
        if self.pointer_launch:
            self.click_after_stable_frame(guest, (12, 46))
        else:
            guest.keys("down", "ret")
        self.shot(guest, "settings-model", "Model preference advanced", require_stable=True)
        # Back follows the Notification Focus row. Leave Focus unchanged.
        if self.pointer_launch:
            self.click_after_stable_frame(guest, (12, 86))
        else:
            guest.keys("down", "down", "ret")
        self.shot(guest, "settings-profile-return", "Returned from Profile Settings",
                  expected_ppm=is_dark_settings_frame)

    def close_to_desktop(self, guest: Guest, app: str) -> None:
        close_point = None
        if self.pointer_launch:
            close_point = NOTES_POINTER_CLOSE[self.locale] if app == "notes" else POINTER_CLOSE.get(app)
        if close_point is None:
            guest.keys("esc")
        else:
            self.click_after_stable_frame(guest, close_point)
        self.shot(guest, f"{app}-closed", f"{app} closed",
                  require_stable=close_point is not None or self.include_home)

    def reopen(self, guest: Guest, app: str) -> None:
        self.close_to_desktop(guest, app)
        self.reopened[app] = self.opened_app(
            guest, app, f"{app}-reopened", f"{app} reopened before sign-out",
        )
        guest.keys("esc")
        guest.pause()

    def unlock(self, guest: Guest, when: str) -> None:
        self.shot(guest, "unlock", f"Unlock {when}")
        guest.type(self.password)
        guest.keys("ret")
        guest.wait_for(DESKTOP_READY, 120)

    def notes_reference_frame(self, guest: Guest) -> bytes:
        if self.pointer_launch:
            # Put the pointer at the same position for the two Notes captures.
            guest.move_pointer(319, 199)
        return guest.settle(guest.run / "pending.png", require_stable=True, accept_unchanged=True)

    def open_notes_from_registry(self, guest: Guest, notes_reference: bytes) -> None:
        self.opened_app(guest, "home", "registry-home", "Home opened for registry search", advance=True)
        if self.pointer_launch:
            self.click_after_stable_frame(guest, guest.home_footer())
        else:
            guest.keys("tab")
        self.shot(guest, "registry-search", "Search opened from Home", require_stable=True)
        guest.type("notes")
        self.shot(guest, "registry-query", "Notes search submitted", require_stable=True)
        guest.keys("down")
        self.shot(guest, "registry-result", "Search result selected", require_stable=True)
        if self.pointer_launch:
            self.click_after_stable_frame(guest, selected_search_result_point(guest.ppm_frame()))
        else:
            guest.keys("ret")
        self.shot(guest, "registry-opened", "Opened the selected Search result", require_stable=True)
        if self.notes_reference_frame(guest) != notes_reference:
            raise FlowError("Search did not open the Notes screen observed from Desktop")

    def second_boot(self, guest: Guest) -> dict[str, bool]:
        guest.wait_for(DISPLAY_READY, 120)
        self.unlock(guest, "after reboot with the same Data")
        self.shot(guest, "desktop-after-reboot", "desktop after reboot")
        persisted = {}
        notes_reference = None
        for index, app in enumerate(("notes", "calendar", "files")):
            image = self.opened_app(
                guest, app, f"{app}-after-reboot", f"{app} reopened after reboot",
                advance=bool(index),
            )
            persisted[app] = item_kept(image, self.reopened[app], self.opened[app])
            if self.home_registry_open and app == "notes":
                notes_reference = self.notes_reference_frame(guest)
            guest.keys("esc")
            guest.pause()
        self.opened_app(guest, "settings", "settings-after-reboot",
                        "Settings after reboot", advance=True)
        if self.profile_settings:
            guest.wait_for_dark_settings()
            self.open_profile_settings(guest, from_dark_row=False)
            self.shot(guest, "settings-profile-after-reboot", "Profile Settings reopened after reboot",
                      require_stable=True)
        guest.keys("esc")
        if self.home_registry_open:
            if notes_reference is None or not persisted["notes"]:
                raise FlowError("missing a persisted Notes reference for the Search launch")
            guest.pause()
            self.open_notes_from_registry(guest, notes_reference)
        return persisted

    def run(self) -> dict:
        expected_source = self.source or os.environ.get("GITHUB_SHA") or subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=Path(__file__).resolve().parent,
            text=True).strip()
        run = self.output / "run"
        run.mkdir(mode=0o700, parents=True)
        boot_exit_codes = []
        result = {"scope": "development_guest", "passed": False,
                  "launch_input": "pointer" if self.pointer_launch else "keyboard",
                  "locale": self.locale, "steps": self.steps,
                  "boot_exit_codes": boot_exit_codes,
                  "note": "Scheduled check of main. Not 0.2 release acceptance."}
        data_handle = None
        boot_media = {}
        try:
            if self.include_home:
                preflight = input_acceptance_preflight(
                    self.bundle, expected_source, home_focus_cycle=self.home_focus_cycle,
                )
                identity = {key: preflight[key] for key in ("source", "artifacts")}
            else:
                identity = evidence(self.bundle, expected_source)
            result.update(identity)
            if self.home_notification_display:
                build = json.loads((self.bundle / "build.json").read_text())
                if build.get("home_notification_display") is not True:
                    raise FlowError("the pinned bundle does not enable Home notifications")
            data = run / "data.raw"
            shutil.copyfile(self.bundle / "data-template.raw", data)
            # Keep the original open so its inode cannot be recycled while
            # the guest and the stopped-image readers use its path. Read
            # without buffering so UUID checks see writes since the last boot.
            data_handle = data.open("rb", buffering=0)
            digest = hashlib.file_digest(data_handle, "sha256").hexdigest()
            if digest != identity["artifacts"]["data-template.raw"]:
                raise ValueError("initial Data copy differs from the verified template")
            focus_data = PinnedNotificationData(data, data_handle) if self.home_focus_cycle else None
            data_identity = os.fstat(data_handle.fileno())

            settings_uuid = read_ext4_uuid(data_handle, "Settings readback") if self.profile_settings else None
            owner_data_digest = settings_data_binding(settings_uuid) if settings_uuid is not None else None

            def verify_data() -> None:
                if focus_data is not None:
                    focus_data.verify()
                    return
                if not os.path.samestat(data_identity, data.lstat()):
                    raise DataError("the original Data copy was replaced")
                if settings_uuid is not None and read_ext4_uuid(data_handle, "Settings readback") != settings_uuid:
                    raise DataError("Settings Data filesystem UUID changed")

            if self.bootstrap_recovery:
                if self.inventory_inputs is None:
                    raise ValueError("bootstrap recovery requires package inventory readback")
                seed_bootstrap_residue(data)
            inventory = {}
            lifecycle = {}
            settings_readbacks = []
            for boot, (label, phase) in enumerate(
                zip(IDENTITY_LIFECYCLE_BOOTS, (self.first_boot, self.second_boot)), start=1
            ):
                verify_data()
                guest = Guest(self.bundle, run, boot)
                try:
                    if self.include_home:
                        label = "initial_boot" if boot == 1 else "same_data_reboot"
                        boot_media[label] = guest.boot_media(self.bundle)
                        verify_data()
                    outcome = phase(guest)
                except BaseException:
                    try:
                        guest.stop()
                    except (OSError, RuntimeError, TimeoutError) as cleanup_error:
                        result["cleanup_error"] = str(cleanup_error)
                    raise
                else:
                    guest.stop()
                finally:
                    exit_code = guest.process.returncode
                    if exit_code is not None:
                        boot_exit_codes.append(exit_code)
                if exit_code != 0:
                    raise FlowError(f"QEMU boot {boot} exited unsuccessfully")
                verify_data()
                if owner_data_digest is not None:
                    observed = read_profile_settings(data)
                    verify_data()
                    if observed.owner_binding[-1] != owner_data_digest:
                        raise DataError("Settings owner binding does not match the selected Data")
                    settings_readbacks.append(observed)
                if focus_data is not None and boot == 1:
                    if self.focus_notice is None:
                        raise FlowError("missing Home Focus notice after first boot")
                    settings_owner = settings_readbacks[0].owner_binding[1:4]
                    require_focus_notices(focus_data, {settings_owner: self.focus_notice})
                if self.inventory_inputs is not None:
                    public_key, tool = self.inventory_inputs
                    inventory[label] = read_installed_inventory(
                        data, self.bundle / "system.raw", public_key, tool, guest.lines(),
                        include_home=self.include_home,
                        require_bootstrap_recovery=self.bootstrap_recovery and boot == 1,
                    )
                serial = run / f"serial-boot{boot}.log"
                lifecycle[label] = (
                    identity_lifecycle(serial.read_bytes().decode(errors="replace"))
                    if serial.is_file() else None
                )
            result["identity_lifecycle"] = lifecycle
            if self.inventory_inputs is not None:
                require_inventory_readback(inventory, include_home=self.include_home)
                result["package_inventory"] = inventory
                if self.bootstrap_recovery:
                    result["package_bootstrap_recovered"] = True
            if self.include_home:
                result["boot_media"] = boot_media
                result["home_search_observed"] = self.home_search_observed
                result["home_close_input"] = self.home_close_input
                if not self.home_search_observed:
                    raise FlowError("Home and Search round trip was not observed")
                result["app_inputs"] = app_input_observations(self.steps)
                for app, steps in result["app_inputs"].items():
                    require_app_input_steps(app, result["launch_input"], steps)
            result["persisted"] = outcome
            result["saved_text"] = saved_text(run / "data.raw")
            result["criteria"] = {
                **{f"reopened_{name}": value for name, value in outcome.items()},
                **{f"stored_{name}": value for name, value in result["saved_text"].items()},
            }
            require_guest_check({**result, "passed": True}, identity)
            verify_data()
            if self.profile_settings:
                saved, reopened = settings_readbacks
                result["profile_settings"] = profile_settings_receipt(saved, reopened, self.locale)
            if self.home_notification_display:
                result["home_notification_display"] = True
            if self.home_focus_cycle:
                result["home_focus_cycle"] = True
            if self.home_registry_open:
                result["home_registry_open"] = True
            result["passed"] = True
        except (FlowError, DataError, OSError, RuntimeError, TimeoutError, ValueError, subprocess.SubprocessError) as error:
            result["passed"] = False
            result["error"] = str(error)
        finally:
            if data_handle is not None:
                data_handle.close()
            (run / "data.raw").unlink(missing_ok=True)
            (run / "pending.png").unlink(missing_ok=True)
            (run / "serial.log").unlink(missing_ok=True)
            (run / "qmp.sock").unlink(missing_ok=True)
            for name in ("serial-boot1.log", "serial-boot2.log"):
                serial = run / name
                if serial.exists():
                    (self.output / name).write_bytes(redact_focus_paint(serial.read_bytes()))
                    serial.unlink()
            leaked = scrub_secret(self.output, self.password)
            if leaked:
                result["passed"] = False
                result["error"] = "the test password appeared in: " + ", ".join(sorted(leaked))
            (self.output / "result.json").write_text(json.dumps(result, indent=2) + "\n")
        return result


def run_both_inputs(bundle: Path, output: Path, locale: str, *,
                    include_home: bool = False, source: str | None = None,
                    inventory_inputs: tuple[Path, Path] | None = None,
                    bootstrap_recovery: bool = False, profile_settings: bool = False,
                    home_notification_display: bool = False,
                    home_focus_cycle: bool = False,
                    home_registry_open: bool = False) -> dict:
    """Run each input route on a fresh copy of the same bundle's Data."""
    routes = {}
    media_by_route = {}
    identity = {}
    criteria = {app: {} for app in INPUT_ACCEPTANCE_APPS}
    home_close_inputs = {}
    inventories = {}
    lifecycle = {}
    settings_by_route = {}
    notification_by_route = {}
    focus_by_route = {}
    registry_by_route = {}
    for route in ("keyboard", "pointer"):
        route_dir = output / route
        route_dir.mkdir(mode=0o700)
        observed = Flow(bundle, route_dir, locale, pointer_launch=(route == "pointer"),
                        include_home=include_home, source=source, inventory_inputs=inventory_inputs,
                        bootstrap_recovery=bootstrap_recovery, profile_settings=profile_settings,
                        home_notification_display=home_notification_display,
                        home_focus_cycle=home_focus_cycle, home_registry_open=home_registry_open).run()
        if route == "keyboard":
            identity = {key: observed[key] for key in ("source", "artifacts") if key in observed}
        report = {"receipt": f"{route}/result.json", "passed": False}
        try:
            if observed.get("launch_input") != route or observed.get("locale") != locale:
                raise ValueError("guest input route or locale does not match")
            require_guest_check(observed, identity)
            if include_home:
                if observed.get("home_search_observed") is not True:
                    raise ValueError("missing Home and Search round trip")
                if observed.get("home_close_input") != "escape":
                    raise ValueError("missing Home close via Escape")
                app_inputs = observed.get("app_inputs")
                if not isinstance(app_inputs, dict) or set(app_inputs) != set(criteria):
                    raise ValueError("expected input evidence for all five applications")
                for app, steps in app_inputs.items():
                    require_app_input_steps(app, route, steps)
                    criteria[app][route] = steps
                require_boot_media(observed.get("boot_media"))
                media_by_route[route] = observed["boot_media"]
                home_close_inputs[route] = observed["home_close_input"]
            if inventory_inputs is not None:
                inventory = observed.get("package_inventory")
                require_inventory_readback(inventory, include_home=include_home)
                if bootstrap_recovery and observed.get("package_bootstrap_recovered") is not True:
                    raise ValueError("expected package bootstrap recovery on both input routes")
                inventories[route] = inventory
            if "identity_lifecycle" in observed:
                lifecycle[route] = observed["identity_lifecycle"]
            if profile_settings:
                readback = observed.get("profile_settings")
                require_profile_settings(readback, locale, paired=False)
                settings_by_route[route] = readback
            if home_notification_display:
                if observed.get("home_notification_display") is not True:
                    raise ValueError("missing Home notification display evidence")
                notification_by_route[route] = True
            if home_focus_cycle:
                if observed.get("home_focus_cycle") is not True:
                    raise ValueError("missing Home Focus cycle evidence")
                focus_by_route[route] = True
            if home_registry_open:
                if observed.get("home_registry_open") is not True:
                    raise ValueError("missing registered app launch evidence")
                registry_by_route[route] = True
            report["passed"] = True
        except ValueError as error:
            report["error"] = observed.get("error") or str(error)
        routes[route] = report
    paired = {
        **identity,
        "scope": "development_guest_input" if include_home else "development_guest_input_pair",
        "locale": locale,
        "passed": all(report["passed"] for report in routes.values()),
        "routes": routes,
        "home_included": include_home,
        "note": "Development input check. Home exits with Escape in both routes when included.",
    }
    if inventory_inputs is not None and paired["passed"]:
        paired["package_inventory"] = inventories
        if bootstrap_recovery:
            paired["package_bootstrap_recovered"] = True
    if set(lifecycle) == set(routes):
        paired["identity_lifecycle"] = lifecycle
    if profile_settings and paired["passed"]:
        paired["profile_settings"] = settings_by_route
    if home_notification_display and paired["passed"]:
        paired["home_notification_display"] = notification_by_route
    if home_focus_cycle and paired["passed"]:
        paired["home_focus_cycle"] = focus_by_route
    if home_registry_open and paired["passed"]:
        paired["home_registry_open"] = registry_by_route
    if include_home:
        paired["boot_media"] = media_by_route
        paired["criteria"] = criteria
        paired["home_close_inputs"] = home_close_inputs
    (output / "result.json").write_text(json.dumps(paired, indent=2) + "\n")
    return paired


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("bundle", type=Path)
    parser.add_argument("output", type=Path, help="new directory")
    parser.add_argument("--locale", choices=("en", "ja"), required=True)
    parser.add_argument("--source", help="expected bundle source commit for a pinned run")
    input_mode = parser.add_mutually_exclusive_group()
    input_mode.add_argument("--pointer-launch", action="store_true",
                            help="use the pointer for Desktop tiles and supported app controls")
    input_mode.add_argument("--both-inputs", action="store_true",
                            help="run keyboard and pointer flows on separate copies of Data")
    parser.add_argument("--include-home", action="store_true",
                        help="require the Home package and exercise Home and Search")
    parser.add_argument("--package-inventory", nargs=2, type=Path,
                        metavar=("PUBLIC_KEY", "RECEIPT_TOOL"),
                        help="verify the fixed built-in store after both guest boots")
    parser.add_argument("--package-bootstrap-recovery", action="store_true",
                        help="seed the fresh Data clone with an interrupted bootstrap fixture")
    parser.add_argument("--profile-settings", action="store_true",
                        help="exercise Profile Settings and verify the saved choices across reboot")
    parser.add_argument("--home-notification-display", action="store_true",
                        help="verify the localized Home notification after changing Profile Settings")
    parser.add_argument("--home-focus-cycle", action="store_true",
                        help="reopen Home with Focus on and then off in the same development login")
    parser.add_argument("--home-registry-open", action="store_true",
                        help="open registered Notes from Home Search after reboot")
    args = parser.parse_args()
    if args.home_registry_open and (not (args.include_home and args.both_inputs) or args.profile_settings):
        parser.error("--home-registry-open requires the standard Home keyboard/pointer pair")
    if args.home_focus_cycle and not args.home_notification_display:
        parser.error("--home-focus-cycle requires --home-notification-display")
    if args.home_notification_display and not (args.include_home and args.profile_settings and args.both_inputs):
        parser.error("--home-notification-display requires --include-home --profile-settings --both-inputs")
    if args.package_bootstrap_recovery and not args.package_inventory:
        parser.error("--package-bootstrap-recovery needs --package-inventory")
    inventory_inputs = tuple(path.resolve() for path in args.package_inventory) if args.package_inventory else None
    args.output.mkdir(mode=0o700)
    bundle, output = args.bundle.resolve(), args.output.resolve()
    if args.both_inputs:
        result = run_both_inputs(bundle, output, args.locale, include_home=args.include_home,
                                 source=args.source, inventory_inputs=inventory_inputs,
                                 bootstrap_recovery=args.package_bootstrap_recovery,
                                 profile_settings=args.profile_settings,
                                 home_notification_display=args.home_notification_display,
                                 home_focus_cycle=args.home_focus_cycle,
                                 home_registry_open=args.home_registry_open)
        print(json.dumps({key: result[key] for key in ("locale", "passed", "routes")}))
    else:
        result = Flow(bundle, output, args.locale, pointer_launch=args.pointer_launch,
                      include_home=args.include_home, source=args.source,
                      inventory_inputs=inventory_inputs,
                      bootstrap_recovery=args.package_bootstrap_recovery,
                      profile_settings=args.profile_settings).run()
        print(json.dumps({key: result.get(key) for key in ("locale", "passed", "persisted", "saved_text", "error")}))
    raise SystemExit(0 if result["passed"] else 1)


if __name__ == "__main__":
    main()
