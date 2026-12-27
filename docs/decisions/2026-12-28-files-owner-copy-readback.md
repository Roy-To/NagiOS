# Files owner copy readback after a completed mutation

Status: Proposed. Files owns the change. C1 reviews the owner and authorization boundary.

## Context

The Desktop-launched Files service constructs `OwnerScopedSandboxProvider`
in `user/nagi-init/src/linux_release_files_owner.rs`. Copy and Duplicate
share `copy_owner_scoped` in `apps/nagi-files/src/sandbox/owner_scoped.rs`.
It validates the source and destination, runs the copy under the active
owner scope, then reads the destination metadata to build the returned
entry. The metadata lookup can fail after the copy has completed. The
caller then sees an ordinary read error even though the destination may
already exist.

The Files broker already maps mutation results of kind `PartialFailure`
to `ReconciliationRequired` for Copy and Duplicate (#1391). The owner
provider's write path also uses `PartialFailure` when the write has
completed and its result metadata cannot be read. The proposed change
applies that contract to the copy provider's final metadata lookup.

## Options

- Return the lookup error as it is today. This preserves the precise read
  failure but omits the fact that the mutation already ran.
- Return `PartialFailure` at the destination when the final lookup fails
  after the copy succeeds. The existing reply tells the caller to refresh
  through its authorized read path before retrying.
- Retry the lookup in the owner or remove the destination on lookup
  failure. Retrying can hide a persistent failure. Removing the
  destination adds another mutation after the copy has already succeeded.

## Proposal

Use the second option. Convert only the final metadata lookup failure to
`PartialFailure` at the destination. Preserve existing validation,
copy and rollback handling, cancellation, and errors returned before the
final readback. A successful lookup still returns the actual destination
entry. Reconciliation uses the existing broker and authorized read path.
No owner API, grant, session lifetime, or on-disk format changes are
required.

## Verification

Use an isolated Linux Host owner fixture to force the result metadata
lookup to fail after a completed copy. Verify that the destination and
source still have the expected contents, that the result identifies the
destination as uncertain, and that the operation is issued only once.
Use the shared Copy and Duplicate path and existing broker reply coverage.
Check that an ordinary successful copy returns the destination entry and
that a pre-mutation rejection retains its existing error and leaves the
destination absent. Verify through the standard Files Host suite.
