"""Prepare a stopped, synthetic Files Data copy for Home search acceptance."""

import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tempfile

from main_image_data import DataError, SNAPSHOT_MAGIC, parse_notes
from run_main_image_scenarios import debugfs, files_root, offline_fsck

QUERY = "crosscheck"
DIRECTORY = f"{QUERY}-dir"
NOTE_TITLE = f"{QUERY}-note"
NOTE_BODY = "Home Notes witness body"
NOTES_INDEX_MARKER = ".notes-index-initialized-v1"
FILE_BODIES = {
    f"{QUERY}.txt": b"Home file preview fixture\n",
    f"{DIRECTORY}/first-page.txt": b"Home folder first page fixture\n",
}


def directory_entries(image, directory):
    entries = {}
    for line in debugfs(image, f"ls -p {directory}").splitlines():
        entry = re.fullmatch(r"/[1-9][0-9]*/([0-7]{6})/([0-9]+)/([0-9]+)/([^/]+)/[0-9]*/", line)
        if entry is None:
            continue
        mode, uid, gid, name = entry.groups()
        if name in entries:
            raise DataError("duplicate Files fixture entry")
        entries[name] = (mode, uid, gid)
    if "." not in entries or ".." not in entries:
        raise DataError("missing Files fixture directory")
    return entries


def image_file(image, path):
    return subprocess.run(
        ["debugfs", "-R", f"cat {path}", str(image)],
        check=True, capture_output=True, timeout=20,
    ).stdout


def require_notes_witness(image, profile):
    root = f"/profile-notes-v1/{profile}"
    root_entries = directory_entries(image, root)
    reservation = root_entries.get("reservation.v1")
    objects_entry = root_entries.get("objects")
    if (reservation is None or reservation[:2] != ("100600", "0")
            or objects_entry is None or not objects_entry[0].startswith("04")):
        raise DataError("missing same-profile Notes owner reservation")
    identity = re.fullmatch(
        rb"NAGI-NOTES-PROFILE-2\n([0-9a-f]{16})\n" + re.escape(profile.encode("ascii"))
        + rb"\n[A-Za-z0-9_.:-]{1,128}\n([0-9a-f]{16})\n",
        image_file(image, f"{root}/reservation.v1"),
    )
    if identity is None or any(int(value, 16) == 0 for value in identity.groups()):
        raise DataError("invalid same-profile Notes owner reservation")

    objects = f"{root}/objects"
    entries = directory_entries(image, objects)
    marker = entries.get(NOTES_INDEX_MARKER)
    if marker is None or not marker[0].startswith("10"):
        raise DataError("missing same-profile Notes index marker")
    object_name = image_file(image, f"{objects}/{NOTES_INDEX_MARKER}")
    if object_name != identity[2]:
        raise DataError("same-profile Notes index marker differs from its reservation")
    name = object_name.decode("ascii")
    index = entries.get(name)
    if index is None or not index[0].startswith("10"):
        raise DataError("missing same-profile Notes index snapshot")
    snapshot = image_file(image, f"{objects}/{name}")
    if not snapshot.startswith(SNAPSHOT_MAGIC):
        raise DataError("invalid same-profile Notes snapshot envelope")
    # parse_notes validates and returns each object's revisions in owner order.
    latest = dict(parse_notes(snapshot))
    live = [note for note in latest.values() if not note.deleted]
    if len(live) != 1 or (live[0].title, live[0].body) != (NOTE_TITLE, NOTE_BODY):
        raise DataError("expected one live Notes fixture with the fixed title and body")


def seed_home_search_files(source: Path, output: Path) -> None:
    """Copy a stopped one-Profile development image and add two fixed file witnesses.

    Before stopping, the caller saves the fixed document through Notes and
    creates DIRECTORY through Files, both in the same synthetic Profile.
    A subsequent normal Files search issues the durable IDs for the witnesses.
    """
    if os.path.lexists(output):
        raise FileExistsError(output)
    if not stat.S_ISREG(source.lstat().st_mode):
        raise DataError("Files fixture input must be a regular image file")
    with tempfile.TemporaryDirectory(prefix="home-search-", dir=output.parent) as scratch:
        scratch = Path(scratch)
        staged = scratch / "data.raw"
        shutil.copyfile(source, staged)
        staged.chmod(0o600)
        if offline_fsck(staged, "before Home search fixture preparation"):
            raise DataError("damaged Data before Home search fixture preparation")
        root, _, _ = files_root(staged)
        if not re.fullmatch(r"/profile-files-v1/profile_[A-Za-z0-9_-]{1,128}/root", root):
            raise DataError("invalid Home search Files fixture root")
        profile = root.rsplit("/", 2)[1]
        profiles = directory_entries(staged, "/profile-notes-v1")
        if set(profiles) - {".", ".."} != {profile} or not profiles[profile][0].startswith("04"):
            raise DataError("expected one same-profile Notes root")
        require_notes_witness(staged, profile)
        root_items = directory_entries(staged, root)
        folder = root_items.get(DIRECTORY)
        if (folder is None or not folder[0].startswith("04")
                or set(directory_entries(staged, f"{root}/{DIRECTORY}")) != {".", ".."}):
            raise DataError("Home search requires an empty Files folder")
        _, uid, gid = folder
        if f"{QUERY}.txt" in root_items:
            raise DataError("the Home search preview fixture already exists")

        body = scratch / "witness.txt"
        for path, text in FILE_BODIES.items():
            file = f"{root}/{path}"
            body.write_bytes(text)
            debugfs(staged, f'write "{body}" {file}', f"sif {file} uid {uid}",
                    f"sif {file} gid {gid}", f"sif {file} mode 0100600", write=True)
            entries = directory_entries(staged, file.rsplit("/", 1)[0])
            actual = image_file(staged, file)
            if entries.get(Path(path).name) != ("100600", uid, gid) or actual != text:
                raise DataError("Home search fixture did not persist with the expected owner and content")
        if offline_fsck(staged, "after Home search fixture preparation"):
            raise DataError("damaged Data after Home search fixture preparation")
        os.link(staged, output)
