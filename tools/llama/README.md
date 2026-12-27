# Linux CPU inference measurement

This is a Linux Host measurement of the 0.2 local AI engine. It builds a static
x86_64 Linux musl executable from [llama.cpp v1.2.0](https://github.com/ggml-org/llama.cpp/releases/tag/v1.2.0)
using the official Zig 0.15.2 distribution. Both archives must match
`linux-musl.lock` before extraction. The former 35 patches addressed the
archived Nagi libc, no-exception C++ runtime, and adapters used by that target.
This measurement uses upstream code and the Linux musl C++ runtime. It applies
none of those patches.

Build on x86_64 Linux or cross-compile on arm64 macOS with Bash, curl,
shasum, CMake, Ninja, and tar. Keep the working directory outside tracked
source files, or under the repository's ignored `out/` directory.

```sh
tools/llama/build-linux-musl.sh out/llama-linux-host
```

On x86_64 Linux, Python 3.11 or later can download the official model or accept
a local copy with `--model`. Both paths verify the exact size and SHA-256 from
`third_party/models.lock` before launching the server.

```sh
python3 tools/llama/measure-granite.py out/llama-linux-host \
  --server out/llama-linux-host/llama-server
```

The first timing covers process launch through model readiness and excludes
download and hash verification. First-text and completion timings are measured
per request. The Japanese request reuses the process but disables prompt caching.
Tokens per second and token count are taken from the engine's final events.
Peak RSS is the process high-water mark from Linux `/proc`. The job reports the
CPU, available threads, host and cgroup memory, executable size and digest,
engine pin, and model pin. The server binds only to loopback and is stopped
afterward. Generated text, binaries, model data, and diagnostic logs are kept
off GitHub artifacts. Measurements apply to the reported Linux host. Product
startup, isolation, and reference-machine behavior require separate acceptance.
Each trial creates its server log exclusively. For a repeat, use a fresh
output directory and point `--model` at the existing verified model.

## Matched comparison

On one Linux runner, build `baseline` and, when the runner supports the required
flags, `avx2` by passing the profile as the second build argument. The workflow
records the actual compiler flags. Both profiles leave AVX-512 disabled and use
one static CPU backend. The upstream multi-variant dispatcher requires dynamic
backends, which are disabled for these builds.

```sh
python3 tools/llama/measure-granite.py out/llama-linux-host \
  --server out/llama-linux-host/llama-server \
  --avx2-server out/llama-linux-host/llama-server-avx2 --matrix
```

The matrix runs three fresh processes per profile and thread count (2 and 4).
Every process answers a short and a long English prompt, with prompt caching
disabled and up to 16 output tokens. Case and prompt order vary between trials.
The report includes prompt token counts, first-text times and their median and
range, the runner's instruction flags, and GGUF format, quantization version
and tensor types from the actual loader. The build reports executable bytes
before and after linker section collection. The workflow also reports the sizes
after removing debug sections and unnecessary symbols. Inference measures the
post-link executable before stripping.

For a controlled comparison of weight repacking, build only the AVX2 profile
and run `measure-granite.py CACHE --server AVX2_BINARY --compare-repack` on a
compatible x86_64 Linux host. Both variants use the same binary and fixed model
at four threads. The report contains model buffer sizes from the loader and
process memory at readiness and after both prompts. The anonymous and
file-backed memory samples are point-in-time readings, while VmHWM records the
process RSS high-water mark. The earlier CPU and thread matrix remains
available via `--matrix`.
