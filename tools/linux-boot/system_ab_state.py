"""Durable selection state in a private host directory, separate from guest Data."""

from contextlib import contextmanager
from dataclasses import asdict, replace
import fcntl
import json
import os
from pathlib import Path
from tempfile import NamedTemporaryFile
from uuid import UUID

from system_ab_selection import Bundle, Selection, Trial


def read_bundle(record: dict) -> Bundle:
    bundle = Bundle(**record)
    if bundle.slot not in ("A", "B") or not isinstance(bundle.receipt_digest, str):
        raise ValueError("invalid System bundle in selection record")
    if not bundle.receipt_digest:
        raise ValueError("missing System bundle receipt digest")
    return bundle


class SelectionState:
    """Read and write only while holding the lock for the whole runner operation."""

    def __init__(self, directory: Path):
        self.directory = directory
        self.path = directory / "selection.json"

    @contextmanager
    def locked(self):
        with (self.directory / "selection.lock").open("a+b") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            yield self

    def read(self) -> Selection:
        with self.path.open(encoding="utf-8") as source:
            record = json.load(source)
        fields = set(record)
        if fields not in ({"confirmed", "trial"}, {"confirmed", "trial", "confirmed_attempt"}):
            raise ValueError("invalid System selection record")
        confirmed_attempt = None
        if "confirmed_attempt" in record:
            encoded = record["confirmed_attempt"]
            if not isinstance(encoded, str):
                raise ValueError("invalid confirmed System attempt")
            try:
                confirmed_attempt = UUID(encoded)
            except ValueError as error:
                raise ValueError("invalid confirmed System attempt") from error
            if str(confirmed_attempt) != encoded:
                raise ValueError("invalid confirmed System attempt")
        confirmed = Selection(
            confirmed=read_bundle(record["confirmed"]), confirmed_attempt=confirmed_attempt,
        )
        trial = record["trial"]
        if trial is None:
            return confirmed
        if set(trial) != {"bundle", "attempt"}:
            raise ValueError("invalid System trial record")
        bundle = read_bundle(trial["bundle"])
        # Validate that the record points at the inactive slot before using it.
        confirmed.stage(bundle)
        attempt = UUID(trial["attempt"]) if trial["attempt"] is not None else None
        return replace(confirmed, trial=Trial(bundle, attempt))

    def write(self, selection: Selection) -> None:
        record = asdict(selection)
        if selection.confirmed_attempt is None:
            del record["confirmed_attempt"]
        else:
            record["confirmed_attempt"] = str(selection.confirmed_attempt)
        if selection.trial is not None and selection.trial.attempt is not None:
            record["trial"]["attempt"] = str(selection.trial.attempt)
        directory_fd = os.open(self.directory, os.O_RDONLY | os.O_DIRECTORY)
        try:
            with NamedTemporaryFile(
                dir=self.directory, prefix=".selection-", mode="w", encoding="utf-8", delete=False
            ) as destination:
                temporary = Path(destination.name)
                try:
                    json.dump(record, destination)
                    destination.flush()
                    os.fsync(destination.fileno())
                    destination.close()
                    os.replace(temporary, self.path)
                    os.fsync(directory_fd)
                finally:
                    temporary.unlink(missing_ok=True)
        finally:
            os.close(directory_fd)
