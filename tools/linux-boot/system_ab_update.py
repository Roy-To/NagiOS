"""Stage and select verified System bundles in a private development directory."""

from collections.abc import Callable
from contextlib import contextmanager
from dataclasses import dataclass, replace
import errno
import json
import os
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory
from uuid import UUID

from main_image_evidence import BUNDLE_FILES, DIGEST
from system_ab_bundle import verify_bundle
from system_ab_selection import Bundle, Selection
from system_ab_state import SelectionState


def sync_directory(path: Path) -> None:
    descriptor = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


@dataclass(frozen=True)
class BootPlan:
    system: Path
    data: Path
    bundle: Bundle
    attempt: UUID | None
    initramfs_sha256: str
    rejected_trial: bool = False
    journal_attempt: UUID | None = None


@dataclass(frozen=True)
class BootHealth:
    bundle: Bundle
    attempt: UUID



class SystemUpdate:
    def __init__(self, directory: Path, data: Path, public_key: bytes, data_selection: bytes):
        self.directory = directory.resolve(strict=True)
        self.data = data.resolve(strict=True)
        if not self.data.is_file() or self.directory in self.data.parents:
            raise ValueError("the guest Data disk must be separate from the System store")
        self.public_key = public_key
        self.data_selection = data_selection
        self.state = SelectionState(self.directory)

    def _verify(self, path: Path, identity: dict) -> str:
        return verify_bundle(path, identity, self.public_key, self.data_selection)

    def _path(self, digest: str) -> Path:
        if not DIGEST.fullmatch(digest):
            raise ValueError("invalid fixed System digest")
        return self.directory / f"system-{digest}"

    def _verify_staged(self, digest: str) -> tuple[Path, str]:
        path = self._path(digest)
        try:
            identity = json.loads((path / "identity.json").read_text(encoding="utf-8"))
        except OSError as exc:
            if exc.errno != errno.EIO:
                raise
            raise ValueError("cannot read staged System identity") from exc
        if self._verify(path, identity) != digest:
            raise ValueError("staged System bundle differs from the stored selection")
        return path, identity["artifacts"]["initramfs.cpio"]

    def _stage(self, source: Path, identity: dict) -> str:
        digest = self._verify(source, identity)
        target = self._path(digest)
        if not target.exists():
            with TemporaryDirectory(dir=self.directory, prefix=".stage-") as work:
                staged = Path(work) / "bundle"
                staged.mkdir(mode=0o700)
                for name in (*BUNDLE_FILES, "build.json"):
                    shutil.copyfile(source / name, staged / name)
                (staged / "identity.json").write_text(json.dumps(identity), encoding="utf-8")
                if self._verify(staged, identity) != digest:
                    raise ValueError("staged System bundle identity changed")
                for path in staged.iterdir():
                    path.chmod(0o400)
                    with path.open("rb") as stream:
                        os.fsync(stream.fileno())
                sync_directory(staged)
                staged.rename(target)
        else:
            self._verify_staged(digest)
        sync_directory(self.directory)
        return digest

    def initialize(self, source: Path, identity: dict) -> None:
        with self.state.locked() as state:
            if state.path.exists():
                raise ValueError("System selection has already been initialized")
            state.write(Selection(Bundle("A", self._stage(source, identity))))

    def stage_update(self, source: Path, identity: dict) -> None:
        with self.state.locked() as state:
            selected = state.read()
            if selected.trial is not None:
                raise ValueError("resolve the existing trial before staging another")
            slot = "B" if selected.confirmed.slot == "A" else "A"
            state.write(selected.stage(Bundle(slot, self._stage(source, identity))))

    def _select_boot(self, state: SelectionState) -> BootPlan:
        selected = state.read()
        next_selection, bundle = selected.select_boot()
        rejected_trial = False
        try:
            path, initramfs_sha256 = self._verify_staged(bundle.receipt_digest)
        except (FileNotFoundError, ValueError):
            if bundle == selected.confirmed:
                raise
            bundle = selected.confirmed
            path, initramfs_sha256 = self._verify_staged(bundle.receipt_digest)
            next_selection = replace(selected, trial=None)
            rejected_trial = True
        if next_selection != selected:
            state.write(next_selection)
        attempt = next_selection.trial.attempt if next_selection.trial else None
        journal_attempt = attempt if next_selection.trial else next_selection.confirmed_attempt
        return BootPlan(path, self.data, bundle, attempt, initramfs_sha256,
                        rejected_trial=rejected_trial, journal_attempt=journal_attempt)

    @contextmanager
    def boot(self):
        """Hold the runner lock until the selected guest has stopped."""
        with self.state.locked() as state:
            yield self._select_boot(state)

    def run_boot(self, observe: Callable[[BootPlan], BootHealth | None]) -> BootPlan:
        """Promote only on readiness tied to the locked, current guest attempt."""
        with self.state.locked() as state:
            plan = self._select_boot(state)
            health = observe(plan)
            if health is not None:
                state.write(state.read().promote(health.bundle, health.attempt))
            return plan
