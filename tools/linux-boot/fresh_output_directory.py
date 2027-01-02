"""Create and clean up output directories owned by one helper invocation."""

from __future__ import annotations

from contextlib import contextmanager
import ctypes
import errno
import os
import secrets
import shutil
import stat
import sys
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


def _open_owned_directory(path: Path) -> int | None:
    """Pin a created directory so its inode cannot be recycled during cleanup."""
    if not _supports_fd_relative_paths():
        return None
    directory_flag = getattr(os, "O_DIRECTORY", 0)
    nofollow_flag = getattr(os, "O_NOFOLLOW", 0)
    if not directory_flag or not nofollow_flag:
        return None
    return os.open(path, os.O_RDONLY | directory_flag | nofollow_flag)


def _supports_noreplace_rename() -> bool:
    libc = ctypes.CDLL(None)
    if sys.platform == "darwin":
        return hasattr(libc, "renameatx_np")
    if sys.platform.startswith("linux"):
        return hasattr(libc, "renameat2")
    return False


def _rename_entry_noreplace(source, destination, *, src_dir_fd, dst_dir_fd) -> None:
    """Atomically move a directory entry only when its destination is absent."""
    if src_dir_fd is None or dst_dir_fd is None:
        raise OSError(errno.ENOTSUP, "atomic no-replace rename unavailable")

    libc = ctypes.CDLL(None, use_errno=True)
    if sys.platform == "darwin":
        function = getattr(libc, "renameatx_np", None)
        flag = 0x00000004  # RENAME_EXCL
    elif sys.platform.startswith("linux"):
        function = getattr(libc, "renameat2", None)
        flag = 0x00000001  # RENAME_NOREPLACE
    else:
        function = None
        flag = 0
    if function is None:
        raise OSError(errno.ENOTSUP, "atomic no-replace rename unavailable")

    function.argtypes = [
        ctypes.c_int,
        ctypes.c_char_p,
        ctypes.c_int,
        ctypes.c_char_p,
        ctypes.c_uint,
    ]
    function.restype = ctypes.c_int
    result = function(
        src_dir_fd,
        os.fsencode(source),
        dst_dir_fd,
        os.fsencode(destination),
        flag,
    )
    if result != 0:
        error_number = ctypes.get_errno()
        raise OSError(error_number, os.strerror(error_number), os.fsdecode(destination))


def _parent_namespace_is_protected(parent_fd: int) -> bool:
    """Allow final name removal only where another uid cannot replace it."""
    parent = os.fstat(parent_fd)
    if not stat.S_ISDIR(parent.st_mode):
        return False
    get_effective_uid = getattr(os, "geteuid", None)
    if get_effective_uid is None or parent.st_uid != get_effective_uid():
        return False
    if parent.st_mode & stat.S_ISVTX:
        return True
    return not (parent.st_mode & 0o022)


def _record_cleanup_diagnostic(error: BaseException, diagnostic: str) -> None:
    """Attach a fixed, path-free CLI detail while preserving the original error."""
    setattr(error, "_nagi_output_cleanup_diagnostic", diagnostic)
    error.add_note(diagnostic)


