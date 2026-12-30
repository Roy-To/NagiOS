#!/usr/bin/env python3
"""Run the development System A/B flow with one disposable Data image."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
from uuid import UUID

from build_system_ab_pair import SystemPair, build_pair
from run_system_ab_guest import (
    GuestExitAfterReady, GuestExitedBeforeReady, GuestReadinessTimeout, GuestStartupFailure,
    observe_guest,
)
from system_ab_update import SystemUpdate


WITNESS = b"Minagi System A/B synthetic Data witness\n"
WITNESS_PATH = "/m15-system-ab-witness"


def data_uuid(image: Path) -> str:
    with image.open("rb") as stream:
        stream.seek(1024)
        header = stream.read(120)
    if len(header) != 120 or header[56:58] != b"\x53\xef":
        raise ValueError("expected an ext4 Data image")
    return str(UUID(bytes=header[104:120]))


def expected_data_uuid(pair: SystemPair) -> str:
    matches = re.findall(rb"^filesystem-uuid=([0-9a-f-]{36})$", pair.data_selection, re.MULTILINE)
    if len(matches) != 1:
        raise ValueError("signed Data selection must declare one UUID")
    return str(UUID(matches[0].decode("ascii")))


def write_boot_failure(path: Path, pair: SystemPair, boots: list[dict], phase: str,
                       error: Exception) -> None:
    if isinstance(error, GuestStartupFailure):
        reason = error.reason
    elif isinstance(error, GuestExitedBeforeReady):
        reason = "exit-before-readiness"
    elif isinstance(error, GuestExitAfterReady):
        reason = "exit-after-readiness"
    elif isinstance(error, GuestReadinessTimeout):
        reason = "readiness-timeout"
    else:
        reason = "boot-observation-failed"
    receipt = {
        "scope": "development_system_ab",
        "assessment": "system_switch_rollback_and_data_only",
        "shared_a_identity_sha256": pair.identity_sha256,
        "release_accepted": False,
        "sources": [pair.a_identity["source"], pair.b_identity["source"]],
        "boots": boots,
        "failure": {
            "phase": phase,
            "reason": reason,
            "last_pid1_checkpoint": getattr(error, "last_pid1_checkpoint", "none-observed"),
        },
    }
    path.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")


def run_pair(pair: SystemPair, output: Path) -> dict:
    if pair.trial_identity is not None:
        raise ValueError("the first-stage runner requires the shared A Identity")
    output.mkdir(mode=0o700)
    output = output.resolve(strict=True)
    data = pair.data.resolve(strict=True)
    with data.open("rb") as original:
        return run_same_data(pair, output, data, os.fstat(original.fileno()))


def run_same_data(pair: SystemPair, output: Path, data: Path, original: os.stat_result) -> dict:
    store = output / "system-store"
    store.mkdir(mode=0o700)
    update = SystemUpdate(store, data, pair.public_key, pair.data_selection)
    uuid = expected_data_uuid(pair)
    sample = output / "witness"
    sample.write_bytes(WITNESS)

    def check_data(path, phase):
        if not os.path.samestat(original, path.stat()):
            raise ValueError(f"Data image was replaced {phase}")
        if data_uuid(path) != uuid:
            raise ValueError(f"Data UUID differs from the signed selection {phase}")

    check_data(data, "before staging")
    update.initialize(pair.a, pair.a_identity)

    def witness_digest():
        seen = subprocess.run(
            ["debugfs", "-R", f"cat {WITNESS_PATH}", data],
            check=True, capture_output=True, timeout=20,
        ).stdout
        if seen != WITNESS:
            raise ValueError("synthetic Data witness differs after boot")
        return hashlib.sha256(seen).hexdigest()

    boots = []

    def boot(phase, slot, trial, commit_ready=True):
        record = None

        def observe(plan):
            nonlocal record
            if (plan.bundle.slot, plan.attempt is not None) != (slot, trial):
                raise ValueError(f"unexpected System selection for {phase}")
            check_data(plan.data, f"before {phase}")
            outcome = "ready" if commit_ready else "readiness-withheld"
            health = observe_guest(plan, output / phase, commit_ready=commit_ready)
            check_data(plan.data, f"after {phase}")
            record = {
                "phase": phase,
                "outcome": outcome,
                "slot": plan.bundle.slot,
                "trial": plan.attempt is not None,
                "system_receipt_sha256": plan.bundle.receipt_digest,
            }
            digest = witness_digest()
            if phase != "initial-a":
                record["synthetic_witness_sha256"] = digest
            return health

        try:
            plan = update.run_boot(observe)
        except Exception as error:
            error.add_note(f"System A/B phase: {phase}")
            try:
                write_boot_failure(output / "failure.json", pair, boots, phase, error)
            except OSError:
                error.add_note("Could not save the System A/B failure receipt")
            raise
        boots.append(record)
        return plan

    # Seed the disposable filesystem before the first guest can mount it.
    subprocess.run(
        ["debugfs", "-w", "-R", f"write witness {WITNESS_PATH}", data],
        cwd=output, check=True, capture_output=True, timeout=20,
    )
    witness_digest()
    initial = boot("initial-a", "A", False)

    update.stage_update(pair.b, pair.b_identity)
    trial = boot("unconfirmed-b", "B", True, commit_ready=False)
    fallback = boot("fallback-a", "A", False)
    update.stage_update(pair.b, pair.b_identity)
    promoted = boot("healthy-b-retry", "B", True)
    stable = boot("confirmed-b", "B", False)
    if (initial.bundle != fallback.bundle or trial.bundle != promoted.bundle
            or promoted.bundle != stable.bundle or trial.attempt == promoted.attempt):
        raise ValueError("A/B transitions differ from the fixed staged System plans")
    return {
        "scope": "development_system_ab",
        "assessment": "system_switch_rollback_and_data_only",
        "shared_a_identity_sha256": pair.identity_sha256,
        "release_accepted": False,
        "sources": [pair.a_identity["source"], pair.b_identity["source"]],
        "slots": [record["slot"] for record in boots],
        "data_uuid": uuid,
        "boots": boots,
        "synthetic_witness_sha256": [record["synthetic_witness_sha256"] for record in boots[1:]],
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repo_a", type=Path)
    parser.add_argument("source_a")
    parser.add_argument("repo_b", type=Path)
    parser.add_argument("source_b")
    parser.add_argument("assets", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    for repo, expected in ((args.repo_a, args.source_a), (args.repo_b, args.source_b)):
        head = subprocess.check_output(["git", "-C", repo, "rev-parse", "HEAD"], text=True).strip()
        if head != expected:
            parser.error("development checkout does not match the fixed source ID")
        if subprocess.check_output(["git", "-C", repo, "status", "--porcelain"]):
            parser.error("development checkouts must be clean")
    args.output.mkdir(mode=0o700)
    output = args.output.resolve(strict=True)
    pair = build_pair(args.repo_a.resolve(), args.source_a, args.repo_b.resolve(), args.source_b,
                      args.assets.resolve(), output / "pair")
    result = run_pair(pair, output / "run")
    (output / "result.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
