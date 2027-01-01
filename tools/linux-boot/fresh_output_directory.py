"""Create and clean up output directories owned by one helper invocation."""

from __future__ import annotations

from contextlib import contextmanager
import shutil
import stat
from pathlib import Path
from typing import Iterator


def require_absent(path: Path) -> None:
    """Reject any existing directory entry, including a dangling symlink."""
    path = Path(path)
    try:
        path.lstat()
    except FileNotFoundError:
        return
    raise FileExistsError(f"output path already exists: {path}")


@contextmanager
def fresh_output_directory(path: Path) -> Iterator[Path]:
    """Remove a newly-created output directory if its operation fails."""
    path = Path(path)
    require_absent(path)
    path.mkdir(mode=0o700)
    try:
        owned = path.lstat()
    except BaseException as error:
        try:
            path.rmdir()
        except OSError as cleanup_error:
            error.add_note(f"could not remove newly created output directory: {cleanup_error}")
        raise

    try:
        yield path
    except BaseException as error:
        try:
            current = path.lstat()
        except FileNotFoundError:
            pass
        except OSError as cleanup_error:
            error.add_note(f"could not inspect failed output directory: {cleanup_error}")
        else:
            still_owned = (
                stat.S_ISDIR(current.st_mode)
                and current.st_dev == owned.st_dev
                and current.st_ino == owned.st_ino
            )
            if still_owned:
                try:
                    shutil.rmtree(path)
                except OSError as cleanup_error:
                    error.add_note(f"could not remove partial output directory: {cleanup_error}")
            else:
                error.add_note("output path changed during the operation; replacement left untouched")
        raise
