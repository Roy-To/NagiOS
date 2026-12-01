# Nagi Desktop surface contract (Linux 0.1)

This crate defines the bounded typed NIPC v1 contract shared by the Linux 0.1
Desktop and first-party app adapters. It provides frame-copy payloads, an
app-side client, a Desktop-side per-child stream endpoint, and the
host-testable Desktop lease state machine.

## App-side API

Apps use `SurfaceClient<S>` over the per-child stream intended to be supplied
by the C3 launcher. This crate does not create or authenticate that stream.
The C2 Desktop assigns the surface route before an app can submit a frame.
`present_frame` writes the `frame-begin`, one or more `frame-chunk`, and
`frame-commit` events; `receive_input_event` returns only input events routed
by Desktop to that app's surface.

```rust,ignore
let (surface, ready) = SurfaceClient::from_inherited_stream(
    inherited_stream,
    b"org.nagi.notes",
)?;
let (mut frames, mut input, cancel) = surface.into_split()?;
frames.present_frame(width, height, rgba8_pixels)?;
// Run `input.receive_input_event()` on a dedicated reader task and forward
// events to the app loop, which continues its normal Session checks.
// Call `cancel.cancel()` when this app's Session or child lease is revoked.
```

The app entry supplies its connected Unix stream from C3's inherited fd 3
and its fixed package identifier. The first event must be a
`SurfaceReady` from Desktop to that package, with sequence 1 and the
correlation assigned to its surface ID and generation. The client uses that
correlation for its frames on the same stream. Callers that already know
their route can use `SurfaceClient::new` with a `Read + Write` stream.
Desktop binds the channel to the validated C1 Session, the exact C3 process
generation, and the server-assigned surface generation.
Apps receive no Session, process-generation, or authority token. NIPC envelope
IDs are routing/correlation fields and do not authenticate the peer; the
Desktop must validate the channel's authenticated owner before dispatch.

The Desktop's one-time `SurfaceReady` assignment initializes the app client
and supplies the maximum
per-frame dimensions. The app chooses each frame's raster width and height
within those maxima; those values do not choose the window's logical geometry
or placement. This API does not yet define a resize notification or device-pixel
ratio contract.

Frames are tightly packed RGBA8 bytes in little-endian channel order, with no
row padding. The current API baseline accepts dimensions up to 1024x768 and
copies at most 3 MiB per frame in chunks up to 256 KiB each. Each chunk remains
below the existing 1 MiB NIPC payload ceiling. The server exposes a new frame
only after a complete matching commit. Overlapping or malformed frame
transactions are rejected; after a transport/protocol error during a send,
the client channel is poisoned and must not be retried.

The event payload types are:

- `nagi.desktop.surface-ready@1`
- `nagi.desktop.frame-begin@1`
- `nagi.desktop.frame-chunk@1`
- `nagi.desktop.frame-commit@1`
- `nagi.desktop.input-event@1`

The current `SurfaceInputKind` covers physical `Key { code, pressed }`,
`PointerMotion`, and `PointerButton` events. `Key.code` uses Linux evdev
`KEY_*` codes, matching the values translated by `CalendarKeys` and carried in
`nagi-abi::InputEvent.code`; `pressed` carries press/release only, not evdev
key-repeat value 2. Key codes are not Unicode text.
This API does not define text commit, IME composition/preedit, or software
keyboard events. The fixed main SDK app contract inspected for this PR has no
shared NIPC text/IME event to reuse, so app-specific wire extensions must not
be introduced here. Text/IME delivery needs a shared Input Service/C2 contract
before it is claimed as implemented.

`SurfaceClient::receive_input_event` is a blocking read and should not run on
an app event loop that must periodically revalidate Session state. After
`initialize`, Unix stream clients can call `into_split` to get a
`SurfaceFrameWriter`, a blocking `SurfaceInputReceiver`, and a
`SurfaceInputCancel` handle. Keep frame production and the app event loop on
their existing cadence; run the receiver on a dedicated task and forward
events to the app loop for normal processing. `cancel` shuts down both local
directions of the shared channel and wakes a blocked reader. Desktop must also
close its peer endpoint when the bound Session or C3 child lease is revoked.
The split halves share one terminal state: a transport/protocol error on
either the reader or writer poisons both and shuts down the complete channel,
so the other half cannot continue using or wait indefinitely on it.
That production endpoint-close wiring is not present in the fixed main source
inspected for this contract, so the API alone does not prove prompt revoke
delivery or app teardown.

## Desktop-side API and authority boundary

The Desktop caller creates `SurfaceOwnerBinding` only from its trusted C1
Session and C3-owned process record, and supplies the exclusive per-child
`UnixStream` from the C3 launcher. The binding retains the exact C1
`SessionId::as_str()` value (up to C1's 128-byte identifier limit) without
hashing, truncating, or normalizing it; this value is owner-side metadata and
is not added to the app wire protocol. `SurfaceServer` sends the one-time
`SurfaceReady`, validates each app event's NIPC route and increasing sequence,
and passes decoded frame events through `SurfaceLease` with the retained owner
binding. A committed frame becomes visible only after the complete commit.
The assignment's exact `max_width` and `max_height` are retained by the lease;
an oversized `frame-begin` is rejected before pixel allocation, alongside the
protocol-wide 1024x768 cap. `focus`/`blur` and `dispatch_input` let the Desktop
route ordinary input only to its focused lease.

`SurfaceServer` does not authenticate the stream, create a C1 Session, or
prove C3 ownership. The C2 caller must retain and revalidate the real C1
Session, bind the stream to the exact C3 app-process record, and call `revoke`
when either owner expires. `revoke` closes both stream directions immediately;
the lease keeps committed pixels quarantined until `confirm_exact_reap` is
called with the same owner binding after C3 confirms that exact child's reap.
`receive_frame` and input writes can block and belong on a per-child worker,
not the Desktop input/focus loop. Before moving a server into such a worker,
retain `server.io_cancel_handle()?`. On Session/child revocation or timeout,
call `cancel_pending_io()` to poison the shared server channel and shut down
both stream directions, waking either a pending read or write. The terminal
worker path revokes the lease before returning the server. Once the worker has
returned, call `revoke()` explicitly, then wait for C3's exact reap and call
`confirm_exact_reap` with the same owner binding. If cancellation fails or the
worker does not return, do not treat the child as reaped or retire its lease.
`SurfaceServer::presented_frame()` returns `None` as soon as the shared channel
is cancelled, even before explicit lease revocation; the lease lifecycle and
exact-reap retirement gate remain unchanged.
The cancel handle only interrupts I/O; it carries no owner authority, does not
confirm process termination, and does not replace exact-reap confirmation. A
malformed event or peer close also poisons and closes the channel, hides the
last committed frame, and leaves its pixels quarantined until exact reap is
confirmed.
The numeric IDs and NIPC correlation metadata remain routing values, not
proofs or permission grants.

Ordinary input is not delivered while the surface is unfocused. Secure input
returns no app event and stays on C1's existing password path. Revocation
immediately hides the last frame and blocks new frames/input. Retained pixels
remain quarantined until the caller confirms exact reap for the same owner
binding; an unknown reap result must not be treated as success.

## Verification boundary

The crate tests cover typed payload bounds, complete frame copies, rejection
of overlapping/stale frames, focus-only ordinary input, secure-input
suppression, revocation and exact-reap quarantine, app-client routing, and
Desktop/app exchange over a Unix child stream. These are host contract tests.
They do not establish the production C1/C3 caller composition, authenticated
endpoint creation, Linux release integration, or guest acceptance. Those
remain separate integration and release gates; no app-side code should invent
a second wire or authority contract.
