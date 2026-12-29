"""Readback for the two-directory Files deletion fixture on stopped dev Data."""

import argparse
from dataclasses import dataclass
from hashlib import sha256
import json
from pathlib import Path
import re
import stat
import sys

from main_image_data import DataError, read_data_tree, read_files_volume_id


@dataclass(frozen=True)
class TrashedDirectory:
    index_row: str
    storage_name: str
    body_sha256: bytes


@dataclass(frozen=True)
class FilesTrashReadback:
    volume_id: bytes
    reservation: bytes
    root_names: frozenset[str]
    entries: dict[str, TrashedDirectory]


def _directory(parent: Path, name: str) -> Path:
    path = parent / name
    if not stat.S_ISDIR(path.lstat().st_mode):
        raise DataError("expected a Files fixture directory")
    return path


def _read(parent: Path, name: str, limit: int) -> bytes:
    path = parent / name
    if not stat.S_ISREG(path.lstat().st_mode):
        raise DataError("expected a regular Files fixture file")
    with path.open("rb") as stream:
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise DataError("Files fixture file exceeds readback limit")
    return data


def _read_fixture(tree: Path, volume_id: bytes) -> FilesTrashReadback:
    profiles = _directory(tree, "profile-files-v1")
    names = [path.name for path in profiles.iterdir()]
    if len(names) != 1 or not re.fullmatch(r"profile_[A-Za-z0-9_-]{1,128}", names[0]):
        raise DataError("expected exactly one Files fixture profile")
    profile = _directory(profiles, names[0])
    reservation = _read(profile, "files-root.v2", 512)
    fields = reservation.decode("ascii").splitlines()
    if (len(fields) != 6 or fields[0] != "NAGI-FILES-PROFILE-2"
            or fields[2] != profile.name or not re.fullmatch(r"[0-9a-f]{16}", fields[1])
            or not re.fullmatch(r"[A-Za-z0-9_.:-]{1,128}", fields[3])
            or not re.fullmatch(r"[0-9a-f]{16}", fields[4])
            or not re.fullmatch(r"[0-9a-f]{64}", fields[5])):
        raise DataError("invalid Files root reservation in fixture")

    root = _directory(profile, "root")
    internal = _directory(root, ".nagi-files")
    trash = _directory(internal, "trash")
    entries: dict[str, TrashedDirectory] = {}
    storage_names: set[str] = set()
    for line in _read(internal, "trash-index-v1", 4096).decode("ascii").splitlines():
        fields = line.split("\t")
        if (len(fields) != 6 or not re.fullmatch(r"[0-9a-f]{32}", fields[0])
                or not re.fullmatch(r"-?[0-9]+", fields[1]) or fields[2:4] != ["d", "-"]):
            raise DataError("invalid Files trash index row")
        original = bytes.fromhex(fields[4]).decode("ascii")
        storage_name = bytes.fromhex(fields[5]).decode("ascii")
        if (not re.fullmatch(r"[A-Za-z0-9_-]+", original)
                or not re.fullmatch(r"[0-9]+-[0-9]+", storage_name)
                or len(storage_name) > 48
                or original in entries or storage_name in storage_names):
            raise DataError("unexpected Files trash fixture entry")
        folder = _directory(trash, storage_name)
        witness = _read(_directory(folder, "nested"), "proof.txt", 4096)
        entries[original] = TrashedDirectory(line, storage_name, sha256(witness).digest())
        storage_names.add(storage_name)

    if {path.name for path in trash.iterdir()} != storage_names:
        raise DataError("Files trash index and stored directories differ")
    root_names = frozenset(path.name for path in root.iterdir())
    return FilesTrashReadback(volume_id, reservation, root_names, entries)


def read_files_trash(image: Path) -> FilesTrashReadback:
    """Read only an extraction from an fsck-checked copy of a stopped image."""
    volume_id = b""

    def validate_image(copy: Path) -> None:
        nonlocal volume_id
        volume_id = read_files_volume_id(copy)

    try:
        with read_data_tree(image, validate_image=validate_image) as (tree, _, fixed):
            if fixed:
                raise DataError("Files trash comparison requires undamaged stopped Data")
            return _read_fixture(tree, volume_id)
    except (OSError, ValueError) as error:
        raise DataError("could not read the stopped Files trash fixture") from error


def compare_files_deletion(
    before: FilesTrashReadback,
    denied: FilesTrashReadback,
    deleted: FilesTrashReadback,
    target: str,
    sibling: str,
) -> dict[str, bool]:
    same_scope = all(
        row.volume_id == before.volume_id and row.reservation == before.reservation
        for row in (denied, deleted)
    )
    names = {target, sibling}
    expected = target != sibling and set(before.entries) == names
    starts_in_trash = expected and names.isdisjoint(before.root_names)
    return {
        "M23.02 denial preserves both fixture entries and bytes": (
            same_scope and starts_in_trash and names.isdisjoint(denied.root_names)
            and denied.entries == before.entries
        ),
        "M23.01 confirmation removes only the selected trash entry": (
            same_scope and starts_in_trash and names.isdisjoint(deleted.root_names)
            and deleted.entries == {sibling: before.entries[sibling]}
        ),
    }

def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Compare three independently captured, stopped Files development images."
    )
    parser.add_argument("before", type=Path)
    parser.add_argument("denied", type=Path)
    parser.add_argument("deleted", type=Path)
    parser.add_argument("--target", required=True)
    parser.add_argument("--sibling", required=True)
    args = parser.parse_args(argv)
    try:
        images = [args.before, args.denied, args.deleted]
        identities = {(info.st_dev, info.st_ino) for info in (image.stat() for image in images)}
        if len(identities) != len(images):
            raise DataError("Files deletion needs three distinct captures")
        before, denied, deleted = [read_files_trash(image) for image in images]
        checks = compare_files_deletion(before, denied, deleted, args.target, args.sibling)
    except (DataError, OSError):
        # Test receipts carry only a bounded error, never paths or owner values.
        print("Could not verify the stopped Files development captures.", file=sys.stderr)
        return 2
    print(json.dumps(checks, sort_keys=True))
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    raise SystemExit(main())
