# Wayland clipboard on a synthetic seat

This design note covers the [Linux 0.2 Host prototype](../../prototypes/v02-wayland-surface-buffer-prototype/README.md).
One synthetic client talks to Smithay over a private socket pair. The same
client acts as source and recipient. The test never opens a system clipboard
or stores clipboard history. The Linux 0.1 path stays unchanged
([DEC-108](../product-decisions/DEC-108-display-gpu-nagi-shell-oss-graphics.md)).

## Selection and transfer

The seat retains the current selection source. A focused client receives a
temporary offer for reading it. These objects have different lifetimes.

1. Bind `wl_seat` and `wl_data_device_manager` independently. Once both are
   available, create a `wl_data_device` for the seat. A new `wl_data_source`
   advertises only `text/plain;charset=utf-8`.
2. The keyboard-focused client calls `set_selection(source, serial)`. Smithay
   announces a `data_offer`, its MIME type and then `selection(offer)`. The
   recipient checks the offer identity before requesting any bytes.
3. For paste, pass the write end of a private socket pair to
   `wl_data_offer.receive` and drop the local copy. The source handles
   `wl_data_source.send`, writes the small synthetic UTF-8 payload and closes
   its descriptor. The receiver checks the exact bytes and EOF using a
   nonblocking read.
4. Clearing with `set_selection(NULL, serial)` cancels the source once and
   announces `selection(NULL)`. The client destroys the offer and source
   and releases the device.

## Keyboard focus

The compositor maps keyboard focus to a client through
`SeatHandler::focus_changed`. Smithay 0.7 skips that callback when focus
becomes empty. The fixture explicitly calls `set_data_device_focus` with
`None` on that transition. Otherwise, refocusing the same client leaves
Smithay with an unchanged recipient and the client receives no fresh offer.

When the client loses keyboard focus, it destroys its offer. Pointer focus
alone cannot install a replacement selection. On keyboard re-entry the
client gets a new offer and the original source serves the transfer.
A direct switch between two surfaces of the same client can keep the same
recipient and offer.

## Limits

The serial is synthetic. This fixture checks focus routing and cooperative
offer disposal. It does not establish serial validation, forced revocation
of a retained offer, or isolation between clients or profiles. Product use
would need authenticated session and process identities, clipboard permission
checks at transfer time, size and time limits, and cleanup on disconnect.
Drag and drop, primary selection and [Smart Paste](../product-decisions/DEC-056-smart-paste-semantic-transfer.md)
are outside this experiment.

## Focused Host check

Run from the repository root on a Unix host with libxkbcommon and US XKB data.

```sh
cargo test --locked --manifest-path prototypes/v02-wayland-surface-buffer-prototype/Cargo.toml \
  --features host-session --test host_session clipboard::
```
