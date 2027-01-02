#!/usr/bin/env python3
"""Read what Notes, Calendar and Files saved on a Minagi Data image.

The boot checks use this to confirm that the saved text is really on disk,
not only that two screenshots match. It works on a copy: e2fsck replays the
ext4 journal (the guest was switched off, not shut down), then debugfs copies
the files out. The Data image itself is never changed.

It reads the current on-disk layout of the profile volumes. If that layout
changes, these checks fail loudly instead of passing silently.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import tempfile
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path
from typing import BinaryIO, Callable

NOTES_HEADER = re.compile(
    rb"---\nnagi-notes-version: (?P<version>\d+)\n(?P<metadata>.*?)\n---\n", re.S
)
PROFILE_NOTES_MAGIC = b"NAGI-PROFILE-NOTES\0\x01"
SNAPSHOT_MAGIC = b"NAGSNP01"
MAX_PROFILE_NOTES_BYTES = 64 * 1024 * 1024
MAX_NOTE_BYTES = 16 * 1024 * 1024
MAX_NOTE_REVISIONS = 16_384
SNAPSHOT_HEADER = struct.Struct("<8sQQ")
SETTINGS_HEADER = struct.Struct("<16sQII")
SETTINGS_MAGIC = b"NAGI-SETTINGS\0\0\x01"
MAX_SETTINGS_PAYLOAD_BYTES = 4096
# Canonical Settings reservation written by the Linux Profile volume owner.
SETTINGS_OWNER_BINDING = re.compile(
    rb"NAGI-SETTINGS-APP-ROOT-2\n"
    rb"[0-9a-f]{16}\n"                        # user
    rb"profile_[a-zA-Z0-9_-]{1,128}\n"
    rb"[a-zA-Z0-9_.:-]{1,128}\n"              # principal
    rb"org\.nagi\.settings\n0000fffa\n0000fffa\n"  # app ID, UID, GID
    rb"[0-9a-f]{16}\n[0-9a-f]{16}\n"         # object, app-root inode
    rb"[0-9a-f]{64}\n"                        # selected Data identity
)
INDEX_RECORD_HEADER = struct.Struct(">QQI")
NOTES_METADATA_FIELDS = {
    b"nagi-notes-version", b"object-id", b"title", b"created-at-ms",
    b"updated-at-ms", b"revision", b"workspace-id", b"workspace-ids", b"tags",
    b"deleted", b"body-byte-length", b"body-sha256", b"document-sha256",
}
NOTES_QUOTED_STRING = rb'"(?:[^"\\\x00]|\\["\\nrt])*"'
NOTES_TAG_LIST = rb"\[(?:" + NOTES_QUOTED_STRING + rb"(?:, " + NOTES_QUOTED_STRING + rb")*)?\]"
NOTES_WORKSPACE_LIST = rb'\[(?:"[0-9a-f]{16}"(?:, "[0-9a-f]{16}")*)?\]'
LEGACY_NOTES_WORKSPACE_LIST = rb'\[(?:"[0-9a-fA-F]{16}"(?:, "[0-9a-fA-F]{16}")*)?\]'
U64_MAX_DECIMAL = "18446744073709551615"
MAX_CALENDAR_BYTES = 16 * 1024 * 1024
MAX_CALENDAR_ITEMS = 65_536
BLOCK_ID = re.compile(r"<!--nagi:block-id=[0-9a-f]+-->\n?")


class DataError(RuntimeError):
    pass


def calendar_titles(stored: bytes) -> list[str]:
    """Read event titles from the saved Calendar snapshot, in store order."""
    if not stored:
        return []
    if stored.startswith(b"NAGSNP01"):
        if len(stored) < 24:
            raise DataError("truncated Calendar snapshot envelope")
        revision, length = struct.unpack_from("<QQ", stored, 8)
        if revision == 0 or length != len(stored) - 24:
            raise DataError("invalid Calendar snapshot envelope")
        stored = stored[24:]
    return _read_calendar_snapshot(stored)


class _CalendarReader:
    def __init__(self, data: bytes) -> None:
        self.data = data
        self.at = 0

    def take(self, length: int) -> bytes:
        end = self.at + length
        if length < 0 or end > len(self.data):
            raise DataError("truncated snapshot record")
        value = self.data[self.at:end]
        self.at = end
        return value

    def byte(self) -> int:
        return self.take(1)[0]

    def u32(self) -> int:
        return struct.unpack("<I", self.take(4))[0]

    def u64(self) -> int:
        return struct.unpack("<Q", self.take(8))[0]

    def i64(self) -> int:
        return struct.unpack("<q", self.take(8))[0]

    def count(self, maximum: int) -> int:
        value = self.u32()
        if value > maximum:
            raise DataError("snapshot count exceeds its limit")
        return value

    def string(self, maximum: int) -> str:
        raw = self.take(self.count(maximum))
        try:
            return raw.decode("utf-8")
        except UnicodeDecodeError as error:
            raise DataError("snapshot text is not UTF-8") from error

    def finish(self) -> None:
        if self.at != len(self.data):
            raise DataError("snapshot has trailing bytes")


def _skip_option(reader: _CalendarReader, read: Callable[[_CalendarReader], object]) -> None:
    present = reader.byte()
    if present == 1:
        read(reader)
    elif present != 0:
        raise DataError("invalid snapshot option")


def _skip_owner(reader: _CalendarReader) -> None:
    reader.u64()
    _skip_option(reader, lambda item: item.u64())


def _skip_key(reader: _CalendarReader) -> None:
    kind = reader.byte()
    if kind not in (0, 1, 2):
        raise DataError("invalid occurrence key")
    reader.i64()


def _skip_schedule(reader: _CalendarReader) -> None:
    kind = reader.byte()
    if kind not in (0, 1, 2, 3):
        raise DataError("invalid Calendar schedule")
    start, end = reader.i64(), reader.i64()
    if end <= start or (kind == 0 and end - start >= 1 << 63):
        raise DataError("invalid Calendar time range")
    if kind != 1:
        return
    reader.string(128)
    if reader.byte() > 2 or reader.byte() > 2 or reader.byte() > 1:
        raise DataError("invalid schedule choice")


def _skip_recurrence(reader: _CalendarReader) -> None:
    frequency = reader.byte()
    if frequency == 1:
        weekdays = reader.take(reader.count(7))
        if len(weekdays) != len(set(weekdays)) or not weekdays or any(day > 6 for day in weekdays):
            raise DataError("invalid Calendar recurrence weekdays")
    elif frequency == 3:
        reader.i64()
    elif frequency not in (0, 2):
        raise DataError("invalid recurrence frequency")
    reader.u32()
    bound = reader.byte()
    if bound == 0:
        reader.u32()
    elif bound == 1:
        _skip_key(reader)
    else:
        raise DataError("invalid recurrence bound")


def _read_calendar_snapshot(snapshot: bytes) -> list[str]:
    if len(snapshot) > MAX_CALENDAR_BYTES:
        raise DataError("Calendar snapshot exceeds its size limit")
    if len(snapshot) < 20 or snapshot[:4] != b"NCS1":
        raise DataError("invalid Calendar snapshot header")
    version, declared = struct.unpack("<II", snapshot[4:12])
    if version != 1 or declared != len(snapshot) - 20:
        raise DataError("invalid Calendar snapshot header")
    payload = snapshot[20:]
    checksum = 0xcbf29ce484222325
    for byte in payload:
        checksum = ((checksum ^ byte) * 0x100000001b3) & ((1 << 64) - 1)
    if checksum != struct.unpack_from("<Q", snapshot, 12)[0]:
        raise DataError("invalid Calendar snapshot checksum")
    reader = _CalendarReader(payload)
    for _ in range(reader.count(MAX_CALENDAR_ITEMS)):
        reader.string(128)
        reader.string(4096)
        _skip_option(reader, _skip_owner)
    titles = []
    for _ in range(reader.count(MAX_CALENDAR_ITEMS)):
        reader.string(128)
        if reader.u64() == 0:
            raise DataError("invalid Calendar event revision")
        reader.take(16)
        reader.string(128)
        titles.append(reader.string(4096))
        reader.string(65_536)
        reader.string(4096)
        _skip_option(reader, lambda item: item.string(4096))
        for _ in range(reader.count(256)):
            reader.string(4096)
        _skip_schedule(reader)
        _skip_option(reader, _skip_recurrence)
        for _ in range(reader.count(4096)):
            _skip_key(reader)
        for _ in range(reader.count(4096)):
            _skip_key(reader)
            _skip_schedule(reader)
        for _ in range(reader.count(256)):
            if reader.byte() not in (0, 1):
                raise DataError("invalid reminder")
            reader.i64()
        for _ in range(reader.count(256)):
            reader.u64()
        for _ in range(reader.count(256)):
            reader.u64()
        _skip_option(reader, _skip_owner)
        if reader.byte() not in (0, 1, 2) or reader.byte() not in (0, 1):
            raise DataError("invalid event state")
    for _ in range(reader.count(MAX_CALENDAR_ITEMS)):
        reader.string(128)
    for _ in range(reader.count(MAX_CALENDAR_ITEMS)):
        reader.string(128)
    reader.finish()
    return titles



@dataclass
class Note:
    title: str
    body: str
    deleted: bool
    revision: int
    # Use explicitly for revision preservation; ordinary comparisons use the visible note.
    stored_record_sha256: str | None = field(default=None, compare=False)


@dataclass
class DataView:
    notes: dict[str, Note] = field(default_factory=dict)  # by object id, newest revision
    history: dict[str, list[Note]] = field(default_factory=dict)  # by object id, oldest first
    calendar: bytes = b""  # newest Calendar snapshot
    files: set[str] = field(default_factory=set)  # names in the Files root
    trash: set[str] = field(default_factory=set)  # names in the Files trash
    fsck: int = 0
    repairs: list[str] = field(default_factory=list)  # e2fsck fixes beyond journal replay

    def note(self, title: str) -> Note | None:
        matches = [note for note in self.notes.values() if note.title == title]
        return matches[0] if len(matches) == 1 else None

    def revisions(self, title: str) -> list[Note]:
        """Every saved revision of the one note whose newest title is title."""
        matches = [key for key, note in self.notes.items() if note.title == title]
        return self.history[matches[0]] if len(matches) == 1 else []

    def event_titles(self, start: str) -> list[str]:
        """Titles in the newest Calendar snapshot that begin with start."""
        return [title for title in calendar_titles(self.calendar) if title.startswith(start)]

    def event_count(self) -> int:
        """How many events the newest Calendar snapshot holds."""
        return len(calendar_titles(self.calendar))

    def event(self, title: str) -> bool:
        """True when the newest Calendar snapshot has this event title."""
        return title in calendar_titles(self.calendar)


def _profile_note_history(store: bytes) -> list[tuple[int, int, dict[bytes, bytes], bytes, str]] | None:
    """Read the length-framed revision history from the profile index."""
    payload = memoryview(store)
    if store.startswith(SNAPSHOT_MAGIC):
        if len(store) < SNAPSHOT_HEADER.size:
            raise DataError("truncated Notes snapshot envelope")
        _, revision, length = SNAPSHOT_HEADER.unpack_from(store)
        payload = payload[SNAPSHOT_HEADER.size:]
        if revision == 0 or length != len(payload):
            raise DataError("invalid Notes snapshot envelope")
        if bytes(payload[:len(PROFILE_NOTES_MAGIC)]) != PROFILE_NOTES_MAGIC:
            raise DataError("invalid profile Notes index header")
    elif not store.startswith(PROFILE_NOTES_MAGIC):
        return None
    offset = len(PROFILE_NOTES_MAGIC)
    if len(payload) < offset + 4 or len(payload) > MAX_PROFILE_NOTES_BYTES:
        raise DataError("invalid profile Notes index size")
    count = struct.unpack_from(">I", payload, offset)[0]
    if count > MAX_NOTE_REVISIONS:
        raise DataError("invalid profile Notes record count")
    offset += 4
    history = []
    previous_id, previous_revision = -1, 0
    for _ in range(count):
        if len(payload) - offset < INDEX_RECORD_HEADER.size:
            raise DataError("truncated profile Notes record")
        object_id, revision, size = INDEX_RECORD_HEADER.unpack_from(payload, offset)
        offset += INDEX_RECORD_HEADER.size
        if object_id < previous_id or revision != (previous_revision + 1 if object_id == previous_id else 1):
            raise DataError("invalid profile Notes record order")
        if size > MAX_NOTE_BYTES or size > len(payload) - offset:
            raise DataError("invalid profile Notes record size")
        record = bytes(payload[offset:offset + size])
        offset += size
        try:
            record.decode("utf-8")
        except UnicodeDecodeError as error:
            raise DataError("invalid UTF-8 in profile Notes record") from error
        header, separator, body = record.partition(b"\n---\n")
        if not separator or not header.startswith(b"---\n"):
            raise DataError("invalid profile Notes record header")
        lines = header.removeprefix(b"---\n").split(b"\n")
        fields = {}
        for line in lines:
            key, colon, value = line.partition(b":")
            key = key.strip()
            if not colon or not key or key in fields:
                raise DataError("invalid or duplicate profile Notes metadata")
            fields[key] = value.strip()
        # ProfileNotesIndex only accepts documents that round-trip through its
        # current writer. The raw legacy index may still hold current v3 records.
        if fields.get(b"nagi-notes-version") != b"3" or b"\r" in header:
            raise DataError("unsupported profile Notes record version")
        if fields.keys() != NOTES_METADATA_FIELDS:
            raise DataError("missing or unknown profile Notes metadata")
        timestamps = (fields[b"created-at-ms"], fields[b"updated-at-ms"])
        if any(not re.fullmatch(rb"(?:0|[1-9][0-9]{0,19})", value)
               or int(value) >= 1 << 64 for value in timestamps):
            raise DataError("invalid profile Notes timestamp")
        if (not re.fullmatch(NOTES_QUOTED_STRING, fields[b"title"])
                or not re.fullmatch(rb"-|[0-9a-f]{16}", fields[b"workspace-id"])
                or not re.fullmatch(NOTES_WORKSPACE_LIST, fields[b"workspace-ids"])
                or not re.fullmatch(NOTES_TAG_LIST, fields[b"tags"])):
            raise DataError("invalid profile Notes title, workspace, or tags")
        body_digest = hashlib.sha256(body).hexdigest().encode()
        metadata = b"\n".join(line for line in lines
                              if not line.startswith(b"document-sha256:"))
        document = b"---\n" + metadata + b"\n---\n" + body
        document_digest = hashlib.sha256(document).hexdigest().encode()
        if fields.get(b"body-sha256") != body_digest or fields.get(b"document-sha256") != document_digest:
            raise DataError("invalid profile Notes record digest")
        expected = (f"{object_id:016x}".encode(), str(revision).encode(), str(len(body)).encode())
        actual = tuple(fields.get(field) for field in (b"object-id", b"revision", b"body-byte-length"))
        if actual != expected or b"title" not in fields or fields.get(b"deleted") not in (b"true", b"false"):
            raise DataError("profile Notes record metadata disagrees with its payload")
        history.append((object_id, revision, fields, body, hashlib.sha256(record).hexdigest()))
        previous_id, previous_revision = object_id, revision
    if offset != len(payload):
        raise DataError("profile Notes index has trailing bytes")
    return history


def profile_note_records(store: bytes) -> list[tuple[bytes, bytes]] | None:
    """Return the newest title and body for each live note."""
    history = _profile_note_history(store)
    if history is None:
        return None
    latest = {object_id: (fields, body) for object_id, _, fields, body, _ in history}
    return [(fields[b"title"], body) for fields, body in latest.values()
            if fields[b"deleted"] == b"false"]


def _decode_note_title(title: bytes) -> str:
    escapes = {b'\\': b'\\', b'"': b'"', b'n': b'\n', b'r': b'\r', b't': b'\t'}
    return re.sub(rb'\\(["\\nrt])', lambda match: escapes[match[1]], title[1:-1]).decode()


def _parse_legacy_u64(value: str) -> int | None:
    if not re.fullmatch(r"\+?[0-9]+", value):
        return None
    digits = value.removeprefix("+").lstrip("0") or "0"
    if (len(digits) > len(U64_MAX_DECIMAL)
            or (len(digits) == len(U64_MAX_DECIMAL) and digits > U64_MAX_DECIMAL)):
        return None
    return int(digits)


def legacy_note_records(payload: bytes) -> list[tuple[str, Note, bytes]]:
    """Read raw Markdown Notes revisions, respecting each declared body length.

    V1 stores one revision per file and has no body length, so its record ends
    at end of file. V2/V3 records carry a byte length; advancing by that length
    keeps front-matter-like note text inside the body.
    """
    records = []
    offset = 0
    while match := NOTES_HEADER.search(payload, offset):
        try:
            version = match.group("version").decode("ascii")
            metadata = match.group("metadata").decode("utf-8")
        except UnicodeDecodeError as error:
            raise DataError("invalid UTF-8 in legacy Notes metadata") from error
        if version not in {"1", "2", "3"}:
            raise DataError("unsupported legacy Notes version")
        if version == "3" and "\r" in metadata:
            raise DataError("legacy Notes v3 metadata contains CR")
        fields: dict[str, str] = {"nagi-notes-version": version}
        # Notes metadata uses LF-delimited records; keep Unicode separators
        # inside quoted values, as the Rust decoder's str::lines() does. Rust
        # also removes the CR from CRLF rows; front-matter framing can leave
        # that CR at the end of the captured metadata, so remove one suffix.
        for line in metadata.split("\n"):
            line = line.removesuffix("\r")
            key, separator, value = line.partition(": ")
            if not separator:
                raise DataError("invalid legacy Notes metadata line")
            if key in fields:
                raise DataError("duplicate legacy Notes metadata")
            fields[key] = value

        required = {
            "object-id", "title", "created-at-ms", "updated-at-ms", "revision",
            "workspace-id", "workspace-ids", "tags", "deleted",
        }
        if not required <= fields.keys():
            raise DataError("legacy Notes metadata is incomplete")

        numeric_fields = ("created-at-ms", "updated-at-ms", "revision")
        numbers = {name: _parse_legacy_u64(fields[name]) for name in numeric_fields}
        if any(number is None for number in numbers.values()):
            raise DataError("invalid legacy Notes timestamp or revision")
        revision = numbers["revision"]
        assert revision is not None
        if revision < 1:
            raise DataError("invalid legacy Notes revision")
        if (not re.fullmatch(r"[0-9a-fA-F]{16}", fields["object-id"])
                or not re.fullmatch(NOTES_QUOTED_STRING, fields["title"].encode("utf-8"))
                or not re.fullmatch(r"-|[0-9a-fA-F]{16}", fields["workspace-id"])
                or not re.fullmatch(LEGACY_NOTES_WORKSPACE_LIST,
                                    fields["workspace-ids"].encode("utf-8"))
                or not re.fullmatch(NOTES_TAG_LIST, fields["tags"].encode("utf-8"))):
            raise DataError("invalid legacy Notes identity, title, workspace, or tags")

        body_start = match.end()
        length_text = fields.get("body-byte-length")
        if version == "1":
            integrity_fields = ("body-byte-length", "body-sha256", "document-sha256")
            if any(name in fields for name in integrity_fields):
                raise DataError("legacy Notes v1 record has integrity metadata")
            body_end = len(payload)
            if body_end - body_start > MAX_NOTE_BYTES:
                raise DataError("legacy Notes body exceeds its size limit")
        else:
            if (length_text is None
                    or not re.fullmatch(r"(?:0|[1-9][0-9]{0,7})", length_text)):
                raise DataError("invalid or missing legacy Notes body length")
            body_length = int(length_text)
            if body_length > MAX_NOTE_BYTES:
                raise DataError("legacy Notes body exceeds its size limit")
            body_end = body_start + body_length
            if body_end > len(payload):
                raise DataError("truncated legacy Notes body")

        body_bytes = payload[body_start:body_end]
        if version != "1":
            body_digest = fields.get("body-sha256")
            if (body_digest is None or not re.fullmatch(r"[0-9a-f]{64}", body_digest)
                    or body_digest != hashlib.sha256(body_bytes).hexdigest()):
                raise DataError("legacy Notes body digest mismatch")
            if version == "2" and "document-sha256" in fields:
                raise DataError("legacy Notes v2 record has document integrity metadata")
            if version == "3":
                document_digest = fields.get("document-sha256")
                without_digest = b"\n".join(
                    line for line in match.group("metadata").splitlines()
                    if not line.startswith(b"document-sha256:")
                )
                metadata_bytes = (
                    b"nagi-notes-version: " + version.encode("ascii") + b"\n" + without_digest
                )
                expected = hashlib.sha256(
                    b"---\n" + metadata_bytes + b"\n---\n" + body_bytes
                ).hexdigest()
                if (document_digest is None
                        or not re.fullmatch(r"[0-9a-f]{64}", document_digest)
                        or document_digest != expected):
                    raise DataError("legacy Notes document digest mismatch")
        try:
            body = body_bytes.decode("utf-8")
        except UnicodeDecodeError as error:
            raise DataError("invalid UTF-8 in legacy Notes body") from error
        if fields["deleted"] not in {"true", "false"}:
            raise DataError("invalid legacy Notes deleted flag")
        title = fields["title"]
        if title.startswith('"') and title.endswith('"'):
            try:
                title = _decode_note_title(title.encode("utf-8"))
            except (UnicodeDecodeError, IndexError) as error:
                raise DataError("invalid legacy Notes title") from error
        record = payload[match.start():body_end]
        records.append((fields["object-id"], Note(
            title=title, body=BLOCK_ID.sub("", body).strip("\n"),
            deleted=fields["deleted"] == "true", revision=revision,
        ), record))
        if len(records) > MAX_NOTE_REVISIONS:
            raise DataError("too many legacy Notes revisions")
        offset = body_end
    return records


def parse_notes(payload: bytes) -> list[tuple[str, Note]]:
    """Every revision record in a Notes object file, oldest first."""
    history = _profile_note_history(payload)
    if history is not None:
        return [(f"{object_id:016x}", Note(
            title=_decode_note_title(fields[b"title"]),
            body=BLOCK_ID.sub("", body.decode()).strip("\n"),
            deleted=fields[b"deleted"] == b"true",
            revision=revision,
            stored_record_sha256=digest,
        )) for object_id, revision, fields, body, digest in history]
    return [(object_id, note) for object_id, note, _ in legacy_note_records(payload)]


@contextmanager
def read_data_tree(
    image: Path, *, validate_image=None, expected_identity: os.stat_result | None = None,
):
    with tempfile.TemporaryDirectory(prefix="minagi-data-") as scratch:
        scratch = Path(scratch)
        copy = scratch / "data.raw"
        if expected_identity is None:
            shutil.copyfile(image, copy)
        else:
            with image.open("rb") as source:
                if not os.path.samestat(expected_identity, os.fstat(source.fileno())):
                    raise DataError("the original Data copy was replaced")
                with copy.open("wb") as destination:
                    shutil.copyfileobj(source, destination)
        # 0: clean, 1: journal replayed or fixed. Anything higher is damage.
        fsck = subprocess.run(["e2fsck", "-fy", str(copy)], capture_output=True, text=True)
        if fsck.returncode > 1:
            raise DataError(f"e2fsck reported damage it could not fully repair "
                            f"(exit {fsck.returncode})")
        tree = scratch / "tree"
        tree.mkdir()
        try:
            if validate_image is not None:
                validate_image(copy)
            subprocess.run(["debugfs", "-R", f"rdump / {tree}", str(copy)],
                           check=True, capture_output=True)
            yield tree, fsck.returncode, repairs(fsck.stdout)
        except (subprocess.CalledProcessError, UnicodeDecodeError, KeyError, ValueError) as error:
            # A copy taken while the guest writes can hold a half-written record.
            raise DataError(f"could not read the saved data: {error}") from error


@dataclass(frozen=True)
class FilesInodeView:
    profile_root: tuple[str, int, int]
    entries: dict[str, int]
    filesystem_uuid: bytes


def read_files_volume_id(image: Path) -> bytes:
    with image.open("rb") as stream:
        return read_ext4_uuid(stream, "Files readback")


def read_ext4_uuid(stream: BinaryIO, context: str) -> bytes:
    stream.seek(1024)
    superblock = stream.read(0x78)
    filesystem_uuid = superblock[0x68:0x78]
    if (superblock[0x38:0x3a] != b"\x53\xef"
            or len(filesystem_uuid) != 16 or not any(filesystem_uuid)):
        raise DataError(f"{context} requires a valid ext4 identity")
    return filesystem_uuid


@dataclass(frozen=True)
class Ext4Directory:
    inode: int
    mode: int
    uid: int
    gid: int


def ext4_child_directories(image: Path, path: str) -> dict[str, Ext4Directory]:
    listing = subprocess.run(
        ["debugfs", "-R", f"ls -p {path}", str(image)],
        check=True, capture_output=True, text=True,
    )
    if not listing.stdout.startswith("/"):
        raise DataError("could not list Data image directory")
    result = {}
    for line in listing.stdout.splitlines():
        entry = re.fullmatch(r"/([1-9][0-9]*)/(04[0-7]{4})/([0-9]+)/([0-9]+)/([^/]+)//", line)
        if entry:
            inode, mode, uid, gid, name = entry.groups()
            if name not in (".", "..", ".nagi-files"):
                result[name] = Ext4Directory(int(inode), int(mode, 8), int(uid), int(gid))
    return result


def read_files_inodes(image: Path, parents: tuple[str, ...]) -> FilesInodeView:
    """Read the Files root identity and directory inodes from a fresh copy."""
    with tempfile.TemporaryDirectory(prefix="minagi-files-") as directory:
        scratch = Path(directory) / "data.raw"
        shutil.copyfile(image, scratch)
        fsck = subprocess.run(["e2fsck", "-fy", str(scratch)], capture_output=True, text=True)
        if fsck.returncode > 1 or repairs(fsck.stdout):
            raise DataError("Files inode readback requires an undamaged ext4 image")

        filesystem_uuid = read_files_volume_id(scratch)

        profiles = ext4_child_directories(scratch, "/profile-files-v1")
        if len(profiles) != 1:
            raise DataError("Files inode readback requires exactly one development profile")
        profile = next(iter(profiles))
        if not re.fullmatch(r"[a-zA-Z0-9_-]+", profile):
            raise DataError("unexpected Files fixture profile name")
        profile_dir = f"/profile-files-v1/{profile}"
        root_entry = ext4_child_directories(scratch, profile_dir).get("root")
        if root_entry is None:
            raise DataError("missing Files fixture root")
        root = f"{profile_dir}/root"
        result = ext4_child_directories(scratch, root)
        for parent in parents:
            if not re.fullmatch(r"[a-zA-Z0-9_-]+", parent) or parent not in result:
                raise DataError("missing Files fixture parent")
            children = ext4_child_directories(scratch, f"{root}/{parent}")
            result.update({f"{parent}/{name}": entry for name, entry in children.items()})
        inodes = {name: entry.inode for name, entry in result.items()}
        return FilesInodeView((profile, profiles[profile].inode, root_entry.inode), inodes, filesystem_uuid)


def read_data(image: Path, *, expected_identity: os.stat_result | None = None) -> DataView:
    with read_data_tree(image, expected_identity=expected_identity) as (tree, fsck_code, fixed):
        return read_tree(tree, fsck_code, fixed)


@dataclass(frozen=True)
class ProfileSettings:
    revision: int
    language: str
    notifications: bool
    model: str
    theme: str
    notification_focus: bool = False


@dataclass(frozen=True)
class SettingsReadback:
    choices: ProfileSettings
    owner_binding: tuple[bytes, ...] = field(repr=False)


def require_settings_reservation_metadata(image: Path, directory: str) -> None:
    for name in ("app-root.v2", "reservation.v1"):
        entry = subprocess.run(
            ["debugfs", "-R", f"stat {directory}/{name}", str(image)],
            check=True, capture_output=True, text=True, env={**os.environ, "LC_ALL": "C"},
        ).stdout
        mode = re.search(r"^Inode: [1-9][0-9]*\s+Type: regular\s+Mode:\s+(0[0-7]{3,4})\b", entry, re.M)
        owner = re.search(r"^User:\s+0\s+Group:", entry, re.M)
        links = re.search(r"^Links:\s+1\s+Blockcount:", entry, re.M)
        if mode is None or int(mode[1], 8) & 0o777 != 0o600 or owner is None or links is None:
            raise DataError("invalid Settings reservation file metadata")


def read_profile_settings(image: Path) -> SettingsReadback:
    app_root = None

    def observe_app_root(copy: Path) -> None:
        nonlocal app_root
        directory = "/profile-settings-v1"
        profiles = ext4_child_directories(copy, directory)
        if len(profiles) != 1:
            raise DataError("Settings readback requires exactly one development profile")
        profile = next(iter(profiles))
        if not re.fullmatch(r"profile_[a-zA-Z0-9_-]{1,128}", profile):
            raise DataError("invalid Settings owner binding")
        profile_root = f"{directory}/{profile}"
        require_settings_reservation_metadata(copy, profile_root)
        app_root = ext4_child_directories(copy, profile_root).get("app-root")

    with read_data_tree(image, validate_image=observe_app_root) as (tree, _fsck_code, fixed):
        if fixed:
            raise DataError("Settings readback requires undamaged Data")
        observed = profile_settings_from_tree(tree)
        if app_root is None or app_root.inode != int(observed.owner_binding[8], 16):
            raise DataError("Settings owner app-root inode does not match its reservation")
        uid, gid = (int(field, 16) for field in observed.owner_binding[5:7])
        if (app_root.uid, app_root.gid, app_root.mode & 0o777) != (uid, gid, 0o700):
            raise DataError("Settings owner app-root permissions do not match its reservation")
        return observed


def profile_settings_from_tree(tree: Path) -> SettingsReadback:
    root = tree / "profile-settings-v1"
    profiles = sorted(path for path in root.iterdir() if path.is_dir()) if root.is_dir() else []
    if len(profiles) != 1:
        raise DataError("Settings readback requires exactly one development profile")
    profile = profiles[0]
    marker = profile / "app-root.v2"
    objects = profile / "objects"
    if any(path.is_symlink() for path in (root, profile, marker, objects)) or not marker.is_file():
        raise DataError("missing Settings owner binding")
    with marker.open("rb") as stream:
        binding = stream.read(1025)
    if not SETTINGS_OWNER_BINDING.fullmatch(binding):
        raise DataError("invalid Settings owner binding")
    fields = tuple(binding.splitlines())
    if fields[2] != profile.name.encode() or any(int(fields[i], 16) == 0 for i in (1, 7, 8)):
        raise DataError("invalid Settings owner binding")
    reservation = profile / "reservation.v1"
    if reservation.is_symlink() or not reservation.is_file():
        raise DataError("missing Settings object reservation")
    expected_reservation = b"\n".join((b"NAGI-SETTINGS-PROFILE-1", *fields[1:4], fields[7], b""))
    with reservation.open("rb") as stream:
        if stream.read(len(expected_reservation) + 1) != expected_reservation:
            raise DataError("Settings object reservation does not match its owner binding")
    snapshot = objects / f"snapshot-{fields[7].decode('ascii')}"
    if snapshot.is_symlink() or not snapshot.is_file():
        raise DataError("Settings owner snapshot missing")
    maximum = SNAPSHOT_HEADER.size + SETTINGS_HEADER.size + MAX_SETTINGS_PAYLOAD_BYTES
    with snapshot.open("rb") as stream:
        stored = stream.read(maximum + 1)
    if not (SNAPSHOT_HEADER.size + SETTINGS_HEADER.size <= len(stored) <= maximum):
        raise DataError("invalid Settings snapshot size")
    outer_magic, revision, length = SNAPSHOT_HEADER.unpack_from(stored)
    magic, inner_revision, size, checksum = SETTINGS_HEADER.unpack_from(stored, SNAPSHOT_HEADER.size)
    payload = stored[SNAPSHOT_HEADER.size + SETTINGS_HEADER.size:]
    if (outer_magic != SNAPSHOT_MAGIC or revision == 0 or revision != inner_revision
            or length != SETTINGS_HEADER.size + len(payload) or magic != SETTINGS_MAGIC
            or size != len(payload)):
        raise DataError("invalid Settings snapshot envelope")
    crc = 0xffffffff
    for byte in payload:
        crc ^= byte
        for _ in range(8):
            crc = (crc >> 1) ^ (0x82f63b78 if crc & 1 else 0)
    if (crc ^ 0xffffffff) != checksum:
        raise DataError("invalid Settings snapshot checksum")
    try:
        values = json.loads(payload.decode("utf-8"))
    except ValueError as error:
        raise DataError("invalid Settings payload") from error
    if not isinstance(values, dict) or type(values.get("schema")) is not int or values["schema"] != 1:
        raise DataError("invalid Settings payload schema")
    language, theme = values.get("locale"), values.get("theme")
    notifications = values.get("notifications_enabled", False)
    notification_focus = values.get("notification_focus", False)
    model = values.get("model_preference", "automatic")
    if (language not in ("en-US", "ja-JP") or theme not in ("light", "dark")
            or type(notifications) is not bool or type(notification_focus) is not bool
            or model not in ("automatic", "standard", "lite")):
        raise DataError("invalid Settings choice values")
    choices = ProfileSettings(revision, language, notifications, model, theme, notification_focus)
    return SettingsReadback(choices, fields)


def repairs(report: str) -> list[str]:
    """What e2fsck fixed beyond replaying the journal and tidying up.

    After a guest is switched off, e2fsck -f always replays the journal and
    corrects the free block and inode counts in the superblock, and it may
    offer to shorten extent trees ("Optimize?"); none of that is damage.
    Anything else it answered "yes" to is. A problem's text can run over
    several lines before its question.
    """
    found, problem = [], []
    for line in (line.strip() for line in report.splitlines()):
        if not line or line.startswith("Pass "):
            problem = []
            continue
        problem.append(line)
        if "? yes" in line:
            text = " ".join(problem)
            problem = []
            if "count wrong" not in text and "Optimize?" not in text:
                found.append(text)
    return found


def read_tree(tree: Path, fsck: int, fixed: list[str]) -> DataView:
    """Build the view from the files debugfs copied out of Data."""
    view = DataView(fsck=fsck, repairs=fixed)
    for path in sorted(tree.glob("profile-notes-v1/*/objects/*")):
        if path.name.startswith("."):
            continue
        for object_id, note in parse_notes(path.read_bytes()):
            current = view.notes.get(object_id)
            if current is None or note.revision >= current.revision:
                view.notes[object_id] = note
            view.history.setdefault(object_id, []).append(note)
    for revisions in view.history.values():
        revisions.sort(key=lambda note: note.revision)
    snapshots = sorted(tree.glob("profile-calendar-v1/*/objects/snapshot-*"),
                       key=lambda path: path.stat().st_mtime)
    if snapshots:
        view.calendar = snapshots[-1].read_bytes()
    for root in tree.glob("profile-files-v1/*/root"):
        view.files |= {path.name for path in root.iterdir() if path.name != ".nagi-files"}
        trash = root / ".nagi-files" / "trash"
        if trash.is_dir():
            view.trash |= {path.name for path in trash.iterdir()}
    return view
