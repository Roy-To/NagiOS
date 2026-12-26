"""Aggregate selected strace calls without printing raw arguments or paths."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re

CALLS = (
    "clone", "clone3", "fork", "vfork", "sendmsg", "sendmmsg",
    "io_uring_setup", "io_uring_enter", "io_uring_register", "pidfd_getfd",
)
LINE = re.compile(r"^(\d+)\s+(.+)$")
START = re.compile(r"^(\w+)\(")
RESUMED = re.compile(r"^<\.\.\. (\w+) resumed>(.*)$")
CLONE_FLAGS = re.compile(r"(?:[{,]\s*)flags=([^,}\s)]+)")
CLONE_FLAG_NAME = re.compile(r"(?:CLONE_|SIG)[A-Z0-9_]+")
RESULT = re.compile(r"^(-?\d+)(?:\s+([A-Z][A-Z0-9]+)\b)?")


def outcome(call):
    _, sep, result = call.rpartition(" = ")
    match = RESULT.match(result) if sep else None
    if not match:
        return "unknown_result"
    value, errno = match.groups()
    return "success" if int(value) >= 0 else errno or "failure"


def category(name, call):
    if name not in ("clone", "clone3"):
        return name
    args = call.rpartition(" = ")[0] or call
    match = CLONE_FLAGS.search(args)
    if match is None:
        return name + "_unknown"
    flags = match[1].split("|")
    if "CLONE_THREAD" in flags:
        return name + "_thread"
    if "..." in args or (flags != ["0"] and not all(CLONE_FLAG_NAME.fullmatch(flag) for flag in flags)):
        return name + "_unknown"
    return name + "_process"


def summarize(lines):
    counts = {name: Counter() for name in CALLS}
    for name in ("clone", "clone3"):
        counts.update({name + "_" + suffix: Counter()
                       for suffix in ("thread", "process", "unknown")})
    counts["unmatched_resume"] = Counter()
    pending = {}
    for line in lines:
        record = LINE.match(line)
        if not record:
            continue
        pid, call = record.groups()
        resumed = RESUMED.match(call)
        if resumed:
            name, rest = resumed.groups()
            if name not in CALLS:
                continue
            start = pending.pop((pid, name), None)
            if start is None:
                counts["unmatched_resume"][name] += 1
                continue
            call = start + rest
        else:
            match = START.match(call)
            if not match or match[1] not in CALLS:
                continue
            name = match[1]
            if call.endswith("<unfinished ...>"):
                key = (pid, name)
                if key in pending:
                    counts[category(name, pending[key])]["missing_result"] += 1
                pending[key] = call.removesuffix("<unfinished ...>").rstrip()
                continue
        counts[category(name, call)][outcome(call)] += 1
    for (_, name), call in pending.items():
        counts[category(name, call)]["missing_result"] += 1
    return dict(sorted((name, dict(tallies)) for name, tallies in counts.items()
                       if name not in ("clone", "clone3")))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    args = parser.parse_args()
    with args.trace.open(encoding="utf-8", errors="replace") as trace:
        print(json.dumps(summarize(trace), indent=2, sort_keys=True))
