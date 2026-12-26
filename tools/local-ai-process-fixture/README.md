# Synthetic M16 engine process

This local Host fixture uses the provisional private channel from 4-2. Its test
parent passes one end of a Unix socket pair as the child's standard input file
descriptor. The process produces a constant synthetic answer. It does not
load a model, infer from the prompt, bind a listener, or authenticate a Session.
The parent fixture can hold the first request to test blocking and cancellation.

The reader buffers at most one frame. Idle input waits, active work has a
deadline, and each write uses a separately bounded deadline on the socket. A
failed or late terminal write exits the process. The process accepts only
client messages. The Host parent verifies two requests, Busy and cancellation,
timeout recovery, disconnect teardown, and malformed-frame failure. Cancellation
and work expiry acknowledge a stop only after clearing synthetic work in the
single loop that owns it. Product
launch, sandboxing, resource admission and Session revalidation remain separate.

Run `cargo test --locked --manifest-path tools/local-ai-process-fixture/Cargo.toml`
on a Unix host. The deadline constants are fixture parameters only.
