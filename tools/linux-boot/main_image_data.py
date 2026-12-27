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

import re
import shutil
import struct
import subprocess
import tempfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

NOTES_HEADER = re.compile(rb"---\nnagi-notes-version: \d+\n(.*?)\n---\n", re.S)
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


def parse_notes(payload: bytes) -> list[tuple[str, Note]]:
    """Every revision record in a Notes object file, oldest first."""
    records = []
    for match in NOTES_HEADER.finditer(payload):
        fields = dict(line.split(": ", 1) for line in match.group(1).decode().splitlines()
                      if ": " in line)
        length = int(fields["body-byte-length"])
        body = payload[match.end():match.end() + length].decode()
        title = fields["title"]
        if title.startswith('"') and title.endswith('"'):
            title = title[1:-1]
        records.append((fields["object-id"], Note(
            title=title, body=BLOCK_ID.sub("", body).strip("\n"),
            deleted=fields["deleted"] == "true", revision=int(fields["revision"]),
        )))
    return records


def read_data(image: Path) -> DataView:
    with tempfile.TemporaryDirectory(prefix="minagi-data-") as scratch:
        scratch = Path(scratch)
        copy = scratch / "data.raw"
        shutil.copyfile(image, copy)
        # 0: clean, 1: journal replayed or fixed. Anything higher is damage.
        fsck = subprocess.run(["e2fsck", "-fy", str(copy)], capture_output=True, text=True)
        if fsck.returncode > 1:
            raise DataError(f"e2fsck reported damage it could not fully repair "
                            f"(exit {fsck.returncode})")
        tree = scratch / "tree"
        tree.mkdir()
        try:
            subprocess.run(["debugfs", "-R", f"rdump / {tree}", str(copy)],
                           check=True, capture_output=True)
            return read_tree(tree, fsck.returncode, repairs(fsck.stdout))
        except (subprocess.CalledProcessError, UnicodeDecodeError, KeyError, ValueError) as error:
            # A copy taken while the guest writes can hold a half-written record.
            raise DataError(f"could not read the saved data: {error}") from error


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
