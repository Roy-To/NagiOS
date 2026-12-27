"""Read back one expected notification from a stopped development Data image.

The caller supplies the exact scope and notification ID observed through the
authenticated owner. The comparison returns only booleans for publication.
Its private observations retain the IDs and readback contents. This reads the
opt-in v1 candidate body.
"""

from __future__ import annotations

import json
import os
import re
import stat
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import BinaryIO

from main_image_data import DataError, SNAPSHOT_HEADER, SNAPSHOT_MAGIC, read_data_tree


EXT4_SUPERBLOCK_OFFSET = 1024
EXT4_MAGIC_OFFSET = 56
EXT4_UUID_OFFSET = 104
MAX_BODY_BYTES = 1024 * 1024
MAX_RECORDS = 256
U64_MAX = (1 << 64) - 1
RECORD_FIELDS = {
    "id", "source_identity", "source_kind", "source_reference", "attribution",
    "title", "body", "priority", "severity", "created_at", "expires_at",
    "read_state", "lifecycle", "grouping_key", "actions", "delivery",
}


@dataclass(frozen=True, repr=False)
class NotificationScope:
    user: int
    profile: str
    principal: str
    object_id: int

    def reservation(self) -> bytes:
        if (type(self.user) is not int or not 0 < self.user <= U64_MAX
                or type(self.object_id) is not int or not 0 < self.object_id <= U64_MAX
                or not re.fullmatch(r"profile_[a-zA-Z0-9_-]{1,128}", self.profile)
                or not re.fullmatch(r"[a-zA-Z0-9_.:-]{1,128}", self.principal)):
            raise DataError("invalid notification fixture scope")
        return (
            f"NAGI-NOTIFICATIONS-PROFILE-1\n{self.user:016x}\n{self.profile}\n"
            f"{self.principal}\n{self.object_id:016x}\n"
        ).encode("ascii")


@dataclass(frozen=True, repr=False)
class _Observation:
    data_pin: PinnedNotificationData
    scope: NotificationScope
    notification_id: bytes
    revision: int
    generation: int
    state: tuple[str, str]
    stable_fields: str


def _identity(path: Path, kind) -> tuple[int, int]:
    try:
        info = path.stat(follow_symlinks=False)
    except OSError:
        raise DataError("notification fixture input is missing") from None
    if not kind(info.st_mode):
        raise DataError("notification fixture input has the wrong type")
    return info.st_dev, info.st_ino


def _open_image(image: Path) -> BinaryIO:
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
    try:
        return os.fdopen(os.open(image, flags), "rb")
    except OSError:
        raise DataError("notification Data image is unreadable") from None


def _data_identity(stream: BinaryIO) -> tuple[int, int, bytes]:
    info = os.fstat(stream.fileno())
    if not stat.S_ISREG(info.st_mode):
        raise DataError("notification Data image has the wrong type")
    stream.seek(EXT4_SUPERBLOCK_OFFSET)
    superblock = stream.read(EXT4_UUID_OFFSET + 16)
    filesystem_uuid = superblock[EXT4_UUID_OFFSET:]
    if (superblock[EXT4_MAGIC_OFFSET:EXT4_MAGIC_OFFSET + 2] != b"\x53\xef"
            or len(filesystem_uuid) != 16 or not any(filesystem_uuid)):
        raise DataError("notification Data image has no ext4 identity")
    return info.st_dev, info.st_ino, filesystem_uuid


class PinnedNotificationData:
    def __init__(self, image: Path, stream: BinaryIO):
        self.image = image
        self._stream = stream
        self._identity = _data_identity(stream)

    def verify(self) -> None:
        """Check the original file before booting and around stopped readback."""
        if self._stream.closed:
            raise DataError("notification Data image is no longer pinned")
        with _open_image(self.image) as current:
            if _data_identity(current) != self._identity:
                raise DataError("notification Data image identity changed")


@contextmanager
def pin_notification_data(image: Path):
    """Hold the original image open across boot and reboot so its inode cannot be recycled."""
    with _open_image(image) as stream:
        pinned = PinnedNotificationData(image, stream)
        pinned.verify()
        yield pinned
        pinned.verify()


