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

    def note(self, title: str) -> Note | None:
        matches = [note for note in self.notes.values() if note.title == title]
        return matches[0] if len(matches) == 1 else None

    def revisions(self, title: str) -> list[Note]:
        """Every saved revision of the one note whose newest title is title."""
        matches = [key for key, note in self.notes.items() if note.title == title]
        return self.history[matches[0]] if len(matches) == 1 else []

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
        fsck = subprocess.run(["e2fsck", "-fy", str(copy)], capture_output=True).returncode
        if fsck > 1:
            raise DataError(f"e2fsck reported damage it could not fully repair (exit {fsck})")
        tree = scratch / "tree"
        tree.mkdir()
        subprocess.run(["debugfs", "-R", f"rdump / {tree}", str(copy)],
                       check=True, capture_output=True)
        view = DataView(fsck=fsck)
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
