# Activity opening and logical app sessions use the authenticated profile

Status: proposed
Date: 2026-12-28
Scope: M25.03 and M20.03

## Context

Home can express an Activity open action, and the History crate supplies
`ActivityStore`, `open_event_target`, and a bounded in-memory ledger. The
production Desktop does not yet deliver this Home action to an
authenticated Activity owner. The existing Home discover and launch grants
in ADR 0076 do not grant access to profile data.

`nagi-app-context-contract` separates a `LogicalSession` from the live
execution and its published context. The Host restart test exercises this
separation. The Desktop's placement-derived `AppSessionId` identifies
a live launch. A durable logical ID needs its own owner.

## Proposal

### M25.03 | Open a Notes target from Activity

Run the Activity writer and reader behind the Desktop's authenticated
owner, using the C1 login lease for the active profile and its existing
Data ownership. The Desktop derives the viewer from the live Session
and the authenticated Home connection. Home may submit a selection from
the existing filtered Activity view. The owner resolves the selected
event and applies `open_event_target` in its existing order: event
visibility, exact target lookup, target authorization, then app open.

For Notes, use the existing profile-bound Notes attachment and live
Session revalidation. Load the current document by the authorized
object ID. Check that the returned ID matches and the document is live.
If the event or document has disappeared, or the connection or lease
has expired, return a failure. A list-selection fallback can open an
unrelated note, and a historical-revision read can return an already
deleted note. Neither belongs in this path. Keep document contents in
Notes and keep the History redaction and profile rules for the view.

Start with the bounded existing `ActivityStore` in the Host composition.
A production Activity store must use the existing approved profile Data
interface and an approved representation. M25.03 verifies an open from an
event in the same authenticated profile. Any claim of history surviving
restart requires separate evidence from the durable provider.

Alternatives considered: giving Home a profile directory, or reusing the
legacy VFS history archive directly. The first broadens Home's authority.
The archive lacks the existing `ActivityReadStore` visibility and
target authorization boundary. Keeping dispatch and authorization with
the existing owners preserves those checks and the two Home grants.

### M20.03 | Persist a logical session through the existing profile owner

The authenticated Desktop session owner chooses the app and profile
from the C1 lease and the verified launch record. Ask the existing
profile Data owner to store and read the current typed `LogicalSession`
for that scope through the approved snapshot provider. Scope the initial
implementation to one resumable logical session per profile and app.
The logical record carries the app scope and the logical ID. The
existing placement ID remains the runtime launch identifier.

On process restart, revalidate the C1 lease and launch, read the
canonical record for exactly that scope, then bind it using
`ContextSession::resume` and the new execution identity. A record
from a different profile or app cannot be resumed. Treat an unknown
store outcome as unresolved until the same record is read back. Clear
published context on detach and begin the new execution with an empty
view. Authorize each subsequent publication from the current execution.
The checkpoint carries no grants, handles, old execution identity,
selection, or document context.

Alternatives considered: persisting the whole Context view, or resuming
from the placement ID. The former carries execution-bound state across
the authentication boundary; the latter has no durable meaning.
Keeping a separate logical record limits the checkpoint to the
existing contract. C1 must confirm an existing owner-reserved slot and
approved representation before persistence is wired. The Host
composition can use the typed contract while that is confirmed.

## Verification

Host: the existing Notes fixture must open the same visible object,
and fail for another profile, deletion after selection, or a revoked
Session. The logical-session Host test must restart into a fresh
execution, restore only the logical ID, and refuse old execution and
cross-scope publication.

Target: run a development image after the shared owners are connected.
Open a Notes event through Home and verify the exact document. Restart
the app with the same profile Data and a fresh authenticated execution,
then verify the same logical ID and an empty initial context. These
checks leave release acceptance independent.
