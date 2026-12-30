# Home resource search owner routing

Status: proposed for boundary review · 2026-12-29

## Decision

Home uses the existing version 1 Search request on its authenticated Desktop
owner channel. Files and Notes answer through their existing authorized
providers. The owner derives the destination application from the Search
target. Files owns file and folder results. Notes owns note results. Both
channel endpoints reject an answer whose application differs from that
mapping. An opaque object ID is interpreted by its owner and remains separate
from the application ID and the displayed title.

The owner applies existing authorization to each provider before reading
metadata. Each provider has one bounded lookup slot. A slow provider leaves
any results that the other provider completed before the reply deadline. An unavailable target carries the same status whether the provider
is absent, cannot read, or lacks permission. Omitted resources contribute
neither rows nor counts. Local app-name and Activity searches retain their
existing paths. The version 3 `open_search_object` request carries only the
Search target and opaque ID. The owner must resolve it against the last visible results
actually sent on that channel and recheck the current Session and
authorization before opening. A new search or closing Home discards the
previous results. Until a provider supplies those results, the operation
returns the ordinary `open_refused` reply.

The channel records only target and opaque ID for items actually written in
the last completed Search reply. The frame size can exclude items from the
provider's candidate list. New Search requests clear those prior IDs before
any result arrives, including when a later command overtakes the Search.
Owners check the outstanding request against the returned IDs before resolving
the resource. An unlisted ID receives the usual refusal regardless of its
existence.

## Home client

Home searches the Files and Notes targets whose apps are in the Desktop
owner's installed and launchable list. It shows local app results while the
owner searches. Only the reply for the current query can add resource rows.
The row uses a local display key and retains the target and opaque token from
that reply for the selection request. It displays an unavailable target
without a reason. Starting another query or closing Search clears the rows
and their tokens.

The Home client keeps the newest unsent query while one search is in flight.
An explicit open may overtake a search while its reply is pending or
arriving in fragments. The client buffers at most one frame and can send
the open between bounded reads. It finishes decoding the search frame
before reading the answer to the open. The channel verifies reply order and
discards the rows of an overtaken search.
At the search display deadline, Home marks the targets unavailable and
retains the channel so an explicit open can overtake the expired lookup.
It drains a late or partially delivered search frame within a separate
deadline, without displaying its rows. An invalid frame or an incomplete
drain closes the channel.
The Desktop and resource owners authorize the operation and perform the open.

## Live provider authorization

The 2026-12-29 product decision permits one Home-only capability for
searching and requesting that a returned resource open. The proposed signed
manifest name is `home.resources.search`. It remains outside the
consent-free grants in ADR 0076. The channel derives the caller and the
current profile from the admitted Home launch. Request text and resource IDs
carry no profile or application authority.

Files and Notes keep separate, default-denied choices for the active profile
session. The provider checks the choice and the live launch before querying
its own profile storage and again before returning any rows. Home receives a
bounded list of matched labels and opaque result IDs. The selected resource
opens through its own app. Home receives neither the resource contents nor a
general-purpose listing or mutation API.

An unavailable provider and a denied provider have the same reply shape.
Revocation invalidates pending results and previously issued selections for
that provider. The revocation path must also clear already displayed rows
and counts before reporting completion. Closing the Home launch is sufficient
if its window and outstanding operations are retired. Logout retires the
whole channel and both choices. An open checks the current choice and
session again before dispatch. Profile changes start a new channel with no
previously issued selections.

The Notes owner uses the Notes attachment for the active Desktop Session. It
projects matching live titles and object IDs from Notes summaries with
the existing text normalization. When opening a result, the owner checks
that this channel returned the selection and that the same profile still
has a live note. The existing application handoff admits Notes after the
exact Home child exits. Files uses its own storage and location authorization.

Files uses the Files attachment for the same Desktop Session and its normal
enumerate and read authorization. This candidate matches file and folder
names with an already assigned owner ID. It projects the name, kind and
an opaque per-reply token. Matching parent paths and tags is reserved for
Files itself.

The Files owner retains the location and durable ID from the current reply.
A new query invalidates the mapping. An open checks the returned token,
then checks the active Session, consent and the current Files entry. After
the exact Home child exits, PID 1 admits the Files child in the same Session.
Its optional startup flag carries no location or ID. The Files owner permits
the handoff only on that child's first request. It reads the bounded preview
or the folder's first page from the descriptor whose durable ID matches.
The Files client presents that first page without reopening the folder path.
A missing or replaced entry fails closed. The ordinary Files launch and
owner requests still work.

On a build with Home, Notes and Files, F7 opens Desktop confirmation for
Notes search, and F8 opens it for Files search. Only a visible Home surface
can trigger the shortcut. The default action cancels. Upon confirmation,
Desktop drops pending Home launches, stops the broker and clears the
displayed Home surface. It changes only the selected provider's decision
after the exact Home child and broker have retired and the Session is still
live. The user can then reopen Home. The next login starts with both choices
denied.

A signed Home search declaration is a prerequisite for granting either
permission. The current development Home manifest retains its two existing
grants. Guest verification needs a separately admitted package that declares
the search capability.

## Scope and verification

Version 1 keeps its Search and OpenSearchObject fields and fixed result owner
mapping. The channel tests cover cross-owner and unrelated app IDs, empty
or unavailable replies, and the requirement for a returned selection.
Release Desktop Host tests also cover the per-Session decision defaults,
the signed-declaration gate, the title-only projection, removal of Notes
rows without affecting Files, the Desktop shortcut, and glyph coverage.
Opening real Files and Notes resources and exercising the full consent
lifecycle require Linux guest acceptance.

See the [Home owner channel design](../architecture/home-owner-channel-0.2-design.md)
and [provider identity decision](ADR-0014-search-provider-identity-and-m19-ownership.md).
