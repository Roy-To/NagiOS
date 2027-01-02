"""Check saved Files identity, search replies and a refused Notes save.

One synthetic Data copy is used for four boots. The stopped image is read and
prepared with the e2fsprogs tools only; the guest gets no extra permission.

The product registers its first owner and has no way to add a second Profile.
The directory laid beside the real one is therefore not a Profile, and its
check counts for neither M19.02 nor M23.06.
"""

from __future__ import annotations

import hashlib
import re
import struct
import subprocess
import tempfile
import time
from pathlib import Path
from typing import Callable

from home_search_frames import CANVAS, DANGER, PRIMARY, SURFACE, load_glyphs, matches_text, text_pixels
from main_image_data import (
    DataError, INDEX_RECORD_HEADER, MAX_NOTE_REVISIONS, Note, PROFILE_NOTES_MAGIC,
    SNAPSHOT_HEADER, SNAPSHOT_MAGIC, parse_notes, read_data, read_data_tree, read_files_volume_id,
)
from run_main_image_flow import DISPLAY_READY, FlowError, Guest, l9_surface_pixels, next_app
from run_main_image_scenarios import (
    FILES_PUBLIC_CHECKS, Scenario, debugfs, files_ascii_glyphs, files_search_prompt, files_search_reply,
    free_blocks, free_blocks_after_run, offline_fsck,
)

PHASES = ("create", "change", "no_space", "space_freed")
MEDIA = ["system", "data"]
CHECKS = FILES_PUBLIC_CHECKS["saved-work"]
FRAMES = (
    "created-match", "change-prompt", "moved-match", "old-name", "neighbour-name",
    "unknown-name", "save-refused",
)

SPACE = ("Notes store bytes", "free bytes before the save", "free bytes after the refused save")

# Published with the result, whatever it is.
NOT_COVERED = ("M19.02 M23.06 no leak from a second registered Profile",)

PARENT, TWIN, SOURCE, MOVED = "a-dest", "b-twin", "z-source", "z-kept"
HIDDEN, UNKNOWN = "m23-hidden", "m23-absent"
NEIGHBOUR = "profile_neighbour"  # A directory only; no such Profile is registered.
TITLE, BODY, TYPED, AFTER = "kept note", "kept body", " then more", " saved later"

# A save writes the whole Notes history to a new file before it replaces the
# old one. With less free space than that, only the save fails: the boot still
# has megabytes, and a start at 0 free blocks is another check (#1119).
HISTORY_BYTES = 6 * 1024 * 1024
FREE_BYTES = 4 * 1024 * 1024

IDENTITY_ATTRIBUTE = "trusted.nagi.files.identity"
WARNINGS = {
    "en": ("No save was confirmed; current input", "remains on screen"),
    "ja": ("保存未確認 入力は画面に保持",),
}


def save_refused_visible(frame: bytes, locale: str, text: str) -> bool:
    """The field still holds the typed text, with the warning under it."""
    pixel = l9_surface_pixels(frame)
    if pixel is None:
        return False
    glyphs = load_glyphs()

    def shown(lines: tuple[str, ...], color: bytes) -> list[int]:
        # Notes text starts at x=28 on the 320x200 surface, 14 pixels a line.
        return [top for top in range(192 - 14 * (len(lines) - 1)) if all(
            matches_text(pixel, glyphs, 28, top + 14 * row, line, color)
            for row, line in enumerate(lines))]

    drafts, warnings = shown((text,), PRIMARY), shown(WARNINGS[locale], DANGER)
    if len(drafts) != 1 or len(warnings) != 1 or drafts[0] >= warnings[0]:
        return False
    # Only the caret may follow the text, so a longer text is not accepted.
    end = 28 + text_pixels(glyphs, text)[0]
    return all(pixel(x, y) in (CANVAS, SURFACE)
               for y in range(drafts[0], drafts[0] + 9) for x in range(end + 2, end + 9))


def parse_identity(listing: str) -> str | None:
    """Read the owner's 17-byte Files identity from a debugfs ea_get -x reply."""
    found = re.search(rf"^{re.escape(IDENTITY_ATTRIBUTE)} \((\d+)\) =((?: [0-9a-f]{{2}})+)\s*$",
                      listing, re.M)
    if found is None:
        return None
    raw = bytes.fromhex(found[2])
    if int(found[1]) != 17 or len(raw) != 17 or raw[0] != 1 or not any(raw[1:]):
        raise DataError("invalid durable Files identity")
    return raw[1:].hex()


