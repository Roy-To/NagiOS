#!/usr/bin/env python3
"""Run the development System A/B flow with one disposable Data image."""

import argparse
from contextlib import ExitStack, contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory
from uuid import UUID

from build_system_ab_pair import SystemPair, build_pair
from run_system_ab_guest import (
    GuestExitAfterReady, GuestExitedBeforeReady, GuestReadinessTimeout, GuestStartupFailure,
    observe_guest,
)
from system_ab_trial_boot import prepare_trial_boot
from system_ab_update import SystemUpdate


WITNESS = b"Minagi System A/B synthetic Data witness\n"
WITNESS_PATH = "/m15-system-ab-witness"


class SourceCheckoutError(ValueError):
    """A development checkout does not match its fixed input."""


def verify_checkout(repo: Path, expected: str) -> None:
    head = subprocess.check_output(["git", "-C", repo, "rev-parse", "HEAD"], text=True).strip()
    if head != expected:
        raise SourceCheckoutError("development checkout does not match the fixed source ID")
    if subprocess.check_output(["git", "-C", repo, "status", "--porcelain"]):
        raise SourceCheckoutError("development checkouts must be clean")


def data_uuid(image: Path, original: os.stat_result, phase: str) -> str:
    with image.open("rb") as stream:
        if not os.path.samestat(original, os.fstat(stream.fileno())):
            raise ValueError(f"Data image was replaced {phase}")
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


def identity_assessment(pair: SystemPair) -> dict:
    trial = pair.trial_identity
    if trial is None:
        return {
            "assessment": "system_switch_rollback_and_data_only",
            "shared_a_identity_sha256": pair.identity_sha256,
        }
    return {
        "assessment": "system_switch_rollback_with_trial_identity_readback",
        "a_identity_sha256": pair.identity_sha256,
        "b_identity_sha256": trial.b_sha256,
        "identity_catalog_generations": [trial.a_generation, trial.b_generation],
    }


def publish_receipt(path: Path, receipt: dict) -> None:
    """Expose a receipt at its final name only after the entire JSON is written."""
    with TemporaryDirectory(
        dir=path.parent, prefix=".receipt-", ignore_cleanup_errors=True,
    ) as directory:
        staged = Path(directory) / path.name
        staged.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
        staged.replace(path)


def write_failure(path: Path, sources: list[str], boots: list[dict], phase: str,
                  error: Exception, default_reason: str, assessment: dict) -> None:
    if isinstance(error, GuestStartupFailure):
        reason = error.reason
    elif isinstance(error, GuestExitedBeforeReady):
        reason = "exit-before-readiness"
    elif isinstance(error, GuestExitAfterReady):
        reason = "exit-after-readiness"
    elif isinstance(error, GuestReadinessTimeout):
        reason = "readiness-timeout"
    else:
        reason = default_reason
    failure = {
        "phase": phase,
        "reason": reason,
        "last_pid1_checkpoint": getattr(error, "last_pid1_checkpoint", "none-observed"),
    }
    if isinstance(error, GuestStartupFailure) and error.identity_recovery_kind is not None:
        failure["identity_recovery_kind"] = error.identity_recovery_kind
    receipt = {
        "scope": "development_system_ab",
        **assessment,
        "release_accepted": False,
        "sources": sources,
        "boots": boots,
        "failure": failure,
    }
    publish_receipt(path, receipt)


@contextmanager
def record_failure(path: Path, sources: list[str], boots: list[dict], phase: str,
                   default_reason: str, assessment: dict, *, new_output: Path | None = None):
    try:
        yield
    except Exception as error:
        error.add_note(f"System A/B phase: {phase}")
        try:
            if new_output is not None:
                new_output.mkdir(mode=0o700)
            path.parent.mkdir(mode=0o700, exist_ok=True)
            write_failure(path, sources, boots, phase, error, default_reason, assessment)
        except OSError:
            error.add_note("Could not save the System A/B failure receipt")
        raise


def run_pair(pair: SystemPair, output: Path) -> dict:
    if pair.trial_identity is not None:
        raise ValueError("the first-stage runner requires the shared A Identity")
    return run_with_observer(pair, output, observe_guest)


def run_identity_trial_pair(pair: SystemPair, output: Path) -> dict:
    if pair.trial_identity is None:
        raise ValueError("the Identity trial runner requires a distinct verified B Identity")
    filesystem_uuid = expected_data_uuid(pair)

    def observe(plan, directory, *, commit_ready):
        projected = prepare_trial_boot(plan, pair.public_key, filesystem_uuid)
        return observe_guest(plan, directory, commit_ready=commit_ready, projected_trial=projected)

    return run_with_observer(pair, output, observe)


def run_with_observer(pair: SystemPair, output: Path, observe_boot) -> dict:
    output.mkdir(mode=0o700)
    output = output.resolve(strict=True)
    with ExitStack() as opened_data:
        with record_failure(
            output / "failure.json", [pair.a_identity["source"], pair.b_identity["source"]], [],
            "open-data", "data-image-unavailable", identity_assessment(pair),
        ):
            data = pair.data.resolve(strict=True)
            original = opened_data.enter_context(data.open("rb"))
            initial_stat = os.fstat(original.fileno())
        return run_same_data(pair, output, data, initial_stat, observe_boot)


