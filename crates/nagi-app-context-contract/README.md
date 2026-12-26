# Provisional M20 application context contract

An app explicitly publishes a typed document and selection reference. The
trusted caller binds publication to the verified execution. The logical App
Session ID survives reconnection from the owner's checkpoint record; the new
execution republishes its own context. Stale execution IDs cannot publish or
detach the current view.

The owner evaluates reader policy at each acquisition, first for application
context and then for each requested object and exact revision. Denied object
fields appear absent. IDs carry no privilege. The owner is responsible for
authenticating peers, choosing and verifying the stored record, deriving scope,
and evaluating current permission, capability, policy, and provenance. The
crate defines the record's logical contents and has no on-disk format, wire
format, or product integration.

Run `cargo test --locked --manifest-path crates/nagi-app-context-contract/Cargo.toml`.