def format_output_error(error: BaseException) -> str:
    """Format a CLI error without exposing arbitrary exception notes or full paths."""
    diagnostic = getattr(error, "_nagi_output_cleanup_diagnostic", None)
    if isinstance(diagnostic, str):
        if isinstance(error, OSError):
            reason = error.strerror or str(error)
        elif type(error).__module__ == "subprocess" and hasattr(error, "returncode"):
            reason = f"command failed with exit status {error.returncode}"
        else:
            reason = str(error)
        return f"{reason} ({diagnostic})"
    return str(error)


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
            _rename_entry_noreplace(
                quarantine_name,
                path.name,
                src_dir_fd=parent_fd,
                dst_dir_fd=parent_fd,
            )
            _record_cleanup_diagnostic(error, "partial output remains at the requested destination")
        except OSError as restore_error:
            _record_cleanup_diagnostic(error, f"partial output preserved as {quarantine_name}")
            error.add_note(f"could not restore output entry from quarantine: {restore_error}")
    except OSError as inspect_error:
        _record_cleanup_diagnostic(error, f"partial output preserved as {quarantine_name}")
        error.add_note(f"could not check output path before restoring quarantine: {inspect_error}")
    else:
        _record_cleanup_diagnostic(error, f"partial output preserved as {quarantine_name}")
        error.add_note("output path is occupied; cleanup entry remains quarantined")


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
    if parent_fd is None or not _parent_namespace_is_protected(parent_fd):
        _record_cleanup_diagnostic(error, "partial output remains in its quarantine directory")
        error.add_note("parent directory is shared; preserved partial output in quarantine")
        return
    try:
        quarantined = os.stat(quarantine_name, dir_fd=parent_fd, follow_symlinks=False)
    except FileNotFoundError:
        return
    except OSError as cleanup_error:
        _record_cleanup_diagnostic(error, f"partial output preserved as {quarantine_name}")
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
            _record_cleanup_diagnostic(error, f"partial output preserved as {quarantine_name}")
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
            _record_cleanup_diagnostic(error, f"partial output preserved as {quarantine_name}")
            error.add_note(f"could not remove partial output directory: {cleanup_error}")
            _restore_after_cleanup(path, quarantine_name, parent_fd, error)
        return

    _record_cleanup_diagnostic(error, f"partial output preserved as {quarantine_name}")
    error.add_note(f"safe fd-relative cleanup unavailable; preserved partial output as {quarantine_name}")


@contextmanager
def fresh_output_directory(path: Path) -> Iterator[Path]:
    """Remove a newly-created output directory if its operation fails."""
    path = Path(path)
    require_absent(path)
    path.mkdir(mode=0o700)
    try:
        created = path.lstat()
    except BaseException as error:
        error.add_note("could not identify the new output directory; left its path untouched")
        raise

    owned_fd = None
    try:
        owned_fd = _open_owned_directory(path)
    except OSError as error:
        error.add_note("could not pin the new output directory; left its path untouched")
        raise
    if owned_fd is None:
        owned = created
    else:
        try:
            owned = os.fstat(owned_fd)
        except BaseException:
            os.close(owned_fd)
            raise
        if not _same_directory(owned, created):
            os.close(owned_fd)
            raise RuntimeError("output path changed while pinning the new directory")

    operation_error = None
    try:
        yield path
    except BaseException as error:
        operation_error = error
        if owned_fd is None:
            _record_cleanup_diagnostic(error, "partial output remains at the requested destination")
            error.add_note("directory identity could not be pinned; preserved partial output at destination")
            raise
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
                quarantined = False
                try:
                    if not (_supports_fd_relative_paths() and _supports_noreplace_rename()):
                        _record_cleanup_diagnostic(error, "partial output remains at the requested destination")
                        error.add_note("atomic no-replace cleanup unavailable; partial output remains at destination")
                    else:
                        parent_fd = os.open(
                            path.parent,
                            os.O_RDONLY | getattr(os, "O_DIRECTORY", 0),
                        )
                        if not _parent_namespace_is_protected(parent_fd):
                            _record_cleanup_diagnostic(error, "partial output remains at the requested destination")
                            error.add_note("parent directory is shared; partial output remains at destination")
                        else:
                            _rename_entry_noreplace(
                                path.name,
                                quarantine_name,
                                src_dir_fd=parent_fd,
                                dst_dir_fd=parent_fd,
                            )
                            quarantined = True
                except FileNotFoundError:
                    pass
                except OSError as cleanup_error:
                    _record_cleanup_diagnostic(error, "partial output remains at the requested destination")
                    error.add_note(f"could not quarantine partial output directory: {cleanup_error}")
                else:
                    if quarantined:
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
    finally:
        if owned_fd is not None:
            try:
                os.close(owned_fd)
            except OSError as close_error:
                if operation_error is None:
                    raise
                operation_error.add_note(f"could not close pinned output directory: {close_error}")