def read_identities(image: Path, profile: str, paths: tuple[str, ...]) -> dict[str, str | None]:
    """Durable IDs by path, read on a journal-replayed copy of Data."""
    root = f"/profile-files-v1/{profile}/root"
    found: dict[str, str | None] = {}

    def read(copy: Path) -> None:
        for path in paths:
            reply = debugfs(copy, f'ea_get -x "{root}/{path}" {IDENTITY_ATTRIBUTE}')
            if "File not found" in reply:
                raise DataError(f"Files fixture {path} is missing from Data")
            found[path] = parse_identity(reply)

    with read_data_tree(image, validate_image=read):
        pass
    return found


def wait_for_identities(image: Path, paths: tuple[str, ...],
                        timeout: float = 30.0) -> None:
    """Wait until the index pass after a search has given every path an ID."""
    deadline = time.monotonic() + timeout
    while True:
        try:
            if all(read_identities(image, live_profile(image), paths).values()):
                return
        except DataError:
            pass  # A copy taken while the guest writes can be caught half-way.
        if time.monotonic() >= deadline:
            raise FlowError("the search index gave no durable Files IDs")
        time.sleep(1.0)


def live_profile(image: Path) -> str:
    """The registered Profile of a running guest, read on a replayed copy."""
    found = []
    with read_data_tree(image, validate_image=lambda copy: found.append(only_profile(copy))):
        pass
    return found[0]


def only_profile(image: Path) -> str:
    """Name of the one registered Profile; the added neighbour does not count."""
    names = re.findall(r"^/[1-9]\d*/04[0-7]{4}/\d+/\d+/(profile_[A-Za-z0-9_-]{1,128})//$",
                       debugfs(image, "ls -p /profile-files-v1"), re.M)
    names = [name for name in names if name != NEIGHBOUR]
    if len(names) != 1:
        raise DataError("expected one registered Files Profile")
    return names[0]


def block_size(image: Path) -> int:
    header = subprocess.run(["dumpe2fs", "-h", str(image)], capture_output=True, text=True,
                            check=True).stdout
    return int(re.search(r"^Block size:\s+(\d+)", header, re.M).group(1))


def require_sound(image: Path, when: str) -> None:
    if offline_fsck(image, when):
        raise DataError(f"Data was damaged {when}")


def add_neighbour(image: Path) -> None:
    """Lay an unregistered directory, holding one file, next to the real Profile."""
    require_sound(image, "before the neighbour was added")
    directory = f"/profile-files-v1/{NEIGHBOUR}"
    with tempfile.TemporaryDirectory(prefix="minagi-neighbour-") as scratch:
        body = Path(scratch) / "body"
        body.write_bytes(b"neighbour\n")
        debugfs(image, f"mkdir {directory}", f"sif {directory} mode 040700",
                f"mkdir {directory}/root", f"sif {directory}/root mode 040700",
                f'write "{body}" {directory}/root/{HIDDEN}',
                f"sif {directory}/root/{HIDDEN} mode 0100600", write=True)
    require_sound(image, "after the neighbour was added")
    if not neighbour_holds_hidden_name(image):
        raise DataError("the neighbour's file did not persist")


def neighbour_holds_hidden_name(image: Path) -> bool:
    with read_data_tree(image) as (tree, _, _):
        file = tree / "profile-files-v1" / NEIGHBOUR / "root" / HIDDEN
        return file.is_file() and file.read_bytes() == b"neighbour\n"


