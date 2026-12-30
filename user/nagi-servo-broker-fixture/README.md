# Servo broker Host fixture

This fixture invokes the S-4 reference contract at prepare, start and delivery.
Its injected resolver and dialer map a synthetic approved endpoint to a real
loopback stream; the approved address is never dialled. Tests cover that
mapping, rejection before dial, and dropping a stream when the lease changes
before delivery. In the embedded Ubuntu probe, Servo feeds its requested
authority through this adapter before reading the supplied HTTP stream.

The production owner must supply its real selected-link classification and
authenticated live bindings. The synchronous callbacks here run only in a
single-purpose test and supply no production networking or permission.
