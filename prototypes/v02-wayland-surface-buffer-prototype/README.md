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
host with libxkbcommon and XKB data for the US layout and its Dvorak variant.
The keymap test switches between `us` and `us(dvorak)` on the synthetic seat.
If needed, set `XKB_CONFIG_ROOT` to the XKB data directory.

The tests connect each synthetic Wayland client to Smithay over a private
socket pair. They cover xdg-shell configure acknowledgements, resizing, independent
toplevels, keyboard focus changes, pointer motion and output scale updates.
SHM checks cover the owner-bound pixel copy, duplicate hook rejection, buffer
identity on replacement and release on detach or surface destruction.

### Compositor-provided clipboard text

The `clipboard::compositor` test first asks the client to send its UTF-8
selection to the compositor. On the same synthetic seat the compositor then
offers different text, cancelling the original source once. The client reads
the new offer through `SelectionHandler::send_selection` and receives an empty
selection when the compositor clears it. The compositor reads from a private
socket and serves both a socket and an anonymous pipe after a cancelled paste.
The test uses fixed text and never accesses the system clipboard.

### Client-provided clipboard text

The [clipboard design note](../../docs/architecture/wayland-clipboard-host-prototype.md)
describes the seat, selection and offer lifetimes. The tests check UTF-8 text
transfer through a private descriptor and cancellation on clear. They also
check that a client with only pointer focus cannot overwrite the selection
and gets a fresh offer for the original source when keyboard focus returns.
Only the synthetic client supplies and receives the bytes. There is no bridge
to a system clipboard, real input devices, product authorization or storage.

A separate test (`clipboard::peers`) binds two clients on the same seat
before the sender sets a selection. The background client receives no offer
and cannot replace the selection. Once it gains keyboard focus, it can
request the original UTF-8 bytes and clear the selection. The pointer stays
on the sender, which handles the transfer and receives one cancellation.
Isolation between processes or profiles remains unverified.
