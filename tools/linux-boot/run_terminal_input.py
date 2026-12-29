#!/usr/bin/env python3
"""Check Terminal on the optional pinned development bundle."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import tempfile
import time
from pathlib import Path

from main_image_evidence import evidence, require_boot_media, system_app_packages
from run_main_image_flow import DESKTOP_READY, DISPLAY_READY, Flow, FlowError, Guest
from run_main_image_scenarios import desktop_ascii_glyphs, files_ascii_glyphs
from task24_rfb_automatic import l9_surface_pixels

INK = bytes((230, 230, 230))
PAPER = bytes((22, 24, 29))
ERROR_INK = bytes((255, 138, 128))
DESKTOP_TITLE = "Minagi"  # desktop.brand.title in both supported locales.
DESKTOP_COLORS = (
    (bytes((25, 37, 43)), bytes((232, 239, 239))),  # Light TextPrimary, SurfaceSunken.
    (bytes((237, 243, 246)), bytes((11, 17, 26))),  # Dark TextPrimary, SurfaceSunken.
)
TERMINAL_TILE = (264, 139)  # Centre of the release Desktop Terminal tile.
ITEM = "terminal-witness"
PHASES = ("initial_boot", "same_data_reboot")
ROUTES = ("keyboard", "pointer")
LOCALES = ("en", "ja")


def terminal_row(frame: bytes, font: dict, text: str, *, exact: bool = False) -> bool:
    pixel = l9_surface_pixels(frame)
    content_width = len(text) * 7
    inner_width = 320 - 2 * 4
    if pixel is None or content_width > inner_width:
        return False
    # The live prompt can have input after it. Fixed command output must have
    # only background pixels after the expected text.
    scan_width = inner_width if exact else content_width
    padding = PAPER * (scan_width - content_width)
    rows = [
        b"".join(INK if font[ch][row] & (1 << (6 - x)) else PAPER
                     for ch in text for x in range(7)) + padding
        for row in range(9)
    ]
    return any(
        all(b"".join(pixel(4 + x, top + row) for x in range(scan_width)) == expected
            for row, expected in enumerate(rows))
        for top in range(4, 192, 12)
    )


def desktop_header(frame: bytes, font: dict) -> tuple[bytes, bytes] | None:
    # desktop_chrome draws the brand at (8, 6) in 7-pixel cells, using the
    # Desktop font's 6x7 glyphs and one blank column between characters.
    pixel = l9_surface_pixels(frame)
    if pixel is None:
        return None
    palette = next((colors for colors in DESKTOP_COLORS if colors[1] == pixel(7, 6)), None)
    if palette is None:
        return None
    ink, paper = palette
    for index, char in enumerate(DESKTOP_TITLE):
        for row, bits in enumerate(font[char]):
            for column in range(7):
                marked = column < 6 and bits & (1 << (5 - column))
                if pixel(8 + index * 7 + column, 6 + row) != (ink if marked else paper):
                    return None
    return palette


def desktop_returned(frame: bytes, expected: tuple[bytes, bytes],
                     desktop_font: dict, terminal_font: dict) -> bool:
    return desktop_header(frame, desktop_font) == expected and not terminal_row(
        frame, terminal_font, "nsh>",
    )


def durable_item_visible(frame: bytes, font: dict) -> bool:
    if not terminal_row(frame, font, f"  {ITEM}/", exact=True):
        return False
    pixel = l9_surface_pixels(frame)
    return not any(pixel(x, y) == ERROR_INK for y in range(4, 194) for x in range(4, 315))


def wait_for_frame(guest: Guest, predicate, failure: str):
    until = time.monotonic() + 20
    while time.monotonic() < until:
        observed = predicate(guest.ppm_frame())
        if observed:
            return observed
        time.sleep(0.25)
    raise FlowError(failure)


def command(guest: Guest, text: str) -> None:
    guest.type(text)
    guest.keys("ret")


def require_same_data_file(path: Path, original: os.stat_result) -> None:
    try:
        current = path.lstat()
    except FileNotFoundError as error:
        raise FlowError("the original Terminal Data copy is missing") from error
    if not os.path.samestat(original, current):
        raise FlowError("the original Terminal Data copy was replaced")


def exercise(bundle: Path, scratch: Path, identity: dict, locale: str, route: str) -> dict:
    flow = Flow(bundle, scratch, locale)
    data = scratch / "data.raw"
    shutil.copyfile(bundle / "data-template.raw", data)
    media = {}
    command_output_frames = {}
    font = files_ascii_glyphs()
    desktop_font = desktop_ascii_glyphs()
    with data.open("rb") as original:
        if hashlib.file_digest(original, "sha256").hexdigest() != identity["artifacts"]["data-template.raw"]:
            raise FlowError("Terminal Data copy differs from the pinned template")
        original_stat = os.fstat(original.fileno())
        for boot, phase in enumerate(PHASES, start=1):
            require_same_data_file(data, original_stat)
            guest = Guest(bundle, scratch, boot)
            try:
                media[phase] = guest.boot_media(bundle)
                if boot == 1:
                    flow.register_and_unlock(guest)
                else:
                    guest.wait_for(DISPLAY_READY, 120)
                    flow.unlock(guest, "after reboot with the same Data")
                guest.wait_for(DESKTOP_READY, 120)
                desktop = wait_for_frame(guest, lambda frame: desktop_header(frame, desktop_font),
                                         "Desktop header was not drawn")
                if route == "pointer":
                    guest.move_pointer(*TERMINAL_TILE)
                    guest.click_pointer()
                else:
                    guest.keys("tab", "tab", "tab", "tab", "ret")
                wait_for_frame(guest, lambda frame: terminal_row(frame, font, "nsh>"),
                               "Terminal did not open")
                witness = "terminal-ready" if boot == 1 else "terminal-reopened"
                command(guest, f"echo {witness}")
                echo_frame = wait_for_frame(
                    guest,
                    lambda frame: frame if terminal_row(frame, font, f"  {witness}", exact=True) else None,
                    f"Terminal did not show the command result during {phase}",
                )
                command_output_frames[phase] = {
                    "output": witness,
                    "sha256": hashlib.sha256(echo_frame).hexdigest(),
                }
                if boot == 1:
                    command(guest, f"mkdir {ITEM}")
                command(guest, "ls")
                wait_for_frame(guest, lambda frame: durable_item_visible(frame, font),
                               "Terminal did not list the synced directory without an error")
                command(guest, "exit")
                wait_for_frame(guest, lambda frame: desktop_returned(frame, desktop, desktop_font, font),
                               "Terminal did not return to the Desktop")
            except BaseException:
                guest.stop()
                raise
            else:
                # Normal stop follows the synced directory and Desktop witnesses.
                guest.stop()
            require_same_data_file(data, original_stat)
    require_boot_media(media)
    return {
        "boot_media": media,
        "input_and_reopen": True,
        "command_output_frames": command_output_frames,
    }


def run(bundle: Path, source: str) -> dict:
    identity = evidence(bundle, source)
    if json.loads((bundle / "build.json").read_text()).get("terminal_input") is not True:
        raise FlowError("the pinned bundle does not enable Terminal input verification")
    if "terminal.xapp" not in system_app_packages(bundle):
        raise FlowError("the pinned System image does not contain Terminal")
    observations = {}
    for locale in LOCALES:
        observations[locale] = {}
        for route in ROUTES:
            with tempfile.TemporaryDirectory(prefix="terminal-guest-") as work:
                observations[locale][route] = exercise(bundle, Path(work), identity, locale, route)
    return {"scope": "development_terminal_input", **identity,
            "passed": True, "release_accepted": False, "observations": observations}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("receipt", type=Path)
    parser.add_argument("--source", required=True)
    args = parser.parse_args()
    result = run(args.bundle.resolve(), args.source)
    args.receipt.parent.mkdir(parents=True, exist_ok=True)
    args.receipt.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
