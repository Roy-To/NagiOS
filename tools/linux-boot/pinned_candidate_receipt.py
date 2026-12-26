"""Record the identity and outcome of one pinned development guest run."""
import argparse
import hashlib
import json
from pathlib import Path
import re

from boot_acceptance import _init_from_newc

BUNDLE_FILES = ("kernel.bzImage", "initramfs.cpio", "system.raw", "data-template.raw")
ARTIFACTS = {*BUNDLE_FILES, "init"}


def read(path):
    return json.loads(path.read_text())


def write(path, value):
    with path.open("x", encoding="utf-8") as stream:
        json.dump(value, stream, indent=2, sort_keys=True)
        stream.write("\n")


def begin(directory, candidate, workflow, run, attempt):
    if any(not re.fullmatch("[0-9a-f]{40}", sha) for sha in (candidate, workflow)):
        raise ValueError("expected full Git commit IDs")
    if run < 1 or attempt < 1:
        raise ValueError("expected a positive run ID and attempt")
    receipt = {"source": candidate, "workflow_source": workflow,
               "run_id": run, "run_attempt": attempt, "state": "started"}
    write(directory / "started.json", receipt)
    return receipt


def verify_bundle(path):
    def digest(name):
        with (path / name).open("rb") as stream:
            return hashlib.file_digest(stream, "sha256").hexdigest()

    pins = {name: digest(name) for name in BUNDLE_FILES}
    pins["init"] = hashlib.sha256(
        _init_from_newc((path / "initramfs.cpio").read_bytes())
    ).hexdigest()
    return pins


def complete(directory, run, attempt, outcome, build, flows, pins):
    start = read(directory / "started.json")
    if (start["run_id"], start["run_attempt"]) != (run, attempt):
        raise ValueError("attempt differs from start receipt")
    verified = (
        build.get("source") == start["source"]
        and set(pins) == ARTIFACTS
        and all(re.fullmatch("[0-9a-f]{64}", value) and build.get(name) == value
                for name, value in pins.items())
    )
    success = outcome == "success"
    if success and (not verified or set(flows) != {"en", "ja"}
                    or any(value is not True for value in flows.values())):
        raise ValueError("successful run lacks matching bundle or guest evidence")
    receipt = {**start, "state": "completed", "outcome": outcome,
               "scope": "development_guest" if success else "incomplete",
               "artifacts": pins if verified else {}, "guest_flows": flows,
               "release_accepted": False}
    write(directory / "completed.json", receipt)
    return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    start = sub.add_parser("begin")
    start.add_argument("directory", type=Path)
    start.add_argument("candidate")
    start.add_argument("workflow")
    finish = sub.add_parser("complete")
    finish.add_argument("directory", type=Path)
    finish.add_argument("--outcome", choices=("success", "failed"), required=True)
    finish.add_argument("--bundle", type=Path, required=True)
    finish.add_argument("--flows", type=Path, required=True)
    verify = sub.add_parser("verify")
    verify.add_argument("bundle", type=Path)
    verify.add_argument("candidate")
    for command in (start, finish):
        command.add_argument("run", type=int)
        command.add_argument("attempt", type=int)

    args = parser.parse_args()
    if args.command == "begin":
        begin(args.directory, args.candidate, args.workflow, args.run, args.attempt)
    elif args.command == "verify":
        build = read(args.bundle / "build.json")
        pins = verify_bundle(args.bundle)
        if build.get("source") != args.candidate or any(
            build.get(name) != digest for name, digest in pins.items()
        ):
            raise ValueError("candidate bundle differs from its build receipt")
        print(json.dumps({"source": args.candidate, **pins}, sort_keys=True))
    else:
        build = {}
        pins = {}
        if args.outcome == "success":
            build = read(args.bundle / "build.json")
            pins = verify_bundle(args.bundle)
        flows = {}
        for locale in ("en", "ja"):
            result = args.flows / locale / "result.json"
            if result.exists():
                flows[locale] = read(result).get("passed") is True
        print(json.dumps(
            complete(args.directory, args.run, args.attempt, args.outcome,
                     build, flows, pins),
            sort_keys=True,
        ))


if __name__ == "__main__":
    main()
