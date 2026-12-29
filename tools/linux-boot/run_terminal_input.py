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
from run_main_image_scenarios import files_ascii_glyphs
from task24_rfb_automatic import l9_surface_pixels

INK = bytes((230, 230, 230))
PAPER = bytes((22, 24, 29))
TERMINAL_TILE = (264, 139)  # Centre of the release Desktop Terminal tile.
ITEM = "terminal-witness"
PHASES = ("initial_boot", "same_data_reboot")
ROUTES = ("keyboard", "pointer")
LOCALES = ("en", "ja")


def terminal_row(frame: bytes, font: dict, text: str) -> bool:
    pixel = l9_surface_pixels(frame)
    if pixel is None:
        return False
    rows = [
        b"".join(INK if font[ch][row] & (1 << (6 - x)) else PAPER
                     for ch in text for x in range(7))
        for row in range(9)
    ]
    return any(
        all(b"".join(pixel(4 + x, top + row) for x in range(len(text) * 7)) == expected
            for row, expected in enumerate(rows))
        for top in range(4, 192, 12)
    )


def wait_for_row(guest: Guest, font: dict, text: str, *, visible: bool = True) -> None:
    until = time.monotonic() + 20
    while time.monotonic() < until:
        if terminal_row(guest.ppm_frame(), font, text) == visible:
            return
        time.sleep(0.25)
    raise FlowError("Terminal did not show the expected screen transition")


def command(guest: Guest, text: str) -> None:
    guest.type(text)
    guest.keys("ret")


def exercise(bundle: Path, scratch: Path, identity: dict, locale: str, route: str) -> dict:
    flow = Flow(bundle, scratch, locale)
    data = scratch / "data.raw"
    shutil.copyfile(bundle / "data-template.raw", data)
    media = {}
    font = files_ascii_glyphs()
    with data.open("rb") as original:
        if hashlib.file_digest(original, "sha256").hexdigest() != identity["artifacts"]["data-template.raw"]:
            raise FlowError("Terminal Data copy differs from the pinned template")
        for boot, phase in enumerate(PHASES, start=1):
            if not os.path.samestat(os.fstat(original.fileno()), data.lstat()):
                raise FlowError("the original Terminal Data copy was replaced")
            guest = Guest(bundle, scratch, boot)
            try:
                media[phase] = guest.boot_media(bundle)
                if boot == 1:
                    flow.register_and_unlock(guest)
                else:
                    guest.wait_for(DISPLAY_READY, 120)
                    flow.unlock(guest, "after reboot with the same Data")
                guest.wait_for(DESKTOP_READY, 120)
                if route == "pointer":
                    guest.move_pointer(*TERMINAL_TILE)
                    guest.click_pointer()
                else:
                    guest.keys("tab", "tab", "tab", "tab", "ret")
                wait_for_row(guest, font, "nsh>")
                command(guest, "echo terminal-ready")
                wait_for_row(guest, font, "  terminal-ready")
                if boot == 1:
                    command(guest, f"mkdir {ITEM}")
                command(guest, "ls")
                wait_for_row(guest, font, f"  {ITEM}/")
                command(guest, "exit")
                wait_for_row(guest, font, "nsh>", visible=False)
            finally:
                guest.stop()
            if not os.path.samestat(os.fstat(original.fileno()), data.lstat()):
                raise FlowError("the original Terminal Data copy was replaced")
    require_boot_media(media)
    return {"boot_media": media, "input_and_reopen": True}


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
