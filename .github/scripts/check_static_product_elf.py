#!/usr/bin/env python3
"""Check that a Linux product app ELF can be started by the release PID 1.

The release PID 1 (`validate_x86_64_elf` in user/nagi-init) refuses an
executable whose entry point is not inside an executable PT_LOAD segment.
A build can still produce such a file, for example an ELF with entry point 0
when the C runtime start file is not linked. This check mirrors the PID 1
rules that matter for a static product executable:

- ELF64, little-endian, ELF version 1, x86_64, ET_EXEC;
- a 64-byte ELF header and 56-byte program headers;
- no PT_INTERP and no PT_DYNAMIC;
- every PT_LOAD lies inside the file and has file size <= memory size;
- the entry point is inside the file-backed part of a PT_LOAD with PF_X.

Usage:
  check_static_product_elf.py NAME PATH   check one built executable
  check_static_product_elf.py --self-test check the checker on synthetic ELFs
"""

import struct
import sys

ET_EXEC = 2
EM_X86_64 = 62
PT_LOAD = 1
PT_DYNAMIC = 2
PT_INTERP = 3
PF_X = 1
PF_R = 4
ELF_HEADER_BYTES = 64
PROGRAM_HEADER_BYTES = 56


class ElfRejected(Exception):
    pass


def check(data):
    """Return the entry point, or raise ElfRejected with the reason."""

    def need(condition, reason):
        if not condition:
            raise ElfRejected(reason)

    need(len(data) >= ELF_HEADER_BYTES, "truncated ELF header")
    need(data[:4] == b"\x7fELF", "not an ELF file")
    need(data[4] == 2, "not ELF64")
    need(data[5] == 1, "not little-endian")
    need(data[6] == 1, "unsupported ELF identification version")
    need(struct.unpack_from("<H", data, 16)[0] == ET_EXEC, "not ET_EXEC")
    need(struct.unpack_from("<H", data, 18)[0] == EM_X86_64, "not EM_X86_64")
    need(struct.unpack_from("<I", data, 20)[0] == 1, "unsupported ELF version")
    need(struct.unpack_from("<H", data, 52)[0] == ELF_HEADER_BYTES, "invalid ELF header size")

    entry = struct.unpack_from("<Q", data, 24)[0]
    phoff = struct.unpack_from("<Q", data, 32)[0]
    phentsize = struct.unpack_from("<H", data, 54)[0]
    phnum = struct.unpack_from("<H", data, 56)[0]
    need(phoff >= ELF_HEADER_BYTES, "program headers overlap the ELF header")
    need(phentsize == PROGRAM_HEADER_BYTES, "invalid ELF64 program-header size")
    need(0 < phnum < 0xFFFF, "invalid program-header count")
    need(phoff + phentsize * phnum <= len(data), "truncated program headers")

    entry_is_executable = False
    for index in range(phnum):
        offset = phoff + index * phentsize
        kind, flags, file_offset, vaddr, _paddr, file_size, memory_size = struct.unpack_from(
            "<IIQQQQQ", data, offset
        )
        need(kind != PT_INTERP, "PT_INTERP is not allowed")
        need(kind != PT_DYNAMIC, "PT_DYNAMIC is not allowed")
        if kind != PT_LOAD:
            continue
        need(file_offset + file_size <= len(data), "PT_LOAD extends past the file")
        need(file_size <= memory_size, "PT_LOAD file size exceeds memory size")
        need(vaddr + memory_size < 1 << 64, "PT_LOAD address range overflows")
        if flags & PF_X and vaddr <= entry < vaddr + file_size:
            entry_is_executable = True
    need(
        entry_is_executable,
        "entry point 0x%x is not inside an executable PT_LOAD segment" % entry,
    )
    return entry


def synthetic_elf(entry, segments, kind=ET_EXEC, extra_types=()):
    """Build a minimal ELF64 x86_64 file. `segments` holds (flags, vaddr,
    file_size, memory_size) PT_LOAD entries that all map file offset 0."""
    headers = [(PT_LOAD, flags, 0, vaddr, file_size, memory_size)
               for flags, vaddr, file_size, memory_size in segments]
    headers += [(extra, PF_R, 0, 0, 0, 0) for extra in extra_types]
    phnum = len(headers)
    size = max([ELF_HEADER_BYTES + PROGRAM_HEADER_BYTES * phnum] +
               [file_size for _, _, _, _, file_size, _ in headers])
    data = bytearray(size)
    data[:16] = b"\x7fELF" + bytes([2, 1, 1]) + bytes(9)
    struct.pack_into("<HHIQQQIHHHHHH", data, 16, kind, EM_X86_64, 1, entry,
                     ELF_HEADER_BYTES, 0, 0, ELF_HEADER_BYTES,
                     PROGRAM_HEADER_BYTES, phnum, 0, 0, 0)
    for index, (ptype, flags, offset, vaddr, file_size, memory_size) in enumerate(headers):
        struct.pack_into("<IIQQQQQQ", data, ELF_HEADER_BYTES + index * PROGRAM_HEADER_BYTES,
                         ptype, flags, offset, vaddr, vaddr, file_size, memory_size, 0x1000)
    return bytes(data)


def self_test():
    base = 0x200000
    text = (PF_R | PF_X, base, 0x1000, 0x1000)
    data_rw = (PF_R | 2, base + 0x1000, 0x1000, 0x2000)
    accepted = {
        "entry at the start of the text segment": synthetic_elf(base, [text, data_rw]),
        "entry inside the text segment": synthetic_elf(base + 0x800, [data_rw, text]),
    }
    rejected = {
        "entry point 0 (no C runtime start file)": (synthetic_elf(0, [text, data_rw]),
                                                    "entry point 0x0"),
        "entry in a non-executable segment": (synthetic_elf(base + 0x1100, [text, data_rw]),
                                              "not inside an executable"),
        "entry past the file-backed text": (synthetic_elf(base + 0x1000, [
            (PF_R | PF_X, base, 0x1000, 0x2000)]), "not inside an executable"),
        "position-independent executable": (synthetic_elf(base, [text], kind=3),
                                             "not ET_EXEC"),
        "dynamic linker requested": (synthetic_elf(base, [text], extra_types=[PT_INTERP]),
                                     "PT_INTERP"),
        "dynamic section": (synthetic_elf(base, [text], extra_types=[PT_DYNAMIC]),
                            "PT_DYNAMIC"),
        "truncated header": (b"\x7fELF\x02\x01\x01", "truncated"),
    }
    failures = []
    for name, data in accepted.items():
        try:
            check(data)
        except ElfRejected as error:
            failures.append("%s: rejected (%s)" % (name, error))
    for name, (data, reason) in rejected.items():
        try:
            check(data)
            failures.append("%s: accepted" % name)
        except ElfRejected as error:
            if reason not in str(error):
                failures.append("%s: wrong reason (%s)" % (name, error))
    if failures:
        for failure in failures:
            print("self-test failed: " + failure, file=sys.stderr)
        return 1
    print("check_static_product_elf self-test: %d accepted, %d rejected as expected"
          % (len(accepted), len(rejected)))
    return 0


def main(argv):
    if argv[1:] == ["--self-test"]:
        return self_test()
    if len(argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    name, path = argv[1], argv[2]
    with open(path, "rb") as artifact:
        data = artifact.read()
    try:
        entry = check(data)
    except ElfRejected as error:
        print("%s: %s" % (name, error), file=sys.stderr)
        return 1
    print("%s: static x86_64 ET_EXEC, entry 0x%x in an executable PT_LOAD" % (name, entry))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
