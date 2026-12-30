"""Host check of the ELF shape Nagi accepts as a package executable.

It repeats the documented conditions of the launch-side check so that a wrong
artifact is reported before packaging. It is not that check, and a passing payload
is not proof that the app starts on Nagi. See payload-formats.md in
docs/development/developer-platform for the conditions and their source.
"""
import struct

ET_EXEC, EM_X86_64 = 2, 62
PT_LOAD, PT_DYNAMIC, PT_INTERP, PF_X = 1, 2, 3, 1
HEADER, PROGRAM_HEADER = struct.Struct("<16sHHIQQQIHHHHHH"), struct.Struct("<IIQQQQQQ")


def payload_problem(data):
    """Return a stable reason code, or None for a static x86-64 ET_EXEC file."""
    if len(data) < HEADER.size:
        return "payload_truncated"
    (ident, kind, machine, version, entry, table, _, _, header_size, entry_size,
     count, _, _, _) = HEADER.unpack_from(data)
    # 64-bit, little-endian, ELF version 1
    if ident[:7] != b"\x7fELF\x02\x01\x01" or version != 1 or header_size != 64:
        return "payload_not_elf64"
    if machine != EM_X86_64:
        return "payload_wrong_architecture"
    if kind != ET_EXEC:
        return "payload_not_static_executable"
    if (table < 64 or entry_size != PROGRAM_HEADER.size or count in (0, 0xFFFF)
            or table + entry_size * count > len(data)):
        return "payload_malformed"
    entry_is_executable = False
    for index in range(count):
        kind, flags, offset, address, _, file_size, memory_size, _ = (
            PROGRAM_HEADER.unpack_from(data, table + entry_size * index))
        if kind in (PT_INTERP, PT_DYNAMIC):
            return "payload_dynamically_linked"
        if kind != PT_LOAD:
            continue
        if (offset + file_size > len(data) or file_size > memory_size
                or address + memory_size >= 1 << 64):
            return "payload_malformed"
        if flags & PF_X and address <= entry < address + file_size:
            entry_is_executable = True
    return None if entry_is_executable else "payload_entry_not_executable"