def longer_history(snapshot: bytes, size: int) -> bytes:
    """Repeat the newest revision of the only note until the store has size bytes.

    Every added record keeps the guest's own text. Only its revision number,
    and the digest over it, differ.
    """
    history = parse_notes(snapshot)
    if not snapshot.startswith(SNAPSHOT_MAGIC) or len({key for key, _ in history}) != 1:
        raise DataError("expected a saved history of one note")
    _, envelope_revision, _ = SNAPSHOT_HEADER.unpack_from(snapshot)
    payload = snapshot[SNAPSHOT_HEADER.size:]
    offset = len(PROFILE_NOTES_MAGIC) + 4
    for _ in history:
        object_id, revision, length = INDEX_RECORD_HEADER.unpack_from(payload, offset)
        record = payload[offset + INDEX_RECORD_HEADER.size:][:length]
        offset += INDEX_RECORD_HEADER.size + length
    header, _, body = record.partition(b"\n---\n")
    lines = header.split(b"\n")
    records, total, count = [payload[len(PROFILE_NOTES_MAGIC) + 4:]], len(payload), len(history)
    while total < size:
        revision, count = revision + 1, count + 1
        if count >= MAX_NOTE_REVISIONS:
            raise DataError("the Notes history would exceed its revision limit")
        metadata = [b"revision: %d" % revision if line.startswith(b"revision:") else line
                    for line in lines if not line.startswith(b"document-sha256:")]
        digest = hashlib.sha256(b"\n".join(metadata) + b"\n---\n" + body).hexdigest().encode()
        # The digest is the last metadata line, as the writer puts it.
        text = b"\n".join([*metadata, b"document-sha256: " + digest]) + b"\n---\n" + body
        added = INDEX_RECORD_HEADER.pack(object_id, revision, len(text)) + text
        records.append(added)
        total += len(added)
    index = PROFILE_NOTES_MAGIC + struct.pack(">I", count) + b"".join(records)
    result = SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, envelope_revision, len(index)) + index
    if [note for _, note in parse_notes(result)][:len(history)] != [note for _, note in history]:
        raise DataError("the longer Notes history changed a saved revision")
    return result


def leave_less_space_than_a_save(image: Path, profile: str) -> dict[str, int]:
    """Lengthen the saved history, then use up Data until a save cannot fit."""
    require_sound(image, "before the Notes history was lengthened")
    objects = f"/profile-notes-v1/{profile}/objects"
    with read_data_tree(image) as (tree, _, _):
        stores = [path for path in (tree / objects.lstrip("/")).iterdir()
                  if re.fullmatch(r"[0-9a-f]{16}", path.name)]
        if len(stores) != 1:
            raise DataError("expected one Notes store")
        name, snapshot = stores[0].name, longer_history(stores[0].read_bytes(), HISTORY_BYTES)
    owner = re.search(rf"^/[1-9]\d*/100600/(\d+)/(\d+)/{name}/\d+/$",
                      debugfs(image, f"ls -p {objects}"), re.M)
    if owner is None:
        raise DataError("expected a private Notes store")
    filler = f"/profile-files-v1/{NEIGHBOUR}/root/filler"
    size = block_size(image)
    with tempfile.TemporaryDirectory(prefix="minagi-space-") as scratch:
        source = Path(scratch) / "bytes"
        source.write_bytes(snapshot)
        store = f"{objects}/{name}"
        debugfs(image, f"rm {store}", f'write "{source}" {store}', f"sif {store} uid {owner[1]}",
                f"sif {store} gid {owner[2]}", f"sif {store} mode 0100600", write=True)
        require_sound(image, "after the Notes history was lengthened")
        source.write_bytes(b"Z" * (free_blocks(image) * size - FREE_BYTES))
        debugfs(image, f'write "{source}" {filler}', f"sif {filler} mode 0100600", write=True)
    require_sound(image, "after Data was filled")
    with read_data_tree(image) as (tree, _, _):
        if (tree / store.lstrip("/")).read_bytes() != snapshot:
            raise DataError("the longer Notes history did not persist")
    free = free_blocks(image) * size
    if not FREE_BYTES // 2 < free <= FREE_BYTES:
        raise DataError(f"Data has {free} free bytes instead of about {FREE_BYTES}")
    return {SPACE[0]: len(snapshot), SPACE[1]: free}


def remove_filler(image: Path) -> None:
    require_sound(image, "while it had little space")
    debugfs(image, f"rm /profile-files-v1/{NEIGHBOUR}/root/filler", write=True)
    require_sound(image, "after space was freed")
    if free_blocks(image) * block_size(image) < 2 * HISTORY_BYTES:
        raise DataError("freeing space left too little for a save")


