"""Read the owner-reserved Activity reference on a stopped development disk."""

from __future__ import annotations

import re
import struct
from pathlib import Path

from main_image_data import (
    DataError, DataView, MAX_PROFILE_NOTES_BYTES, PROFILE_NOTES_MAGIC, SNAPSHOT_HEADER, SNAPSHOT_MAGIC,
    parse_notes, read_data_tree,
)

ACTIVITY_MAGIC = b"NAGNOTE1"
ACTIVITY_ROW = struct.Struct("<QQQQqI")
MAX_EVENTS = 128
MAX_SNAPSHOT_BYTES = SNAPSHOT_HEADER.size + len(ACTIVITY_MAGIC) + MAX_EVENTS * ACTIVITY_ROW.size


def read_reservation(profile: Path, heading: bytes) -> tuple[tuple[bytes, ...], str]:
    """Read the owner tuple and exact object ID from a development reservation."""
    marker = profile / "reservation.v1"
    objects = profile / "objects"
    if any(path.is_symlink() for path in (profile, marker, objects)):
        raise DataError("owner path must not be a symbolic link")
    if not marker.is_file() or not objects.is_dir():
        raise DataError("missing owner reservation")
    with marker.open("rb") as stream:
        binding = stream.read(513)
    fields = binding[:-1].split(b"\n")
    if (len(binding) > 512 or len(fields) != 5 or not binding.endswith(b"\n")
            or fields[0] != heading
            or fields[2] != profile.name.encode()
            or not re.fullmatch(rb"profile_[A-Za-z0-9_-]{1,128}", fields[2])
            or not re.fullmatch(rb"[A-Za-z0-9_:.\-]{1,128}", fields[3])
            or any(not re.fullmatch(rb"[0-9a-f]{16}", fields[index])
                   or int(fields[index], 16) == 0 for index in (1, 4))):
        raise DataError("invalid owner reservation")
    return tuple(fields[1:4]), fields[4].decode("ascii")


def latest_notes_target(profile: Path) -> tuple[int, str]:
    """Return the last Activity EventId and the exact Notes ObjectId it names."""
    _, object_id = read_reservation(profile, b"NAGI-ACTIVITY-PROFILE-1")
    snapshot = profile / "objects" / f"snapshot-{object_id}"
    if snapshot.is_symlink() or not snapshot.is_file():
        raise DataError("reserved Activity snapshot is missing")
    with snapshot.open("rb") as stream:
        stored = stream.read(MAX_SNAPSHOT_BYTES + 1)
    if not SNAPSHOT_HEADER.size < len(stored) <= MAX_SNAPSHOT_BYTES:
        raise DataError("invalid Activity snapshot size")
    magic, revision, length = SNAPSHOT_HEADER.unpack_from(stored)
    if magic != SNAPSHOT_MAGIC or revision == 0 or length != len(stored) - SNAPSHOT_HEADER.size:
        raise DataError("invalid Activity snapshot envelope")
    body = stored[SNAPSHOT_HEADER.size:]
    payload = body[len(ACTIVITY_MAGIC):]
    if not body.startswith(ACTIVITY_MAGIC) or not payload or len(payload) % ACTIVITY_ROW.size:
        raise DataError("invalid Notes Activity payload")
    target = 0
    for _, _, _, target, _, nanos in ACTIVITY_ROW.iter_unpack(payload):
        if target == 0 or nanos >= 1_000_000_000:
            raise DataError("invalid Notes Activity record")
    return len(payload) // ACTIVITY_ROW.size, f"{target:016x}"


def notes_activity_observations(
    *, edited_note: bytes, comparison_note: bytes, search_before_selection: bytes,
    opened_from_activity: bytes, saved_reference_matches: bool,
) -> dict[str, bool]:
    """Combine stopped-disk readback and separately captured stable UI states."""
    screens = (edited_note, comparison_note, search_before_selection, opened_from_activity)
    if any(not screen for screen in screens):
        raise DataError("missing Activity screen evidence")
    return {
        "Activity target matches the saved edited Notes object": saved_reference_matches is True,
        "edited and comparison Notes screens differ": edited_note != comparison_note,
        "Activity search differs from both Notes screens": (
            search_before_selection not in (edited_note, comparison_note)
        ),
        "Activity opens the edited Notes screen": (
            opened_from_activity == edited_note
            and opened_from_activity not in (comparison_note, search_before_selection)
        ),
    }


def check_saved_activity(
    image: Path, expected_title: str, expected_body: str, comparison_title: str,
) -> bool:
    """Check the stored reference and two distinct live notes on one profile.

    The caller must separately witness the Home selection and resulting Notes
    surface. A matching disk snapshot alone proves no UI action.
    """
    with read_data_tree(image) as (tree, _fsck_code, fixed):
        if fixed:
            raise DataError("Activity readback requires undamaged Data")
        return activity_matches_notes(tree, expected_title, expected_body, comparison_title)


def activity_matches_notes(
    tree: Path, expected_title: str, expected_body: str, comparison_title: str,
) -> bool:
    root = tree / "profile-activity-v1"
    if root.is_symlink() or not root.is_dir():
        raise DataError("missing Activity storage")
    profiles = sorted(root.iterdir())
    if len(profiles) != 1 or not profiles[0].is_dir():
        raise DataError("expected one development Activity profile")
    _, target = latest_notes_target(profiles[0])
    notes_root = tree / "profile-notes-v1"
    if notes_root.is_symlink() or not notes_root.is_dir():
        raise DataError("missing Notes storage")
    notes_profiles = sorted(notes_root.iterdir())
    if (len(notes_profiles) != 1 or notes_profiles[0].is_symlink()
            or notes_profiles[0].name != profiles[0].name or not notes_profiles[0].is_dir()):
        raise DataError("Activity and Notes must belong to the same development profile")
    scope, _ = read_reservation(profiles[0], b"NAGI-ACTIVITY-PROFILE-1")
    notes_scope, note_store = read_reservation(notes_profiles[0], b"NAGI-NOTES-PROFILE-2")
    if scope != notes_scope:
        raise DataError("Activity and Notes owner scopes differ")
    snapshot = notes_profiles[0] / "objects" / note_store
    if snapshot.is_symlink() or not snapshot.is_file():
        raise DataError("reserved Notes snapshot is missing")
    limit = MAX_PROFILE_NOTES_BYTES + SNAPSHOT_HEADER.size
    with snapshot.open("rb") as stream:
        stored = stream.read(limit + 1)
    if len(stored) > limit or not stored.startswith((PROFILE_NOTES_MAGIC, SNAPSHOT_MAGIC)):
        raise DataError("invalid Notes snapshot")
    records = DataView()
    for object_id, note in parse_notes(stored):
        previous = records.notes.get(object_id)
        if previous is None or note.revision > previous.revision:
            records.notes[object_id] = note
    note = records.notes.get(target)
    expected_note = records.note(expected_title)
    comparison = records.note(comparison_title)
    return (note is not None and note is expected_note and not note.deleted
            and note.revision > 1 and note.body == expected_body
            and comparison is not None and comparison is not note and not comparison.deleted)
