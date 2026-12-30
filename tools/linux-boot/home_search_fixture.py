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
FIRST_PAGE_FILE = "page1.txt"
NOTE_TITLE = f"{QUERY}-note"
NOTE_BODY = "Home Notes witness body"
NOTES_INDEX_MARKER = ".notes-index-initialized-v1"
FILE_BODIES = {
    f"{QUERY}.txt": b"Home file preview fixture\n",
    f"{DIRECTORY}/{FIRST_PAGE_FILE}": b"Home folder first page fixture\n",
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


def owner_record(image, directory, name, label):
    entry = directory_entries(image, directory).get(name)
    path = f"{directory}/{name}"
    if entry is None or entry[:2] != ("100600", "0"):
        raise DataError(f"missing private {label} owner reservation")
    if re.search(r"^Links:\s+1\s+Blockcount:", debugfs(image, f"stat {path}"), re.M) is None:
        raise DataError(f"expected single-link {label} owner reservation")
    return image_file(image, path)


def require_notes_witness(image, file_root, profile):
    # Compare the scope recorded by the two owners, not just the directory name.
    scope = (rb"([0-9a-f]{16})\n" + re.escape(profile.encode("ascii"))
             + rb"\n([A-Za-z0-9_.:-]{1,128})\n")
    files = re.fullmatch(
        rb"NAGI-FILES-PROFILE-2\n" + scope + rb"[0-9a-f]{16}\n[0-9a-f]{64}\n",
        owner_record(image, file_root.rsplit("/", 1)[0], "files-root.v2", "Files"),
    )
    if files is None:
        raise DataError("invalid Files owner reservation")

    root = f"/profile-notes-v1/{profile}"
    notes_parent = directory_entries(image, "/").get("profile-notes-v1")
    notes_profile = directory_entries(image, "/profile-notes-v1")
    if set(notes_profile) - {".", ".."} != {profile}:
        raise DataError("expected one same-profile Notes root")
    objects_entry = directory_entries(image, root).get("objects")
    if any(entry is None or entry[:2] != ("040700", "0")
           for entry in (notes_parent, notes_profile.get(profile), objects_entry)):
        raise DataError("expected a private Notes directory")
    identity = re.fullmatch(
        rb"NAGI-NOTES-PROFILE-2\n" + scope + rb"([0-9a-f]{16})\n",
        owner_record(image, root, "reservation.v1", "Notes"),
    )
    if identity is None or int(identity[1], 16) == 0 or int(identity[3], 16) == 0:
        raise DataError("invalid same-profile Notes owner reservation")
    if files.groups() != identity.groups()[:2]:
        raise DataError("Files and Notes owner scope differs")

    objects = f"{root}/objects"
    entries = directory_entries(image, objects)
    marker = entries.get(NOTES_INDEX_MARKER)
    if marker is None or not marker[0].startswith("10"):
        raise DataError("missing same-profile Notes index marker")
    object_name = image_file(image, f"{objects}/{NOTES_INDEX_MARKER}")
    if object_name != identity[3]:
        raise DataError("same-profile Notes index marker differs from its reservation")
    name = object_name.decode("ascii")
    index = entries.get(name)
    if index is None or not index[0].startswith("10"):
        raise DataError("missing same-profile Notes index snapshot")
    snapshot = image_file(image, f"{objects}/{name}")
    if not snapshot.startswith(SNAPSHOT_MAGIC):
        raise DataError("invalid same-profile Notes snapshot envelope")
    # Readback checks the saved records and digests. Guest acceptance must
    # still open the store through the real Notes app and owner.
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
        require_notes_witness(staged, root, profile)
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