def saved_revisions(image: Path) -> list[Note]:
    view = read_data(image)
    if view.repairs or len(view.history) != 1:
        raise DataError("expected undamaged Data with one note")
    return next(iter(view.history.values()))


def public_evidence(recorded: object) -> dict[str, object] | None:
    """The boot media, screen digests and sizes for the receipt, or None if invalid."""
    if not isinstance(recorded, dict):
        return None
    media, frames, space = (recorded.get(name) for name in (
        "Saved work boot media", "Saved work frames", "Notes save space"))
    if (media != {phase: MEDIA for phase in PHASES}
            or not isinstance(frames, dict) or frames.keys() != set(FRAMES)
            or any(not isinstance(digest, str) or not re.fullmatch(r"[0-9a-f]{64}", digest)
                   for digest in frames.values())
            or not isinstance(space, dict) or space.keys() != set(SPACE)
            or any(type(size) is not int or size < 0 for size in space.values())
            or max(space[SPACE[1]], space[SPACE[2]]) >= space[SPACE[0]]):
        return None
    return {"boot_media": media, "frame_sha256": frames, "save_space": space}


def saved_work(s: Scenario) -> dict[str, bool]:
    if s.locale != "en":
        raise FlowError("saved work uses the existing English Files pixel witnesses")
    glyphs = files_ascii_glyphs()
    media: dict[str, list[str]] = {}
    frames: dict[str, str] = {}

    def require(guest: Guest, stage: str, predicate: Callable[[bytes], bool]) -> None:
        try:
            frame = s.shot(guest, stage, "Saved work evidence", expected_frame=predicate)
        except FlowError as error:
            raise FlowError(f"missing saved work evidence at {stage}") from error
        if stage in FRAMES:
            frames[stage] = hashlib.sha256(frame).hexdigest()

    def session(phase: str, act: Callable[[Guest], None]) -> None:
        guest = s.boot()
        try:
            media[phase] = guest.boot_media(s.bundle)
            if phase == "create":
                s.register(guest)
            else:
                guest.wait_for(DISPLAY_READY, 120)
            s.unlock(guest, f"{phase}-unlock")
            act(guest)
        finally:
            guest.stop()
        if guest.process.returncode != 0:
            raise FlowError(f"{phase} did not stop cleanly (exit {guest.process.returncode})")
        s.verify_data_identity()

    def open_files(guest: Guest, phase: str) -> None:
        guest.keys("tab")  # From the default Notes tile to Calendar.
        guest.pause()
        next_app(guest)
        s.shot(guest, f"{phase}-files", "Files opened")

    def submit(guest: Guest, query: str) -> None:
        guest.keys("f3")
        guest.pause()
        guest.type(query)
        guest.pause()
        guest.keys("ret")

    def allow(guest: Guest, query: str, stage: str) -> None:
        submit(guest, query)
        require(guest, stage, files_search_prompt)
        guest.keys("tab")
        require(guest, stage + "-allow", lambda frame: files_search_prompt(frame, allow_focused=True))
        guest.keys("ret")
        require(guest, stage + "-closed", lambda frame: (
            l9_surface_pixels(frame) is not None and not files_search_prompt(frame)
            and not files_search_prompt(frame, allow_focused=True)))

    def search(guest: Guest, query: str, stage: str, target: str | None = None) -> None:
        submit(guest, query)
        # F3 closes the earlier reply, so it cannot be taken for this one.
        require(guest, stage, lambda frame: files_search_reply(frame, glyphs, target=target))

    def create(guest: Guest) -> None:
        guest.keys("ret")  # Notes
        s.shot(guest, "notes", "Notes opened")
        s.note(guest, TITLE, BODY, first=True)
        s.shot(guest, "notes-saved", "Note saved")
        guest.keys("esc")
        guest.pause()
        open_files(guest, "create")
        for name in (PARENT, TWIN):
            guest.keys("n")
            guest.pause()
            guest.type(name)
            guest.keys("ret")
            guest.pause()
        guest.keys("end")
        guest.pause()
        guest.keys("d")
        s.shot(guest, "twin-duplicated", "Folder duplicated")
        guest.keys("n")
        guest.pause()
        guest.type(SOURCE)
        guest.keys("ret")
        s.shot(guest, "source-created", "Folder to rename and move created")
        allow(guest, SOURCE, "create-prompt")
        search(guest, SOURCE, "created-match", SOURCE)
        wait_for_identities(s.data, first_paths)

    def change(guest: Guest) -> None:
        open_files(guest, "change")
        guest.keys("end")  # The source sorts last in the fresh root listing.
        guest.pause()
        guest.keys("f2")
        guest.pause()
        s.replace(guest, SOURCE, MOVED)
        guest.keys("ret")
        s.shot(guest, "renamed", "Folder renamed")
        guest.keys("end")
        guest.pause()
        guest.keys("m")
        guest.pause()
        guest.type(PARENT)
        guest.keys("ret")
        s.shot(guest, "moved", "Folder moved")
        allow(guest, MOVED, "change-prompt")
        search(guest, MOVED, "moved-match", f"{PARENT}/{MOVED}")
        search(guest, SOURCE, "old-name")
        search(guest, HIDDEN, "neighbour-name")
        search(guest, UNKNOWN, "unknown-name")

    def edit_body(guest: Guest, text: str) -> None:
        guest.keys("ret")  # Notes, with the only note selected.
        s.shot(guest, "notes-reopened", "Saved note opened")
        guest.keys("tab")
        guest.pause()
        guest.type(text)
        guest.keys("ret")

    def refuse(guest: Guest) -> None:
        edit_body(guest, TYPED)
        require(guest, "save-refused",
                lambda frame: save_refused_visible(frame, s.locale, BODY + TYPED))

    def save_again(guest: Guest) -> None:
        edit_body(guest, AFTER)
        s.shot(guest, "saved-again", "Note saved after space was freed")

    twin_copy = f"{TWIN} copy"
    first_paths = (PARENT, TWIN, twin_copy, SOURCE)
    session("create", create)
    profile = only_profile(s.data)
    before = read_identities(s.data, profile, first_paths)
    volume = read_files_volume_id(s.data)
    add_neighbour(s.data)

    session("change", change)
    moved_path = f"{PARENT}/{MOVED}"
    after = read_identities(s.data, profile, (PARENT, TWIN, twin_copy, moved_path))
    with read_data_tree(s.data) as (tree, _, _):
        root = tree / "profile-files-v1" / profile / "root"
        relocated = not (root / SOURCE).exists() and not (root / MOVED).exists()
    same_volume = read_files_volume_id(s.data) == volume
    if not neighbour_holds_hidden_name(s.data):
        raise DataError("the neighbour's file was lost")
    if not all(before.values()):
        raise DataError("a Files fixture has no durable ID")

    s.info["Notes save space"] = space = leave_less_space_than_a_save(s.data, profile)
    revisions = saved_revisions(s.data)
    session("no_space", refuse)
    after_refusal = saved_revisions(s.data)
    remaining = free_blocks_after_run(s.data) * block_size(s.data)
    space[SPACE[2]] = remaining
    if remaining >= space[SPACE[0]]:
        raise DataError("Data had room for the save that should not fit")

    remove_filler(s.data)
    session("space_freed", save_again)
    final = saved_revisions(s.data)

    def digests(notes: list[Note]) -> list[str | None]:
        return [note.stored_record_sha256 for note in notes]

    if any(media.get(phase) != MEDIA for phase in PHASES) or frames.keys() != set(FRAMES):
        raise FlowError("saved work evidence is incomplete")
    s.info["Saved work boot media"] = media
    s.info["Saved work frames"] = frames
    ids = [before[path] for path in first_paths]
    return dict(zip(CHECKS, (
        relocated and same_volume and after[moved_path] == before[SOURCE]
        and all(after[path] == before[path] for path in (PARENT, TWIN, twin_copy)),
        len(set(ids)) == len(ids),
        # A missing screen stops the scenario before this point.
        True,
        True,
        # The whole screen is the same, so no count or message tells them apart.
        frames["neighbour-name"] == frames["unknown-name"],
        True,
        digests(after_refusal) == digests(revisions) and revisions[-1].body == BODY,
        digests(final)[:len(revisions)] == digests(revisions) and len(final) > len(revisions)
        and final[-1].title == TITLE and final[-1].body == BODY + AFTER
        and not final[-1].deleted,
    ), strict=True))
