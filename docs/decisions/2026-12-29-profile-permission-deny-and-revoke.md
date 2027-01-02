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

## First enforced operations (2027-01-02)

Home's searches of Files and of Notes are the first operations that read the
saved policy. The policy is read last, after the signed declaration, the
Supervisor, this Session's consent, and the live Session. It can only refuse:

- an explicit denial refuses the search and the opening of its results;
- no saved record leaves the result of the other checks unchanged;
- a policy that cannot be opened, confirmed, or decoded refuses.

`with_allowed_effect` is not used here, because no product path saves an allow
and requiring one would refuse operations that the user never denied.

The saved identity reuses existing product identifiers. The principal is
`org.nagi.home`, and the capability is `home.resources.search`. The scope is
`Opaque`, with that capability as its namespace and the application that owns
the searched resources, `org.nagi.files` or `org.nagi.notes`, as its resource.

A denial is saved without an expiry. Setting the clock back to before it was
saved does not lift it.

## Saving and lifting a denial (2027-01-02)

Desktop's own F7 (Notes) and F8 (Files) confirmation is the only place that
saves or lifts a denial. No channel message, app, or AI request leads to either.

- While the search is allowed or undecided, the screen also offers to refuse
  from now on. Cancel keeps the initial focus, and Escape changes nothing.
- While a denial is saved, the screen offers only to undo it. Undoing it
  revokes the user's own denials of exactly that search. It adds no allow, and
  it first clears this Session's consent, so the next search needs the usual
  confirmation.
- A saved policy that cannot be read leaves the search refused, and the screen
  offers nothing to confirm.
- A refusal and a search reply have one order. Either the reply was written
  before the refusal is saved, or it is checked after the consent ended and
  carries nothing from that search.
- A change counts as saved only after a confirmed write and a read-back.
  Otherwise the screen says that saving was not confirmed.

Known limit: the screen does not tell whose denial is in force. Beside a System
or wider denial it would still offer the undo, the search would stay refused,
and the screen would say that saving was not confirmed. No product path writes
such a denial today; the change that adds one must also separate this screen.

Lifting a denial was approved by the product owner on 2027-01-02.
