# Local AI PID 1 launch owner draft

The default build and the release manifest leave local AI launch disabled.
This draft adds the stand-alone transition model in
`user/nagi-init/src/linux_local_ai_launch_gate.rs`. It is exercised as a Rust
test crate and does not register a PID 1 service or connect Home.

| Phase | Integration with the existing owners |
|---|---|
| Admission | On the first authorized request, use the current C1 Session effect to check the app, profile and Session generation. The trusted image owner supplies one verified generation and opened artifact handles. The Resource Manager supplies the memory reservation. The launch ticket is private to the owner. |
| Launch and isolation | Extend the existing C3 process owner for this optional per-Session child. Preflight resolves only the selected verified executable. Pass one inherited private channel and the read-only model handle. Require the reviewed filesystem and network policy before dispatch; admission fails closed if the existing owner cannot enforce it. No credentials, general app-data root, Home socket, or network service are passed to the engine. |
| Publish | Correlate the separate AI channel with both the exact C3 process generation and the live C1 Session. A fresh live-effect check gates delivery. No output is delivered when the Session or exact process stopped being current. Blocking startup and process I/O occur outside the C1 gate. |
| Stop and reap | Revoke the slot and close the channel first. Use the existing C3 bounded stop on the owned pidfd, then use the PID 1 reaper for that exact process generation. Keep the slot unavailable and retain artifact/reservation ownership while stop or reap is unresolved. A late successful spawn for a revoked ticket is stopped before publication. No-child receipts refer to the exact start attempt. |
| Absence | Disabled configuration or a missing model leaves local AI unavailable. Normal boot, Home, and foreground app activity have no dependency on the AI child. |

`linux_init_c3_system_service_owner.rs` provides the existing revoke-before-stop,
pidfd ownership, exact reap, and quarantine behavior that the integration must
preserve. The disabled-by-default owner adapter now holds the admitted
resource lease and a real Unix transport, closes both transport directions
on revocation (including a late start), and keeps the lease until the exact
C3 reap or a matching no-child receipt. C3 owns the long-lived slot. A
short-lived Session borrows the slot and closes its transport when dropped;
C3 can still retire the child afterward. Unexpected loss of the C3 slot
itself quarantines any unresolved lease for the process lifetime rather
than making its resources available again. Delivery stays inside the C1
live effect.

The C3 candidate binds the launch to the opaque spawn instance and the
existing launch record. Only a `Complete` result from the C3 terminal ledger
with its exec-gate disposition can retire the resources. An observed exit,
an unknown result, a reused numeric PID, or another launch record cannot
retire the slot. The adapter does not create a second reaper or send signals.
An uncertain exec-gate release still requires complete C3 cleanup before
retirement.

The candidate tests use real Unix sockets, synthetic C3 identities and a
fixed memory measurement with the shared Resource Manager admission account.
The authenticated C1 entrance, trusted image handles, real C3 spawn and
runtime measurements are still integration inputs. The candidate does not
register a PID 1 service or change the sandbox.