def _read_regular(path: Path, limit: int) -> bytes:
    _identity(path, stat.S_ISREG)
    try:
        with path.open("rb") as stream:
            value = stream.read(limit + 1)
    except OSError:
        raise DataError("notification fixture is unreadable") from None
    if len(value) > limit:
        raise DataError("notification fixture exceeds its bound")
    return value


def _strict_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate notification fields")
    return obj


def _payload(path: Path) -> tuple[int, int, list[dict]]:
    envelope = _read_regular(path, SNAPSHOT_HEADER.size + MAX_BODY_BYTES)
    if len(envelope) < SNAPSHOT_HEADER.size:
        raise DataError("truncated notification snapshot")
    magic, revision, length = SNAPSHOT_HEADER.unpack_from(envelope)
    if magic != SNAPSHOT_MAGIC or not revision or length != len(envelope) - SNAPSHOT_HEADER.size:
        raise DataError("invalid notification snapshot envelope")
    try:
        decoded = json.loads(envelope[SNAPSHOT_HEADER.size:], object_pairs_hook=_strict_object)
    except (ValueError, RecursionError):
        raise DataError("invalid notification snapshot body") from None
    if (not isinstance(decoded, dict) or set(decoded) != {"schema_version", "generation", "records"}
            or type(decoded["schema_version"]) is not int or decoded["schema_version"] != 1
            or type(decoded["generation"]) is not int or not 0 < decoded["generation"] <= U64_MAX
            or not isinstance(decoded["records"], list)
            or len(decoded["records"]) > MAX_RECORDS):
        raise DataError("unsupported notification snapshot body")
    return revision, decoded["generation"], decoded["records"]


def observe(data: PinnedNotificationData, scope: NotificationScope, notification_id: bytes) -> _Observation:
    """Capture private evidence from the reserved object on a repaired copy."""
    if type(notification_id) is not bytes or len(notification_id) != 16 or not any(notification_id):
        raise DataError("invalid notification fixture ID")
    reservation = scope.reservation()
    data.verify()
    with read_data_tree(data.image) as (tree, _, repairs):
        if repairs:
            raise DataError("notification Data readback requires an undamaged filesystem")
        namespace = tree / "profile-notifications-v1"
        owner = namespace / scope.profile
        objects = owner / "objects"
        for directory in (namespace, owner, objects):
            _identity(directory, stat.S_ISDIR)
        if _read_regular(owner / "reservation.v1", 512) != reservation:
            raise DataError("notification Profile or object reservation differs")
        revision, generation, records = _payload(objects / f"snapshot-{scope.object_id:016x}")

    data.verify()
    if any(not isinstance(row, dict) or set(row) != RECORD_FIELDS for row in records):
        raise DataError("invalid notification record")
    matching = [
        row for row in records
        if isinstance(row["id"], list)
        and all(type(byte) is int and 0 <= byte < 256 for byte in row["id"])
        and bytes(row["id"]) == notification_id
    ]
    if len(matching) != 1:
        raise DataError("expected exactly one recorded notification ID")
    row = matching[0]
    state = row["lifecycle"], row["read_state"]
    if state not in (("active", "read"), ("dismissed", "read")):
        raise DataError("unexpected recorded notification state")
    stable = {key: value for key, value in row.items() if key not in ("lifecycle", "read_state")}
    return _Observation(data, scope, notification_id, revision, generation, state,
                        json.dumps(stable, sort_keys=True, separators=(",", ":")))


def verify_reboot(before: _Observation, reopened: _Observation, dismissed: _Observation) -> dict:
    """Return publishable observations only after checking private identity and state."""
    before.data_pin.verify()

    def same_owner(other: _Observation) -> bool:
        return (
            other.data_pin is before.data_pin
            and other.scope == before.scope
            and other.notification_id == before.notification_id
            and other.stable_fields == before.stable_fields
        )

    if not all(map(same_owner, (reopened, dismissed))):
        raise DataError("notification did not come from the same Data, Profile and reservation")
    if (before.state != ("active", "read") or reopened.state != before.state
            or (reopened.revision, reopened.generation) != (before.revision, before.generation)
            or dismissed.state != ("dismissed", "read")
            or dismissed.revision != reopened.revision + 1
            or dismissed.generation != reopened.generation + 1):
        raise DataError("notification reboot or dismissal state did not match")
    return {"same_owner": True, "read_after_reboot": True, "dismissal_saved": True}
