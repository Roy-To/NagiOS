# Linux 0.2 Wayland surface buffer prototype

This standalone, host-only prototype explores the Linux 0.2 per-surface buffer
shape described by DEC-108. It stores a front/back RGBA8 snapshot pair in
Smithay's user data for one WlSurface at a time. Each slot retains the existing
C2 SurfaceOwnerBinding, enforces the C2 surface dimensions and increasing frame
IDs, and follows the C2 Active -> RevokedAwaitingExactReap -> Retired lifecycle.
Revocation hides both buffers; only an exact owner match releases them.

This does not change the Linux 0.1 typed NIPC frame-copy path. Only the
host fixture creates Wayland globals. With `smithay-integration`, the adapter reads the current
buffer assignment from a committed `WlSurface`, then copies an
ARGB8888/XRGB8888 wl_shm buffer into the owner-bound RGBA8 slot after checking
the assignment, dimensions, stride, offset, and pool bounds. Other SHM formats
are rejected; ARGB alpha is preserved and XRGB is imported as opaque. The
adapter permits one active import hook per surface. Removing its Smithay
`HookId` allows a new registration after any in-flight callback finishes.
The hook only copies the pixels. Smithay's normal `on_commit_buffer_handler`
remains responsible for `wl_buffer.release`. It does not establish browser
connectivity, guest/runtime acceptance, real C1/C3 composition, buffer reuse
performance, or a total memory budget across many surfaces.

The candidate Smithay dependency is pinned to 0.7.0. The API and backend
selection remain provisional. Do not interpret these host tests as 0.2 feature
activation or 0.1 acceptance.

## Host session

Run `cargo test --locked --features host-session` in this directory on a Unix
host with libxkbcommon and XKB data for the US layout. If needed, set
`XKB_CONFIG_ROOT` to the XKB data directory.

The test connects one Wayland client to Smithay over a private socket pair.
It checks the initial xdg_toplevel size and configure acknowledgement, a
2×2 ARGB8888 SHM commit through the existing owner-bound hook, keyboard
press/release and pointer motion on that window, focus loss, close, detach,
buffer release and destruction. The owner, key and pointer events are
synthetic. No external display, input device or product authority is used.
