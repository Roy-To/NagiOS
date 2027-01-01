# Local AI FD worker

This isolated worker uses the existing provisional Local AI channel. The
trusted launcher first verifies the model bytes and image, chooses an engine
profile, reserves the resources, and passes the same read-only model handle.
The isolated bootstrap takes `SOCKET_FD MODEL_FD EXPECTED_MODEL_BYTES`. The
socket and model use distinct inherited descriptors above the standard
descriptors. The worker leaves standard input, output and error alone.
The worker does not assign product descriptor numbers. A product launcher
must allocate the descriptors through its process policy.

The worker uses the pinned llama.cpp `FILE *` loader with mmap, CPU-only
execution and weight repacking disabled. The C++ bridge owns its temporary
duplicates and Rust retains the caller's model handle. Model load and decode
observe cancellation. A cancelled request receives one terminal reply after
work has stopped within the channel's budget. After a stop timeout or
disconnect, the dedicated process closes the channel and exits. The owner
must retain the model and memory leases until exact child reap. Prompts and
answers travel only on the inherited socket.

The worker formats one question using the pinned Granite 4.2 GGUF chat
format with thinking disabled. Role delimiters are interpreted in the fixed
envelope only. Questions containing a model-defined control token are
rejected. The bounds are 192 question tokens, a 512-token context and
at most 64 answer tokens. Every request loads a model independently. Product context
limits, resident reuse, Session admission, signed image verification and
process authority remain integration inputs.

## Build

Build the pinned baseline or AVX2 archives with `tools/llama/build-linux-musl.sh`.
Pass its generated `build.*` directory and a new output directory to
`tools/local-ai-fd-worker/build-linux-musl.sh`. The helper reuses those archives
and the matching Zig toolchain, then builds one static worker executable.
Use the same command and Rust lockfile for both CPU profiles. Honor the
launcher’s existing CPU feature checks when choosing which executable to run.

## Verify the inherited descriptors on a host

Run `python3 -B tools/local-ai-fd-worker/tests/check_inherited_fds.py WORKER MODEL`
with a native worker executable and the pinned local Granite GGUF. The check
hashes the open model handle, sends that same handle and a separate socket to
the worker, and puts standard input, output, and error on the null device.
It checks five invalid bootstrap inputs, a direct arithmetic reply, rejection
of reserved tokens and oversized questions, and child exit.
Its summary does not include either the prompt or the answer.
