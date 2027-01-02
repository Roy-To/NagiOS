#!/usr/bin/env python3
"""Cut power before the first package index is published, then verify recovery."""

import argparse
import hashlib
import json
import shutil
import tempfile
from pathlib import Path

from main_image_data import DataError
from main_image_evidence import PACKAGE_LOGIN_WITNESS, evidence
from notification_snapshot_receipt import pin_notification_data
from package_inventory_observation import (
    read_installed_inventory,
    require_inventory_readback,
    require_unpublished_bootstrap_index,
)
from run_main_image_flow import DISPLAY_READY, Flow, Guest


PAUSE = "NAGI_DEV_PACKAGE_BOOTSTRAP staged_before_publish"


def require_login_package_witness(lines: list[str], inventory: dict) -> None:
    login = inventory["org.nagi.login"]
    expected = " ".join((
        PACKAGE_LOGIN_WITNESS, str(login["generation"]),
        login["signed_package_sha256"], login["executable_sha256"],
    ))
    observed = [line.strip() for line in lines if line.strip().startswith(PACKAGE_LOGIN_WITNESS)]
    if observed != [expected]:
        raise DataError("live Login package differs from the verified System inventory")


def run(bundle: Path, scratch: Path, source: str, public_key: Path, inventory_tool: Path) -> dict:
    identity = evidence(bundle, source)
    build = json.loads((bundle / "build.json").read_text())
    if build.get("package_bootstrap_interrupt") is not True:
        raise DataError("the pinned bundle does not contain the package bootstrap interruption fixture")
    require_login_witness = build.get("package_login_witness") is True
    data_path = scratch / "data.raw"
    system = bundle / "system.raw"
    shutil.copyfile(bundle / "data-template.raw", data_path)
    with data_path.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != identity["artifacts"]["data-template.raw"]:
            raise DataError("package bootstrap Data copy differs from the verified template")

    flow = Flow(bundle, scratch, "en")
    media, inventory = {}, {}
    with pin_notification_data(data_path) as data:
        guest = Guest(bundle, scratch, 1)
        try:
            media["interrupted_boot"] = guest.boot_media(bundle)
            guest.wait_for(PAUSE, 120)
            interrupted = guest.lines()
            if sum(line.strip() == PAUSE for line in interrupted) != 1:
                raise DataError("expected a single unpublished package-index witness")
            if any(line.strip().startswith(PACKAGE_LOGIN_WITNESS) for line in interrupted):
                raise DataError("Login ran before the first package index was published")
            guest.process.kill()
            guest.process.wait(timeout=20)
        finally:
            guest.stop()
        data.verify()
        require_unpublished_bootstrap_index(data_path)

        for boot, label in ((2, "initial_boot"), (3, "same_data_reboot")):
            data.verify()
            guest = Guest(bundle, scratch, boot)
            try:
                media[label] = guest.boot_media(bundle)
                if boot == 2:
                    flow.register_and_unlock(guest)
                else:
                    guest.wait_for(DISPLAY_READY, 120)
                    flow.unlock(guest, "after recovered package store reboot")
                if any(PAUSE in line for line in guest.lines()):
                    raise DataError("the package store paused again instead of booting normally")
            finally:
                guest.stop()
            data.verify()
            inventory[label] = read_installed_inventory(
                data_path, system, public_key, inventory_tool, guest.lines(),
                require_bootstrap_recovery=True,
            )
            if require_login_witness:
                require_login_package_witness(guest.lines(), inventory[label])
        require_inventory_readback(inventory, include_home=False)
    result = {
        **identity,
        "scope": "development_package_bootstrap_interrupt",
        "passed": True,
        "release_accepted": False,
        "boot_media": media,
        "index_staged_before_cut": True,
        "package_bootstrap_recovered": True,
        "same_data_inventory_preserved": True,
    }
    if require_login_witness:
        result["login_used_system_package"] = True
    return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("result", type=Path, help="new path for the redacted JSON receipt")
    parser.add_argument("--source", required=True)
    parser.add_argument("--package-inventory", nargs=2, type=Path, required=True,
                        metavar=("PUBLIC_KEY", "RECEIPT_TOOL"))
    args = parser.parse_args()
    public_key, inventory_tool = (path.resolve() for path in args.package_inventory)
    with tempfile.TemporaryDirectory(prefix="nagi-package-interrupt-") as directory:
        result = run(args.bundle.resolve(), Path(directory), args.source, public_key, inventory_tool)
    with args.result.open("x", encoding="utf-8") as stream:
        json.dump(result, stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    main()
