"""Read a Notes logical ID on a stopped, single-profile development disk."""

from __future__ import annotations

import argparse
import re
import struct
from dataclasses import dataclass, field
from pathlib import Path

from main_image_data import DataError, SNAPSHOT_HEADER, SNAPSHOT_MAGIC, read_data_tree

MAGIC = b"NAGCTX01"
ROW = struct.Struct("<QQ")
MAX_ROWS = 32
LIMIT = SNAPSHOT_HEADER.size + len(MAGIC) + 8 + MAX_ROWS * ROW.size


def notes_app_id() -> int:
    """Mirror nagi_model::AppId::from_identifier for the fixed Notes package."""
    value = 0xCBF29CE484222325
    for byte in b"org.nagi.notes":
        value = ((value ^ byte) * 0x1000000001B3) & ((1 << 64) - 1)
    return value


@dataclass(frozen=True)
class LogicalNotesReadback:
    binding: tuple[bytes, ...] = field(repr=False)
    logical_id: int = field(repr=False)


def read_logical_notes(image: Path) -> LogicalNotesReadback:
    with read_data_tree(image) as (tree, _fsck_code, repairs):
        if repairs:
            raise DataError("logical-session readback requires undamaged Data")
        return logical_notes_from_tree(tree)


def logical_notes_from_tree(tree: Path) -> LogicalNotesReadback:
    root = tree / "profile-logical-sessions-v1"
    if root.is_symlink() or not root.is_dir():
        raise DataError("missing logical-session owner directory")
    profiles = tuple(root.iterdir())
    if len(profiles) != 1:
        raise DataError("expected one development logical-session profile")
    profile = profiles[0]
    marker = profile / "reservation.v1"
    objects = profile / "objects"
    if (any(path.is_symlink() for path in (profile, marker, objects))
            or not marker.is_file() or not objects.is_dir()):
        raise DataError("missing logical-session owner reservation")
    with marker.open("rb") as stream:
        raw_binding = stream.read(513)
    binding = tuple(raw_binding[:-1].split(b"\n"))
    if (len(raw_binding) > 512 or len(binding) != 5 or not raw_binding.endswith(b"\n")
            or binding[0] != b"NAGI-LOGICAL-SESSIONS-PROFILE-1"
            or binding[2] != profile.name.encode()
            or not re.fullmatch(rb"profile_[A-Za-z0-9_-]{1,128}", binding[2])
            or not re.fullmatch(rb"[A-Za-z0-9_:.\-]{1,128}", binding[3])
            or any(not re.fullmatch(rb"[0-9a-f]{16}", binding[index])
                   or int(binding[index], 16) == 0 for index in (1, 4))):
        raise DataError("invalid logical-session owner reservation")

    snapshot = objects / f"snapshot-{binding[4].decode('ascii')}"
    if snapshot.is_symlink() or not snapshot.is_file():
        raise DataError("reserved logical-session snapshot missing")
    with snapshot.open("rb") as stream:
        stored = stream.read(LIMIT + 1)
    if not SNAPSHOT_HEADER.size + len(MAGIC) + 8 < len(stored) <= LIMIT:
        raise DataError("invalid logical-session snapshot size")
    magic, revision, length = SNAPSHOT_HEADER.unpack_from(stored)
    if magic != SNAPSHOT_MAGIC or revision == 0 or length != len(stored) - SNAPSHOT_HEADER.size:
        raise DataError("invalid logical-session envelope")
    payload = stored[SNAPSHOT_HEADER.size:]
    if (not payload.startswith(MAGIC)
            or int.from_bytes(payload[8:16], "little") != int(binding[4], 16)):
        raise DataError("logical-session checkpoint belongs to a different reservation")
    records = payload[16:]
    if len(records) % ROW.size:
        raise DataError("invalid logical-session record width")
    wanted = notes_app_id()
    previous = 0
    logical_id = None
    for app, session in ROW.iter_unpack(records):
        if app <= previous or session == 0:
            raise DataError("invalid logical-session record")
        if app == wanted:
            logical_id = session
        previous = app
    if logical_id is None:
        raise DataError("Notes logical session was not stored")
    return LogicalNotesReadback(binding, logical_id)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Compare Notes logical identity on two stopped development Data images."
    )
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    args = parser.parse_args()
    try:
        if args.before.samefile(args.after):
            parser.exit(1, "FAIL: supply two distinct Data captures.\n")
        before = read_logical_notes(args.before)
        after = read_logical_notes(args.after)
    except (DataError, OSError):
        parser.exit(1, "FAIL: could not read both logical-session captures.\n")
    if before != after:
        parser.exit(1, "FAIL: Notes logical identity or owner reservation changed.\n")
    print("PASS: same Notes logical identity and owner reservation.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
