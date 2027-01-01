"""Selection rules for the Linux development runner's System A/B trial."""

from dataclasses import dataclass, replace
from uuid import UUID, uuid4


@dataclass(frozen=True)
class Bundle:
    slot: str
    receipt_digest: str


@dataclass(frozen=True)
class Trial:
    bundle: Bundle
    attempt: UUID | None = None


@dataclass(frozen=True)
class Selection:
    confirmed: Bundle
    trial: Trial | None = None
    confirmed_attempt: UUID | None = None

    def stage(self, verified: Bundle) -> "Selection":
        if self.trial is not None:
            raise ValueError("resolve the existing trial before staging another")
        if (self.confirmed.slot, verified.slot) not in (("A", "B"), ("B", "A")):
            raise ValueError("candidate must use the inactive System slot")
        return replace(self, trial=Trial(verified))

    def select_boot(self) -> tuple["Selection", Bundle]:
        """Return the selection to persist before launching the chosen bundle."""
        if self.trial is None:
            return self, self.confirmed
        if self.trial.attempt is not None:
            return replace(self, trial=None), self.confirmed
        return replace(self, trial=replace(self.trial, attempt=uuid4())), self.trial.bundle

    def promote(self, healthy: Bundle, attempt: UUID) -> "Selection":
        if (
            self.trial is None
            or self.trial.attempt is None
            or self.trial.bundle != healthy
            or self.trial.attempt != attempt
        ):
            raise ValueError("readiness receipt does not match the active trial boot")
        return Selection(confirmed=healthy, confirmed_attempt=attempt)
