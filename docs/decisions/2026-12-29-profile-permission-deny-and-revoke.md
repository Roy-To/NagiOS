# Profile-owned permission denial and revocation

Status: Proposed for M28.06.

The authenticated Desktop owner should persist explicit denials and revocations
of existing allows in a dedicated snapshot held by the existing Profile owner.
It derives the principal, registered capability, and scope from the live Session
and the existing operation. The application cannot select the Profile or snapshot
object. The operations do not grant permissions or change an application
declaration.

Revoke an allow only if the grant ID, principal, capability, and scope match
within the same store transaction. Keep the exact scope comparison so a request
for a child resource cannot revoke an allow covering a parent. Leave explicit
denials intact. Keep the existing versioned policy document and its validation.
The old caller-facing permission contract remains unchanged until the owner
and normal authorization path are wired together.

The Profile owner must distinguish an unapplied write from an unknown result.
If publication may have succeeded but durability is unconfirmed, withhold
success and refuse authorization from that store until safe readback is
established. A visible snapshot alone does not confirm parent directory sync.
An older system without this owner path cannot enforce the new decisions.
Keep the dedicated snapshot intact and require a compatible system to reopen
it. Reverting cannot be counted as satisfying the restart guarantee.

The owner adapter uses the exact-match revoke transaction and applies each
restriction with one compare-and-replace on the reserved object. It returns
conflict, unavailable, and unknown outcomes to the caller. Policy reads
validate the retained directory and lock and sync the directory while holding
its exclusive lock. The provider that encountered an uncertain write refuses a
policy read, even when inspection can see the published bytes. A fresh provider
can establish a confirmed read without retrying the write.
PID 1 issues a dedicated permission handle only from the authenticated
interactive admission and selected Data mount. The handle holds the exact live
Session across each restriction or confirmed allowed effect. Generic Profile
snapshot issuance refuses this kind. Wiring the trusted Settings command and
the normal authorization callers is a separate step; they must still enforce
all of the operation's existing gates. This read-only gate refuses a selected
one-shot grant because it cannot durably consume the grant.
Acceptance also requires a fixed Linux image to demonstrate an allowed
control request, explicit denial and revocation, continued refusal after a
restart on the same Data, and isolation from a different Profile.
