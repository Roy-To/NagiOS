# Files search index snapshots

Status: proposed for boundary review · 2026-12-29

## Decision

The Files profile storage owner keeps the last committed search snapshot in its
reserved directory. The snapshot uses the existing Search metadata format and
two-slot guest backend. Each row contains Files provider identity, the owner’s
durable object ID, and bounded discovery metadata. The Files owner supplies and
revalidates the current Profile, Session, exact application launch, and search
consent through the existing authority checks.

The ordinary Files search walks live, currently authorized entries. A snapshot
hint can resolve a row only after Files rechecks the current path and durable
ID. Missing or stale hints leave that live search available, including results
created or renamed after capture.

After a successful authorized reply, the broker may refresh the snapshot. It
coalesces changes, stages the new generation, and publishes the manifest through
the existing launch and Session checks. Temporary contention or deadline expiry
leaves another authorized search able to retry. A fresh owner can reopen the
last complete snapshot on the same Data. An identical capture keeps the existing
generation. A new connection starts with the live search. It reuses the
in-memory hints from maintenance only after confirming the existing generation
or publishing a new one. Maintenance still performs synchronous storage I/O,
with checks for pending requests between operations.

## Compatibility and verification

Older Files versions continue to search the live directory and leave the
reserved snapshot intact. An absent or unreadable snapshot falls back to the
live search. On return to this version, Files checks current authority and
identity again, including after edits made by the earlier version.

The release test suite checks stale hints, publication refusal, interrupted
updates and reopening the same Data fixture. The real Linux guest restart and
the formal 0.2 acceptance run remain pending.

See [ADR-0014](ADR-0014-search-provider-identity-and-m19-ownership.md).
