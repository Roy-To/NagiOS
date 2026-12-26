# Provisional M16 local AI channel

An isolated contract and Host fixture for one already bound connection per
Session/engine instance. Frame IDs correlate replies on that connection. The
trusted caller owns process identity and Session revalidation. No product caller
or public service registers these messages.

A four-byte big-endian length precedes a versioned, closed UTF-8 JSON body.
The provisional limits are 128 KiB per frame, 8 KiB per prompt, and 16 KiB per
answer. They are test bounds pending engineering and compatibility review,
not product defaults. A peer must reject messages sent in the wrong direction
and terminate the stream on malformed or incomplete frames.

A normal request goes through running, approved, and sending. Approval requires
that engine work has completed. Cancellation or expiry while running enters
stopping, rejects new work, and discards late results. The trusted engine owner
acknowledges the matching request only after its work has stopped. If the owner
cannot confirm within the provisional one-second stop budget, it closes the
channel and ensures the old work has stopped before reusing the engine. The writer claims
sending once while serializing transitions, then writes outside that critical
section under a separate final deadline. Expiry of the work deadline alone
does not interrupt sending. Explicit cancellation or Session revocation may
discard an in-flight result, and a partial or late terminal write closes the
connection. The integration must revalidate the Session before publishing any
result and discard stale data already buffered in the transport. This crate
does not own threads, clocks, watchdogs, or authorization.

Run the synthetic Host fixtures with
`cargo test --locked --manifest-path crates/nagi-local-ai-channel/Cargo.toml`.
