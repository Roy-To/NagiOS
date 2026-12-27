"""Read a bounded snapshot of an append-only QEMU serial file."""

import os
import stat
from pathlib import Path


class LiveSerialError(ValueError):
    """The file changed incompatibly or exceeded its read limit."""


def _identity_stable(metadata: os.stat_result) -> tuple[int, ...]:
    return (
        metadata.st_dev,
        metadata.st_ino,
        metadata.st_mode,
        metadata.st_nlink,
        metadata.st_uid,
        metadata.st_gid,
    )


def _check_stat(
    previous: os.stat_result, current: os.stat_result, max_bytes: int,
) -> None:
    if not stat.S_ISREG(current.st_mode) or current.st_size > max_bytes:
        raise LiveSerialError("private serial file is not a bounded regular file")
    if (
        _identity_stable(current) != _identity_stable(previous)
        or current.st_size < previous.st_size
        or (
            current.st_size == previous.st_size
            and (current.st_mtime_ns, current.st_ctime_ns)
            != (previous.st_mtime_ns, previous.st_ctime_ns)
        )
    ):
        raise LiveSerialError("private serial file changed while being read")


def _read_prefix(fd: int, size: int) -> bytes:
    data = bytearray()
    while len(data) < size:
        chunk = os.read(fd, min(65536, size - len(data)))
        if not chunk:
            raise LiveSerialError("private serial file changed while being read")
        data.extend(chunk)
    return bytes(data)


def read_live_serial(path: Path, max_bytes: int) -> bytes:
    """Read and verify the open-time prefix, leaving concurrent append for the next poll."""
    try:
        named = path.lstat()
    except FileNotFoundError:
        return b""
    _check_stat(named, named, max_bytes)
    flags = os.O_RDONLY | os.O_NONBLOCK | getattr(os, "O_CLOEXEC", 0) | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(path, flags)
    try:
        before = os.fstat(fd)
        _check_stat(named, before, max_bytes)
        data = _read_prefix(fd, before.st_size)
        during = os.fstat(fd)
        _check_stat(before, during, max_bytes)
        os.lseek(fd, 0, os.SEEK_SET)
        if _read_prefix(fd, before.st_size) != data:
            raise LiveSerialError("private serial file changed while being read")
        after = os.fstat(fd)
        _check_stat(during, after, max_bytes)
        _check_stat(after, path.lstat(), max_bytes)
        return data
    finally:
        os.close(fd)
