"""Read back one expected notification from a stopped development Data image.

The caller supplies the exact scope and notification ID observed through the
authenticated owner. The comparison returns only booleans for publication.
Its private observations retain the IDs and readback contents. This reads the
opt-in v1 candidate body.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import stat
from contextlib import contextmanager
from dataclasses import dataclass, replace
from itertools import islice
from pathlib import Path
from typing import BinaryIO

from main_image_data import DataError, SNAPSHOT_HEADER, SNAPSHOT_MAGIC, read_data_tree
from main_image_evidence import FOCUS_PAINT_MARKER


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
    other_ready_ids: frozenset[bytes] = frozenset()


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
    def read_stopped_tree(self):
        """Read a copy from the verified Data file after its guest has stopped."""
        self.verify()
        expected_identity = os.fstat(self._stream.fileno())
        with read_data_tree(self.image, expected_identity=expected_identity) as result:
            yield result
        self.verify()

@contextmanager
def pin_notification_data(image: Path, *, expected_template_sha256: str | None = None):
    """Hold the original image open across boot and reboot so its inode cannot be recycled."""
    with _open_image(image) as stream:
        pinned = PinnedNotificationData(image, stream)
        if expected_template_sha256 is not None:
            stream.seek(0)
            if hashlib.file_digest(stream, "sha256").hexdigest() != expected_template_sha256:
                raise DataError("notification Data copy differs from the verified template")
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
    with data.read_stopped_tree() as (tree, _, repairs):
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

    return _record_observation(data, scope, notification_id, revision, generation, records)


def _record_observation(data, scope, notification_id, revision, generation, records) -> _Observation:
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


_RESERVATION = re.compile(
    rb"NAGI-NOTIFICATIONS-PROFILE-1\n([0-9a-f]{16})\n"
    rb"(profile_[a-zA-Z0-9_-]{1,128})\n([a-zA-Z0-9_.:-]{1,128})\n([0-9a-f]{16})\n"
)


def _development_snapshots(data: PinnedNotificationData, count: int):
    with data.read_stopped_tree() as (tree, _, repairs):
        if repairs:
            raise DataError("notification Data readback requires an undamaged filesystem")
        namespace = tree / "profile-notifications-v1"
        _identity(namespace, stat.S_ISDIR)
        owners = list(islice(namespace.iterdir(), count + 1))
        if len(owners) != count:
            raise DataError("expected one synthetic notification Profile" if count == 1
                            else "expected two synthetic notification Profiles")
        snapshots = {}
        for owner in owners:
            objects = owner / "objects"
            for directory in (owner, objects):
                _identity(directory, stat.S_ISDIR)
            reservation = _RESERVATION.fullmatch(_read_regular(owner / "reservation.v1", 512))
            if reservation is None:
                raise DataError("invalid synthetic notification reservation")
            user, profile, principal, object_id = reservation.groups()
            scope = NotificationScope(int(user, 16), profile.decode("ascii"),
                                      principal.decode("ascii"), int(object_id, 16))
            if scope.profile != owner.name or scope.reservation() != reservation[0]:
                raise DataError("synthetic notification reservation differs")
            revision, generation, records = _payload(objects / f"snapshot-{scope.object_id:016x}")
            snapshots[(user, profile, principal)] = scope, revision, generation, records

    return snapshots


MAX_FOCUS_SERIAL_WINDOW = 1024 * 1024


def read_focus_paint(serial: Path, offset: int) -> str | None:
    """Read the sole committed notification identity observed in this capture window."""
    with serial.open("rb") as stream:
        if os.fstat(stream.fileno()).st_size < offset:
            raise DataError("Home Focus serial window was truncated")
        stream.seek(offset)
        window = stream.read(MAX_FOCUS_SERIAL_WINDOW + 1)
    if len(window) > MAX_FOCUS_SERIAL_WINDOW:
        raise DataError("Home Focus serial window exceeds its bound")
    witnesses = set()
    for line in window.splitlines(keepends=True):
        if FOCUS_PAINT_MARKER not in line:
            continue
        digest = re.fullmatch(re.escape(FOCUS_PAINT_MARKER) + rb"([a-f0-9]{64})\r?\n", line)
        if digest is None:
            raise DataError("malformed committed Home Focus witness")
        witnesses.add(digest[1])
    if len(witnesses) > 1:
        raise DataError("more than one notification was committed in a Home Focus capture")
    return next(iter(witnesses)).decode("ascii") if witnesses else None


def redact_focus_paint(serial: bytes) -> bytes:
    return b"".join(line for line in serial.splitlines(keepends=True) if FOCUS_PAINT_MARKER not in line)


def require_focus_notices(
    data: PinnedNotificationData, witnesses: dict[tuple[bytes, ...], str],
) -> None:
    """Join each painted readiness notice to its Settings owner on the same stopped Data."""
    count = len(witnesses)
    if count not in (1, 2) or len(set(witnesses.values())) != count:
        raise DataError("expected distinct Home Focus notice witnesses for one or two Profiles")
    if any(not re.fullmatch(r"[a-f0-9]{64}", digest) for digest in witnesses.values()):
        raise DataError("invalid Home Focus notice witness")
    snapshots = _development_snapshots(data, count)
    if snapshots.keys() != witnesses.keys():
        raise DataError("Home Focus Settings and notification owners differ")
    for owner, digest in witnesses.items():
        _, _, _, records = snapshots[owner]
        _require_active_focus_notice(records, digest)


def _require_active_focus_notice(records: list[dict], digest: str) -> None:
    if len(records) != 1 or not isinstance(records[0], dict) or set(records[0]) != RECORD_FIELDS:
        raise DataError("expected one Home Focus readiness notification")
    row = records[0]
    value = row["id"]
    if (type(value) is not list or len(value) != 16
            or not all(type(byte) is int and 0 <= byte <= 255 for byte in value)
            or not any(value) or hashlib.sha256(bytes(value)).hexdigest() != digest):
        raise DataError("the saved Home Focus notice differs from the committed notice")
    if (row["source_identity"] != "nagi.identity" or row["source_reference"] != "nagi.identity"
            or row["source_kind"] != "system_service" or row["lifecycle"] != "active"
            or row["read_state"] != "unread" or row["delivery"] != "immediate"
            or row["expires_at"] is not None):
        raise DataError("unexpected saved Home Focus readiness state")


def observe_development_boot(data: PinnedNotificationData, digest: str, *, boot: int) -> _Observation:
    """Join the private guest witness with the only synthetic Profile reservation."""
    if not re.fullmatch(r"[a-f0-9]{64}", digest):
        raise DataError("invalid notification guest witness")
    ((scope, revision, generation, records),) = _development_snapshots(data, 1).values()
    if len(records) != boot:
        raise DataError("unexpected number of Identity readiness notifications")
    matching = []
    other_ready_ids = set()
    ids = set()
    for row in records:
        if (not isinstance(row, dict) or set(row) != RECORD_FIELDS
                or row["source_identity"] != "nagi.identity" or row["source_kind"] != "system_service"
                or row["source_reference"] != "nagi.identity"):
            raise DataError("unexpected notification fixture source")
        value = row["id"]
        if (type(value) is not list or len(value) != 16
                or not all(type(byte) is int and 0 <= byte <= 255 for byte in value)):
            raise DataError("invalid notification fixture ID")
        notice = bytes(value)
        if not any(notice) or notice in ids:
            raise DataError("duplicate or invalid notification fixture ID")
        ids.add(notice)
        if hashlib.sha256(notice).hexdigest() == digest:
            matching.append(notice)
        elif (row["lifecycle"], row["read_state"]) == ("active", "unread"):
            other_ready_ids.add(notice)
    if len(matching) != 1 or len(other_ready_ids) != boot - 1:
        raise DataError("the readiness notification records do not match the witness")
    observation = _record_observation(data, scope, matching[0], revision, generation, records)
    if boot == 1 and observation.state != ("active", "read"):
        raise DataError("the initial boot must leave the notification active and read")
    return replace(observation, other_ready_ids=frozenset(other_ready_ids))


def _same_owner(before: _Observation, after: _Observation) -> bool:
    return (
        after.data_pin is before.data_pin
        and after.scope == before.scope
        and after.notification_id == before.notification_id
        and after.stable_fields == before.stable_fields
    )


def verify_development_reboot(before: _Observation, after: _Observation) -> dict:
    """Verify the same notice and two expected writes on the second authenticated boot."""
    before.data_pin.verify()
    if not _same_owner(before, after):
        raise DataError("notification did not come from the same Data, Profile and reservation")
    # On boot two, READY publishes a new unread notice and the probe then
    # queries and dismisses the matching old read notice.
    if (before.state != ("active", "read") or after.state != ("dismissed", "read")
            or after.revision != before.revision + 2 or after.generation != before.generation + 2):
        raise DataError("unexpected readiness or dismissal writes during reboot")
    return {"same_owner": True, "read_after_reboot": True, "dismissal_saved": True}


def verify_dismissal_reboot(first: _Observation, second: _Observation, third: _Observation) -> dict:
    """Require a third boot that retained the original dismissal without another mutation."""
    observed = verify_development_reboot(first, second)
    if not _same_owner(second, third):
        raise DataError("notification did not come from the same Data, Profile and reservation")
    # The third boot reads the prior dismissal. Only its new READY notice is written.
    if (third.state != second.state or third.revision != second.revision + 1
            or third.generation != second.generation + 1
            or not second.other_ready_ids < third.other_ready_ids
            or len(third.other_ready_ids) != len(second.other_ready_ids) + 1):
        raise DataError("unexpected dismissal readback or READY write after reboot")
    return {**observed, "dismissed_after_reboot": True}


def verify_reboot(before: _Observation, reopened: _Observation, dismissed: _Observation) -> dict:
    """Return publishable observations only after checking private identity and state."""
    before.data_pin.verify()

    if not (_same_owner(before, reopened) and _same_owner(before, dismissed)):
        raise DataError("notification did not come from the same Data, Profile and reservation")
    if (before.state != ("active", "read") or reopened.state != before.state
            or (reopened.revision, reopened.generation) != (before.revision, before.generation)
            or dismissed.state != ("dismissed", "read")
            or dismissed.revision != reopened.revision + 1
            or dismissed.generation != reopened.generation + 1):
        raise DataError("notification reboot or dismissal state did not match")
    return {"same_owner": True, "read_after_reboot": True, "dismissal_saved": True}
