"""Prepare a stopped, synthetic Files Data copy for Home search acceptance."""

import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tempfile

from main_image_data import DataError
from run_main_image_scenarios import debugfs, files_root, offline_fsck

QUERY = "crosscheck"
DIRECTORY = f"{QUERY}-dir"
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


def seed_home_search_files(source: Path, output: Path) -> None:
    """Copy a stopped one-Profile development image and add two fixed file witnesses.

    The caller creates DIRECTORY through Files before stopping the guest.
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
            actual = subprocess.run(
                ["debugfs", "-R", f"cat {file}", str(staged)],
                check=True, capture_output=True, timeout=20,
            ).stdout
            if entries.get(Path(path).name) != ("100600", uid, gid) or actual != text:
                raise DataError("Home search fixture did not persist with the expected owner and content")
        if offline_fsck(staged, "after Home search fixture preparation"):
            raise DataError("damaged Data after Home search fixture preparation")
        os.link(staged, output)
