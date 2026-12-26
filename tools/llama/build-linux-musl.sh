#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
    echo "usage: $0 OUTPUT_DIRECTORY [baseline|avx2]" >&2
    exit 2
fi

here=$(cd -- "$(dirname -- "$0")" && pwd)
# shellcheck source=linux-musl.lock
source "$here/linux-musl.lock"
mkdir -p -- "$1"
out=$(cd -- "$1" && pwd)
profile=${2:-baseline}
case "$profile" in
    baseline) vector=OFF; binary=llama-server ;;
    avx2) vector=ON; binary=llama-server-avx2 ;;
    *) echo "unsupported CPU profile" >&2; exit 2 ;;
esac
case "$(uname -s):$(uname -m)" in
    Linux:x86_64) zig_host=x86_64-linux; zig_sha=$ZIG_LINUX_SHA256 ;;
    Darwin:arm64) zig_host=aarch64-macos; zig_sha=$ZIG_MACOS_SHA256 ;;
    *) echo "unsupported build host" >&2; exit 2 ;;
esac

check_sha() {
    printf '%s  %s\n' "$1" "$2" | shasum -a 256 -c -
}

fetch() {
    local url=$1 sha=$2 archive=$3
    if [[ ! -f $archive ]]; then
        curl --fail --show-error --silent --location --max-time 300 \
            --proto '=https' --proto-redir '=https' --continue-at - --output "$archive.part" "$url"
        if ! check_sha "$sha" "$archive.part"; then
            rm -- "$archive.part"
            return 1
        fi
        mv -- "$archive.part" "$archive"
    fi
    check_sha "$sha" "$archive"
}

llama_archive="$out/llama-$LLAMA_VERSION.tar.gz"
zig_name="zig-$zig_host-$ZIG_VERSION"
fetch "https://codeload.github.com/ggml-org/llama.cpp/tar.gz/$LLAMA_REVISION" \
    "$LLAMA_SHA256" "$llama_archive"
fetch "https://ziglang.org/download/$ZIG_VERSION/$zig_name.tar.xz" \
    "$zig_sha" "$out/$zig_name.tar.xz"

# Extract verified inputs into a fresh build tree on each run.
build_root=$(mktemp -d "$out/build.XXXXXXXX")
tar -xzf "$llama_archive" -C "$build_root"
tar -xJf "$out/$zig_name.tar.xz" -C "$build_root"
zig="$build_root/$zig_name/zig"
export ZIG_GLOBAL_CACHE_DIR="$out/zig-global-cache"
export ZIG_LOCAL_CACHE_DIR="$build_root/zig-cache"

toolchain="$build_root/linux-musl.cmake"
cat > "$toolchain" <<CMAKE
set(CMAKE_SYSTEM_NAME Linux)
set(CMAKE_SYSTEM_PROCESSOR x86_64)
set(CMAKE_C_COMPILER "$zig" cc -target x86_64-linux-musl)
set(CMAKE_CXX_COMPILER "$zig" c++ -target x86_64-linux-musl)
set(CMAKE_EXE_LINKER_FLAGS_INIT "-static")
CMAKE

cmake -S "$build_root/llama.cpp-$LLAMA_REVISION" -B "$build_root/cmake" -G Ninja \
    -DCMAKE_TOOLCHAIN_FILE="$toolchain" -DCMAKE_BUILD_TYPE=Release \
    -DLLAMA_BUILD_COMMIT="$LLAMA_REVISION" -DLLAMA_BUILD_NUMBER=0 \
    -DCMAKE_EXPORT_COMPILE_COMMANDS=ON \
    '-DCMAKE_C_FLAGS=-ffunction-sections -fdata-sections' \
    '-DCMAKE_CXX_FLAGS=-ffunction-sections -fdata-sections' \
    -DGGML_SSE42="$vector" -DGGML_AVX="$vector" -DGGML_AVX2="$vector" \
    -DGGML_F16C="$vector" -DGGML_FMA="$vector" -DGGML_BMI2="$vector" \
    -DGGML_AVX512=OFF -DGGML_AVX512_VBMI=OFF -DGGML_AVX512_VNNI=OFF \
    -DGGML_AVX512_BF16=OFF -DGGML_AVX_VNNI=OFF -DGGML_CPU_ALL_VARIANTS=OFF \
    -DBUILD_SHARED_LIBS=OFF -DGGML_STATIC=ON -DGGML_BACKEND_DL=OFF \
    -DGGML_NATIVE=OFF -DGGML_CPU=ON -DGGML_OPENMP=OFF -DGGML_BLAS=OFF \
    -DGGML_METAL=OFF -DGGML_ACCELERATE=OFF -DGGML_CUDA=OFF -DGGML_VULKAN=OFF \
    -DGGML_OPENCL=OFF -DGGML_RPC=OFF \
    -DLLAMA_BUILD_TOOLS=ON -DLLAMA_BUILD_SERVER=ON -DLLAMA_BUILD_UI=OFF \
    -DLLAMA_USE_PREBUILT_UI=OFF -DGGML_CCACHE=OFF -DFETCHCONTENT_FULLY_DISCONNECTED=ON \
    -DLLAMA_BUILD_HTML=OFF -DLLAMA_BUILD_APP=OFF -DLLAMA_BUILD_EXAMPLES=OFF \
    -DLLAMA_BUILD_TESTS=OFF -DLLAMA_OPENSSL=OFF
cmake --build "$build_root/cmake" --target llama-server --parallel "${BUILD_JOBS:-2}"
printf '%s before_section_gc_bytes=' "$profile"
wc -c < "$build_root/cmake/bin/llama-server"
cmake -S "$build_root/llama.cpp-$LLAMA_REVISION" -B "$build_root/cmake" \
    '-DCMAKE_EXE_LINKER_FLAGS=-static -Wl,--gc-sections'
cmake --build "$build_root/cmake" --target llama-server --parallel "${BUILD_JOBS:-2}"
install -m 0755 "$build_root/cmake/bin/llama-server" "$out/$binary"
cp "$build_root/cmake/compile_commands.json" "$out/$profile-compile-commands.json"
printf 'llama.cpp %s %s\n' "$LLAMA_VERSION" "$LLAMA_REVISION"
wc -c "$out/$binary"
shasum -a 256 "$out/$binary"
