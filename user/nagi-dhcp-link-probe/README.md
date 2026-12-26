# DHCP link prototype

An isolated Host model for the owner side of an udhcpc integration. Tests
inject a selected link's client outcomes and a monotonic clock. The model
publishes address, router and DNS together after a successful bind. Renewal
replaces the inputs and advances their generation; stale events, link loss,
timeout and renewal failure cannot republish a previous lease.

The model has no sockets, DHCP packet parsing, routing changes, product
caller or persistence. A real adapter must authenticate its own client process,
translate its exits and lease notifications, and publish the current
generation to the existing network broker. Backend and packaging choices are
still subject to the S-3 decision.

Run the injected-link cases with `cargo test --locked --manifest-path
user/nagi-dhcp-link-probe/Cargo.toml`.
