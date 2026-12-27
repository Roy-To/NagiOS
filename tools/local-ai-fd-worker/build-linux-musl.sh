#!/usr/bin/env bash
# Link the worker against a build produced by tools/llama/build-linux-musl.sh.
set -euo pipefail

if [[ $# != 2 ]]; then
    echo "usage: $0 LLAMA_BUILD_DIRECTORY NEW_WORKER_OUTPUT_DIRECTORY" >&2
    exit 2
fi

here=$(cd -- "$(dirname -- "$0")" && pwd)
# shellcheck source=../llama/linux-musl.lock
source "$here/../llama/linux-musl.lock"
build=$(cd -- "$1" && pwd)
case "$(uname -s):$(uname -m)" in
    Linux:x86_64) zig_host=x86_64-linux ;;
    Darwin:arm64) zig_host=aarch64-macos ;;
    *) echo "unsupported build host" >&2; exit 2 ;;
esac
zig="$build/zig-$zig_host-$ZIG_VERSION/zig"
includes="$build/llama.cpp-$LLAMA_REVISION"
test -x "$zig"
test -f "$includes/include/llama.h"

mkdir -- "$2"
output=$(cd -- "$2" && pwd)
export NAGI_LOCAL_AI_NATIVE_DIR="$output"
export ZIG_GLOBAL_CACHE_DIR="${ZIG_GLOBAL_CACHE_DIR:-$(dirname -- "$build")/zig-global-cache}"
export ZIG_LOCAL_CACHE_DIR="$output/zig-cache"

ln -s -- "$build/cmake/src/libllama.a" "$output/libllama.a"
for library in ggml ggml-cpu ggml-base; do
    ln -s -- "$build/cmake/ggml/src/lib$library.a" "$output/lib$library.a"
done
"$zig" c++ -target x86_64-linux-musl -std=c++17 -O2 \
    -I "$includes/include" -I "$includes/ggml/include" \
    -c "$here/native/bridge.cpp" -o "$output/bridge.o"
"$zig" ar rcs "$output/libnagi_llama_bridge.a" "$output/bridge.o"

export NAGI_WORKER_ZIG="$zig"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="$output/linker"
cat > "$CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER" <<'LINKER'
#!/bin/sh
exec "$NAGI_WORKER_ZIG" c++ -target x86_64-linux-musl "$@"
LINKER
chmod +x "$CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER"
# Use the same CRT as the Zig-built native libraries and link one static ELF.
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C link-self-contained=no -C relocation-model=static -C link-arg=-static -C link-arg=-no-pie -C link-arg=-lc++ -C link-arg=-lc++abi'
target_directory=${CARGO_TARGET_DIR:-"$output/cargo-target"}
cargo build --manifest-path "$here/Cargo.toml" --target-dir "$target_directory" \
    --locked --release --target x86_64-unknown-linux-musl
install -m 0755 "$target_directory/x86_64-unknown-linux-musl/release/nagi-local-ai-fd-worker" \
    "$output/nagi-local-ai-fd-worker"
