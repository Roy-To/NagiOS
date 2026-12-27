# Linux notification and background job runtime owners

Status: proposed for 0.2 (M14.02 and M13.07)

## Context

[DEC-096](../product-decisions/DEC-096-settings-notifications-context-adaptive-staged.md)
calls for a typed notification service. [DEC-095](../product-decisions/DEC-095-app-lifecycle-linux-supervisor-runtime-research.md)
gives native process lifecycle to the Linux supervisor. The notification core
and job scheduler implement their operation contracts on the host today.
Product acceptance requires an authenticated service caller and the existing
owners for live sessions, profile Data, and process lifecycle.

## Notification service (M14.02)

Use one supervised Notification Service. It owns notification policy
evaluation and lifecycle transitions. The existing Linux supervisor owns
registration, readiness, shutdown, and restart. Readiness requires authenticated
service transport and a usable profile Data adapter. A profile whose snapshot is
corrupt enters the core's read-only recovery state.

Use typed requests for publish, query, mark read, and dismiss over the existing
service registration and authenticated call mechanism. Resolve the source from
the registered peer and the profile from its live Session through
[NotificationAdapters](../../crates/nagi-notification-core/src/service.rs).
Apply the operation's current authorization before reading or changing state.
The caller cannot select a profile by identifier in the request. Home consumes
the same typed view; its display ownership is a separate decision. An action
descriptor never executes an action or conveys authorization.

The existing Profile/Data owner holds the notification object and hands the
service a profile-scoped adapter. Map
[NotificationPersistence](../../crates/nagi-notification-core/src/store.rs)
to the existing
[SnapshotStorage compare-and-replace contract](../../crates/nagi-persistence-contract/src/lib.rs).
Reuse the revisioned snapshot envelope and the owner-bound access pattern in
[ProfileSnapshotStorage](../../crates/nagi-profile-volume-owner/src/lib.rs).
Use the snapshot body and generation from the same read. A stale writer receives
a conflict. An uncertain write receives no successful acknowledgement until an
authoritative read resolves it. Keep the core's redaction and recovery checks
ahead of persistence and delivery. Host implementation can exercise the typed
adapter before an approved notification object and payload binding are
available. Product persistence requires that binding.

## Background jobs (M13.07)

Use the existing [job scheduler](../../crates/nagi-job-scheduler/src/lib.rs)
for scheduling and state transitions. Register its typed service with the
Linux supervisor. The reference management app submits a typed request under
its live Session. The runtime maps the handler reference to an existing,
explicitly registered service and the supervisor owns its process identity,
readiness, exit, and exact child cleanup. The request carries neither a command
nor an executable path.

[JobAuthorization](../../crates/nagi-job-scheduler/src/authorization.rs) uses
authenticated caller and owner context. Recheck authority before each start,
retry, or recovery. A saved owner reference cannot authorize a future start.
For the reference managed app, logout or revocation ends the Session-bound
work; an earlier request cannot start a child in a later Session. Only
the supervisor's result for the reserved execution and a matching typed
completion can mark the job complete. Durable job state, when required, is
owned by Profile/Data through the existing job record codec and
[JobStore](../../crates/nagi-job-scheduler/src/store.rs).

## Alternatives and scope

Putting both services inside the desktop would tie their lifecycle to the UI
and would give the desktop a second route to profile storage. Giving each
service independent storage and process controls would duplicate ownership,
access checks, and recovery. Supervised services are the chosen composition
because they reuse the existing lifecycle, session, and Data boundaries.

This decision adds no permission, changes no on-disk format, and grants no
additional authority to Home or a background worker. If an existing service
route, approved Data object, or package is unavailable, implement the adapter
in host scope and record the missing product binding before requesting a
separate decision.

## Acceptance

- Notification: through the Linux service, publish, query, mark read, and
  dismiss the same ID under one Profile. Check that a different Profile and
  an ended Session cannot read or change it. Reopen through the Data owner and
  verify the recorded state; an interrupted commit leaves the prior generation
  or the applied generation visible in full.
- Jobs: through the Linux supervisor, launch the reference management app and
  observe the registered background worker start and finish once for the same
  JobId and Session. A denied queued request never starts a child; interruption
  and logout are observable and do not replay the old run.
- A host receipt documents adapter behavior. Linux product acceptance requires
  the same identities and outcomes from the normal service path in a fixed
  image.
