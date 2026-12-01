# Linux 0.2 Wayland surface buffer prototype

This standalone, host-only prototype explores the Linux 0.2 per-surface buffer
shape described by DEC-108. It stores a front/back RGBA8 snapshot pair in
Smithay's user data for one WlSurface at a time. Each slot retains the existing
C2 SurfaceOwnerBinding, enforces the C2 surface dimensions and increasing frame
IDs, and follows the C2 Active -> RevokedAwaitingExactReap -> Retired lifecycle.
Revocation hides both buffers; only an exact owner match releases them.

This does not change the Linux 0.1 typed NIPC frame-copy path. The prototype
does not reuse the NIPC frame wire for the 0.2 Wayland path, create Wayland
globals, allocate wl_buffer resources, import shared-memory or DMA-BUF buffers,
render, or connect a product Desktop caller. It models the per-WlSurface state
that a Smithay compositor integration would attach after an authenticated
surface commit. It does not establish guest/runtime acceptance, real C1/C3
composition, buffer reuse performance, or a total memory budget across many
surfaces.

The candidate Smithay dependency is pinned to 0.7.0. The API and backend
selection remain provisional. Do not interpret these host tests as 0.2 feature
activation or 0.1 acceptance.
