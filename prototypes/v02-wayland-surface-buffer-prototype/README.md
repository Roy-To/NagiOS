# Linux 0.2 Wayland surface buffer prototype

This standalone, host-only prototype explores the Linux 0.2 per-surface buffer
shape described by DEC-108. It stores a front/back RGBA8 snapshot pair in
Smithay's user data for one WlSurface at a time. Each slot retains the existing
C2 SurfaceOwnerBinding, enforces the C2 surface dimensions and increasing frame
IDs, and follows the C2 Active -> RevokedAwaitingExactReap -> Retired lifecycle.
Revocation hides both buffers; only an exact owner match releases them.

This does not change the Linux 0.1 typed NIPC frame-copy path. The prototype
does not reuse the NIPC frame wire for the 0.2 Wayland path, create Wayland
globals, install a product commit hook, render, or connect a product Desktop
caller. With `smithay-integration`, its host-only adapter reads the current
buffer assignment from a committed `WlSurface`, then copies an
ARGB8888/XRGB8888 wl_shm buffer into the owner-bound RGBA8 slot after checking
the assignment, dimensions, stride, offset, and pool bounds. Other SHM formats
are rejected; ARGB alpha is preserved and XRGB is imported as opaque. The
adapter can register a typed Smithay post-commit hook and returns its `HookId`
for removal when revoking the surface. It does not send `wl_buffer.release` or
retain the proxy; Smithay's normal `on_commit_buffer_handler` remains
responsible for release after the copy. It does not establish browser
connectivity, guest/runtime acceptance, real C1/C3 composition, buffer reuse
performance, or a total memory budget across many surfaces.

The candidate Smithay dependency is pinned to 0.7.0. The API and backend
selection remain provisional. Do not interpret these host tests as 0.2 feature
activation or 0.1 acceptance.
