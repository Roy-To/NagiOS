"""Create and clean up output directories owned by one helper invocation."""

from __future__ import annotations

from contextlib import contextmanager
import errno
import os
import secrets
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


def _same_directory(current: os.stat_result, owned: os.stat_result) -> bool:
    return (
        stat.S_ISDIR(current.st_mode)
        and current.st_dev == owned.st_dev
        and current.st_ino == owned.st_ino
    )


def _supports_fd_relative_paths() -> bool:
    return all(function in os.supports_dir_fd for function in (os.open, os.rename, os.stat, os.rmdir))


def _rename_entry(source, destination, *, src_dir_fd=None, dst_dir_fd=None) -> None:
    os.rename(source, destination, src_dir_fd=src_dir_fd, dst_dir_fd=dst_dir_fd)


def _restore_after_cleanup(
    path: Path, quarantine_name: str, parent_fd: int | None, error: BaseException
) -> None:
    """Put an unexpected or incompletely removed entry back when possible."""
    try:
        if parent_fd is None:
            path.lstat()
        else:
            os.stat(path.name, dir_fd=parent_fd, follow_symlinks=False)
    except FileNotFoundError:
        try:
            if parent_fd is None:
                path.with_name(quarantine_name).rename(path)
            else:
                _rename_entry(quarantine_name, path.name, src_dir_fd=parent_fd, dst_dir_fd=parent_fd)
        except OSError as restore_error:
            quarantine = path.with_name(quarantine_name)
            error.add_note(f"could not restore output entry from {quarantine}: {restore_error}")
    except OSError as inspect_error:
        quarantine = path.with_name(quarantine_name)
        error.add_note(f"could not check output path before restoring {quarantine}: {inspect_error}")
    else:
        quarantine = path.with_name(quarantine_name)
        error.add_note(f"output path is occupied; preserved cleanup entry at {quarantine}")


def _remove_open_directory_contents(directory_fd: int) -> None:
    """Remove children through an open directory handle, never its path name."""

    def onerror(function, name, exc_info):
        error = exc_info[1]
        if (
            function is os.rmdir
            and name == "."
            and isinstance(error, OSError)
            and error.errno == errno.EINVAL
        ):
            return
        raise error

    shutil.rmtree(".", dir_fd=directory_fd, onerror=onerror)


def _remove_quarantined_directory(
    path: Path,
    quarantine_name: str,
    parent_fd: int | None,
    owned: os.stat_result,
    error: BaseException,
) -> None:
    quarantine = path.with_name(quarantine_name)
    try:
        if parent_fd is None:
            quarantined = quarantine.lstat()
        else:
            quarantined = os.stat(quarantine_name, dir_fd=parent_fd, follow_symlinks=False)
    except FileNotFoundError:
        return
    except OSError as cleanup_error:
        error.add_note(f"could not inspect quarantined output directory: {cleanup_error}")
        _restore_after_cleanup(path, quarantine_name, parent_fd, error)
        return

    if not _same_directory(quarantined, owned):
        error.add_note("output path changed during the operation; replacement left untouched")
        _restore_after_cleanup(path, quarantine_name, parent_fd, error)
        return

    if parent_fd is not None and shutil.rmtree.avoids_symlink_attacks:
        directory_fd = None
        try:
            directory_fd = os.open(
                quarantine_name,
                os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_NOFOLLOW", 0),
                dir_fd=parent_fd,
            )
            if not _same_directory(os.fstat(directory_fd), owned):
                error.add_note("quarantined output changed before cleanup; replacement left untouched")
                _restore_after_cleanup(path, quarantine_name, parent_fd, error)
                return
            _remove_open_directory_contents(directory_fd)
        except OSError as cleanup_error:
            error.add_note(f"could not remove partial output directory: {cleanup_error}")
            _restore_after_cleanup(path, quarantine_name, parent_fd, error)
            return
        finally:
            if directory_fd is not None:
                try:
                    os.close(directory_fd)
                except OSError as cleanup_error:
                    error.add_note(f"could not close failed output directory: {cleanup_error}")

        try:
            current = os.stat(quarantine_name, dir_fd=parent_fd, follow_symlinks=False)
            if not _same_directory(current, owned):
                error.add_note("quarantined output changed during cleanup; replacement left untouched")
                _restore_after_cleanup(path, quarantine_name, parent_fd, error)
                return
            os.rmdir(quarantine_name, dir_fd=parent_fd)
        except OSError as cleanup_error:
            error.add_note(f"could not remove partial output directory: {cleanup_error}")
            _restore_after_cleanup(path, quarantine_name, parent_fd, error)
        return

    try:
        shutil.rmtree(quarantine)
    except OSError as cleanup_error:
        error.add_note(f"could not remove partial output directory: {cleanup_error}")
        _restore_after_cleanup(path, quarantine_name, parent_fd, error)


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
            if _same_directory(current, owned):
                quarantine_name = f".nagi-output-cleanup-{secrets.token_hex(16)}"
                parent_fd = None
                try:
                    if _supports_fd_relative_paths():
                        parent_fd = os.open(
                            path.parent,
                            os.O_RDONLY | getattr(os, "O_DIRECTORY", 0),
                        )
                        _rename_entry(
                            path.name,
                            quarantine_name,
                            src_dir_fd=parent_fd,
                            dst_dir_fd=parent_fd,
                        )
                    else:
                        path.rename(path.with_name(quarantine_name))
                except FileNotFoundError:
                    pass
                except OSError as cleanup_error:
                    error.add_note(f"could not quarantine partial output directory: {cleanup_error}")
                else:
                    _remove_quarantined_directory(path, quarantine_name, parent_fd, owned, error)
                finally:
                    if parent_fd is not None:
                        try:
                            os.close(parent_fd)
                        except OSError as cleanup_error:
                            error.add_note(f"could not close output parent directory: {cleanup_error}")
            else:
                error.add_note("output path changed during the operation; replacement left untouched")
        raise
