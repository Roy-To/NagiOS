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

NOTES_HEADER = re.compile(rb"---\nnagi-notes-version: \d+\n(.*?)\n---\n", re.S)
BLOCK_ID = re.compile(r"<!--nagi:block-id=[0-9a-f]+-->\n?")


class DataError(RuntimeError):
    pass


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
        found, prefix = [], start.encode()
        at = self.calendar.find(prefix)
        while at >= 0:
            if at >= 4:
                length = struct.unpack("<I", self.calendar[at - 4:at])[0]
                if len(prefix) <= length <= 4096 and at + length <= len(self.calendar):
                    found.append(self.calendar[at:at + length].decode(errors="replace"))
            at = self.calendar.find(prefix, at + 1)
        return found

    def event_count(self) -> int:
        """How many events the newest Calendar snapshot holds (0 when there is none).

        The stored object wraps the Calendar snapshot (magic NCS1, then a
        20-byte header). Reads only the start of its payload: the calendars
        (id, name, optional owner of an app id and an optional user id), then
        the event count; see write_snapshot in
        crates/nagi-calendar-core/src/snapshot_codec.rs.
        """
        start = self.calendar.find(b"NCS1")
        if start < 0 or len(self.calendar) < start + 24:
            return 0
        at = start + 20

        def u32() -> int:
            nonlocal at
            value = struct.unpack("<I", self.calendar[at:at + 4])[0]
            at += 4
            return value

        for _ in range(u32()):
            for _text in ("id", "name"):
                length = u32()
                at += length
            if self.calendar[at]:  # owner
                at += 1 + 8
                at += 1 + (8 if self.calendar[at] else 0)
            else:
                at += 1
        return u32()

    def event(self, title: str) -> bool:
        """True when the newest Calendar snapshot holds an event with this title."""
        encoded = title.encode()
        return struct.pack("<I", len(encoded)) + encoded in self.calendar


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
