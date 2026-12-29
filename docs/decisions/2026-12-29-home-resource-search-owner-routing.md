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
metadata. An unavailable target carries the same status whether the provider
is absent, cannot read, or lacks permission. Omitted resources contribute
neither rows nor counts. Local app-name and Activity searches retain their
existing paths. Any later request to open a resource must bind the opaque ID
to the same owner and recheck the current Session and authorization.

## Scope and verification

This change gives the existing Search response a fixed destination mapping.
Its wire fields and version stay the same. An older producer that claims a
different application for a result is rejected. The current product sends
only empty or unavailable resource replies. No grant, provider dispatch,
package manifest, persistent format, or release image changes in this step.
The channel tests cover matching owners, cross-owner and unrelated app IDs,
and unchanged empty or unavailable replies. Product provider and typed Open
integration will need separate Linux acceptance.

See the [Home owner channel design](../architecture/home-owner-channel-0.2-design.md)
and [provider identity decision](ADR-0014-search-provider-identity-and-m19-ownership.md).