def run_same_data(pair: SystemPair, output: Path, data: Path, original: os.stat_result,
                  observe_boot) -> dict:
    boots = []

    def retain_failure(phase, default_reason):
        return record_failure(
            output / "failure.json",
            [pair.a_identity["source"], pair.b_identity["source"]],
            boots, phase, default_reason, identity_assessment(pair),
        )

    def check_data(path, phase):
        actual_uuid = data_uuid(path, original, phase)
        if not os.path.samestat(original, path.stat()):
            raise ValueError(f"Data image was replaced {phase}")
        if actual_uuid != uuid:
            raise ValueError(f"Data UUID differs from the signed selection {phase}")

    with retain_failure("initialize-a", "system-initialization-failed"):
        store = output / "system-store"
        store.mkdir(mode=0o700)
        update = SystemUpdate(store, data, pair.public_key, pair.data_selection)
        uuid = expected_data_uuid(pair)
        check_data(data, "before staging")
        update.initialize(pair.a, pair.a_identity)

    def run_witness(command, phase, *, write=False):
        with data.open("r+b" if write else "rb") as stream:
            data_fd = stream.fileno()
            if not os.path.samestat(original, os.fstat(data_fd)):
                raise ValueError(f"Data image was replaced {phase}")
            flags = ["-w"] if write else []
            return subprocess.run(
                ["debugfs", *flags, "-R", command, f"/dev/fd/{data_fd}"],
                cwd=output if write else None, pass_fds=(data_fd,),
                check=True, capture_output=True, timeout=20,
            ).stdout

    def witness_digest(phase):
        seen = run_witness(f"cat {WITNESS_PATH}", phase)
        if seen != WITNESS:
            raise ValueError("synthetic Data witness differs after boot")
        return hashlib.sha256(seen).hexdigest()

    def boot(phase, slot, trial, commit_ready=True):
        record = None

        def observe(plan):
            nonlocal record
            if (plan.bundle.slot, plan.attempt is not None) != (slot, trial):
                raise ValueError(f"unexpected System selection for {phase}")
            check_data(plan.data, f"before {phase}")
            outcome = "ready" if commit_ready else "readiness-withheld"
            health = observe_boot(plan, output / phase, commit_ready=commit_ready)
            check_data(plan.data, f"after {phase}")
            record = {
                "phase": phase,
                "outcome": outcome,
                "slot": plan.bundle.slot,
                "trial": plan.attempt is not None,
                "system_receipt_sha256": plan.bundle.receipt_digest,
            }
            if pair.trial_identity is not None and plan.journal_attempt is not None:
                record["c3_journal_attempt"] = str(plan.journal_attempt)
            digest = witness_digest(f"before {phase} witness read")
            check_data(plan.data, f"after {phase} witness read")
            if phase != "initial-a":
                record["synthetic_witness_sha256"] = digest
            return health

        with retain_failure(phase, "boot-observation-failed"):
            plan = update.run_boot(observe)
        boots.append(record)
        return plan

    # Seed the disposable filesystem before the first guest can mount it.
    with retain_failure("seed-data-witness", "data-witness-seed-failed"):
        (output / "witness").write_bytes(WITNESS)
        run_witness(f"write witness {WITNESS_PATH}", "before seeding the witness", write=True)
        witness_digest("before reading the seeded witness")
        check_data(data, "after seeding the witness")
    initial = boot("initial-a", "A", False)

    with retain_failure("stage-initial-b", "stage-update-failed"):
        update.stage_update(pair.b, pair.b_identity)
    trial = boot("unconfirmed-b", "B", True, commit_ready=False)
    fallback = boot("fallback-a", "A", False)
    with retain_failure("stage-retry-b", "stage-update-failed"):
        update.stage_update(pair.b, pair.b_identity)
    promoted = boot("healthy-b-retry", "B", True)
    stable = boot("confirmed-b", "B", False)
    if (initial.bundle != fallback.bundle or trial.bundle != promoted.bundle
            or promoted.bundle != stable.bundle or trial.attempt == promoted.attempt):
        with retain_failure("validate-completed-sequence", "system-transition-mismatch"):
            raise ValueError("A/B transitions differ from the fixed staged System plans")
    if pair.trial_identity is not None and stable.journal_attempt != promoted.attempt:
        with retain_failure("validate-completed-sequence", "identity-journal-mismatch"):
            raise ValueError("confirmed B did not reopen the promoted Identity journal attempt")
    return {
        "scope": "development_system_ab",
        **identity_assessment(pair),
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
    parser.add_argument("--trial-identity-generation", type=int)
    args = parser.parse_args()
    sources = [args.source_a, args.source_b]
    if any(not re.fullmatch("[0-9a-f]{40}", source) for source in sources):
        parser.error("development source IDs must be full lowercase Git hashes")
    # Check cleanliness before creating any output inside a checkout. On
    # failure, reserve a new directory before retaining a bounded receipt.
    try:
        with record_failure(
            args.output / "run" / "failure.json", sources, [],
            "verify-inputs", "source-verification-failed", {}, new_output=args.output,
        ):
            verify_checkout(args.repo_a, args.source_a)
            verify_checkout(args.repo_b, args.source_b)
    except SourceCheckoutError as error:
        parser.error("\n".join((str(error), *error.__notes__)))
    args.output.mkdir(mode=0o700)
    output = args.output.resolve(strict=True)
    with record_failure(
        output / "run" / "failure.json", sources, [],
        "build-pair", "system-pair-build-failed", {},
    ):
        pair = build_pair(args.repo_a.resolve(), args.source_a, args.repo_b.resolve(), args.source_b,
                          args.assets.resolve(), output / "pair",
                          trial_identity_generation=args.trial_identity_generation)
    runner = run_pair if args.trial_identity_generation is None else run_identity_trial_pair
    result = runner(pair, output / "run")
    with record_failure(
        output / "run" / "failure.json", result["sources"], result["boots"],
        "write-result", "result-receipt-write-failed", identity_assessment(pair),
    ):
        publish_receipt(output / "result.json", result)


if __name__ == "__main__":
    main()
