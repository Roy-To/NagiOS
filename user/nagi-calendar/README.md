# Calendar Linux product entry

This standalone package consumes the connected Desktop AF_UNIX stream inherited
from C3 on fd 3. It validates the descriptor, reads C2's server-assigned
`SurfaceReady`, and exposes the bounded frame writer, blocking physical-input
receiver, and cancellation handle. The route metadata and input events are not
C1 Session, C3 process, focus authority, or text/IME input.

`user/nagi-init/manifests/org.nagi.calendar.manifest` selects the normal product ID and
`nagi-calendar-product` entry. It requests only the existing compact surface
class and no generic grants. C3 assigns a distinct non-root UID/GID; those
credentials are not selected by this manifest. C3 fixed Calendar UID/GID
`65529` at `d99c2d7bcc81545b4dde996ec635b24cef83f632`. C1 must issue the
dedicated Calendar root for the same attached Session.

The existing PID 1 Calendar session contract initializes a missing typed
snapshot only after the owner grants a one-time initialization claim, and
confirms an applied revision with exact readback. The child-side C1 provider
must preserve that initialization rule, retain its owner-assigned Data
ObjectId, and place Calendar EventIds only inside the serialized snapshot body.
Every product store effect must execute within the same live C1 Session guard.
No such C1 child provider/root is present at this fixed source base, so the
product runtime starts with `UnavailableProductCalendarStore`; all event reads
and writes return `ProductStoreUnavailable`. It never falls back to host files
or an in-memory store.

When the C1 provider is absent, the product binary presents Calendar's
existing localized load-failure message as a first C2 surface frame. The
normal PID 1 launch passes the selected locale with the existing
`--locale en-US|ja-JP` argument used by Files; the C2 `SurfaceReady` wire
contract remains unchanged. The frame remains visible until Escape or the
surface stream reaches EOF. Production Desktop peer-close-on-revoke delivery
is not established by this fallback. It is display-only: it does not read the
unavailable store or claim that the agenda is empty. The normal agenda/edit
loop and the C1 Session-bound provider are still not connected, so persistence
remains unavailable. No `libnagi` functions are called.

## Build and package material

The product target is `nagi-calendar-product` with feature
`linux-product-entry`. `nagi-calendar-package-prep` invokes the existing
`nagi-package::build_xapp` using a zero-filled signature placeholder, then
extracts the exact XAPP signed-region preimage. Its output is unsigned and not
launchable. It does not load or use a private key.
