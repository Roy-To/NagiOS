"""Verify installed package evidence from a stopped development guest's Data copy."""

import hashlib
import json
import re
import subprocess

from main_image_data import DataError, read_data_tree

BASE_APPS = ("login", "notes", "files", "settings", "calendar")
RECEIPT_FIELDS = {
    "identifier", "version", "generation", "signed_package_bytes",
    "signed_package_sha256", "executable_bytes", "executable_sha256",
    "trusted_public_key_sha256",
}
DIGEST = re.compile("[0-9a-f]{64}")


def package_receipt(stdout, identifier, package, public_key_digest):
    fields = dict(line.split("=", 1) for line in stdout.splitlines())
    if set(fields) != RECEIPT_FIELDS or len(stdout.splitlines()) != len(RECEIPT_FIELDS):
        raise ValueError("unexpected installed package receipt fields")
    observed_identifier = json.loads(fields["identifier"])
    version = json.loads(fields["version"])
    generation = int(fields["generation"])
    executable_size = int(fields["executable_bytes"])
    package_digest = hashlib.sha256(package).hexdigest()
    if (
        observed_identifier != identifier or not isinstance(version, str) or not version
        or generation < 1 or not 0 < executable_size < len(package)
        or int(fields["signed_package_bytes"]) != len(package)
        or fields["signed_package_sha256"] != package_digest
        or not DIGEST.fullmatch(fields["executable_sha256"])
        or fields["trusted_public_key_sha256"] != public_key_digest
    ):
        raise ValueError("installed package receipt differs from the fixed System package")
    return {
        "version": version, "generation": generation,
        "signed_package_sha256": package_digest,
        "executable_sha256": fields["executable_sha256"],
    }


def read_installed_inventory(data, system, public_key, receipt_tool, *, include_home=False):
    """Use the normal signed-store reader on extracted Data, for fixed built-ins."""
    with public_key.open("rb") as stream:
        key = stream.read(33)
    if len(key) != 32:
        raise DataError("expected the current development run's raw public key")
    key_digest = hashlib.sha256(key).hexdigest()
    inventory = {}
    with read_data_tree(data) as (tree, _, _):
        store = tree / "package-store"
        if store.is_symlink() or not store.is_dir():
            raise DataError("the development Data package store is absent")
        for app in (*BASE_APPS, "home") if include_home else BASE_APPS:
            identifier = f"org.nagi.{app}"
            package = subprocess.run(
                ["debugfs", "-R", f"cat /{app}.xapp", str(system)],
                check=True, capture_output=True, timeout=20,
            ).stdout
            if not package:
                raise DataError(f"the fixed System package is absent: {identifier}")
            receipt = subprocess.run(
                [str(receipt_tool), str(store), str(store.stat().st_uid), str(public_key), identifier],
                check=True, capture_output=True, text=True, encoding="utf-8", timeout=20,
            ).stdout
            inventory[identifier] = package_receipt(receipt, identifier, package, key_digest)
    return inventory
