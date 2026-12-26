# Provisional M11 settings watch contract

Capture a snapshot when subscribing, then ask for changes after the last applied
cursor. Language, notification enablement, and model preference share one
revision sequence within a settings scope. Each effective update advances it
once. A lost history range or a different stream returns a full snapshot, so a
consumer can replace its view before applying any new changes.

The scope owner serializes updates that have passed the existing access checks.
It supplies a distinct stream ID for each scope and incarnation and chooses a
bounded history length. This standalone fixture has no transport, persistent
representation, or product routing. The example setting values are provisional.

Run `cargo test --locked --manifest-path crates/nagi-settings-watch-contract/Cargo.toml`.
