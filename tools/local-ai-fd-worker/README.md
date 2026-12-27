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

The current smoke bounds are 64 input tokens, context 256 and at most eight
output tokens. Every request loads a model independently. Product context
limits, resident reuse, Session admission, signed image verification and
process authority remain integration inputs.

## Build

Use `tools/llama/build-linux-musl.sh` to build the pinned baseline or AVX2
archives in a private output directory. Compile `native/bridge.cpp` with
the same toolchain, C++17 and the pinned `include` and `ggml/include`
directories. Archive it as `libnagi_llama_bridge.a` beside `libllama.a`,
`libggml.a`, `libggml-cpu.a` and `libggml-base.a`. Set
`NAGI_LOCAL_AI_NATIVE_DIR` to that archive directory for Cargo. The Linux
static link uses the same musl C++ linker and libc++/libc++abi as the pinned
native build. Both CPU profiles use the same Rust source and lockfile.

## Verify the inherited descriptors on a host

Run `python3 -B tools/local-ai-fd-worker/tests/check_inherited_fds.py WORKER MODEL`
with a native worker executable and the pinned local Granite GGUF. The check
hashes the open model handle, sends that same handle and a separate socket to
the worker, and puts standard input, output, and error on the null device.
It checks five invalid bootstrap inputs, one nonempty reply, and child exit.
Its summary does not include either the prompt or the answer.
