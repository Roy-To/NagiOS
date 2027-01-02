#!/usr/bin/env bash
set -euo pipefail

usage() {
    echo "usage: $0 WORK_DIR x86_64-unknown-linux-musl|x86_64-unknown-linux-gnu [embed-probe|fixed-page|desktop-page]" >&2
    exit 2
}

[[ $# == 2 || $# == 3 ]] || usage
mode=${3:-shell}
case "$mode" in
    shell|embed-probe|fixed-page|desktop-page) ;;
    *) usage ;;
esac
case "$2" in
    x86_64-unknown-linux-musl|x86_64-unknown-linux-gnu) target=$2 ;;
    *) usage ;;
esac
if [[ $(uname -sm) != "Linux x86_64" ]]; then
    echo 'This build requires an x86-64 Linux host.' >&2
    exit 1
fi

tools_dir=$(cd -- "$(dirname -- "$0")" && pwd -P)
# shellcheck source=source.env
source "$tools_dir/source.env"
mkdir -p -- "$1"
work=$(cd -- "$1" && pwd -P)
disk_floor_kib=60000000
if [[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted ]]; then
    disk_floor_kib=5000000
fi
df -Pk "$work"
if (( $(df -Pk "$work" | awk 'NR == 2 {print $4}') < disk_floor_kib )); then
    echo "S-1 needs at least $disk_floor_kib KiB of free space." >&2
    exit 1
fi

if [[ $target == *-musl ]]; then
    : "${MUSL_SYSROOT:?Provide the prepared musl sysroot with target native libraries}"
    : "${MUSL_CC:?Provide the musl C compiler}"
    : "${MUSL_CXX:?Provide the musl C++ compiler}"
    : "${MUSL_PKG_CONFIG_LIBDIR:?Provide the sysroot package-config search directories}"
    [[ -d "$MUSL_SYSROOT" && "$MUSL_SYSROOT" != / ]]
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="$MUSL_CXX"
    export CC_x86_64_unknown_linux_musl="$MUSL_CC" CXX_x86_64_unknown_linux_musl="$MUSL_CXX"
    export PKG_CONFIG_SYSROOT_DIR_x86_64_unknown_linux_musl="$MUSL_SYSROOT"
    export PKG_CONFIG_LIBDIR_x86_64_unknown_linux_musl="$MUSL_PKG_CONFIG_LIBDIR"
    export PKG_CONFIG_PATH_x86_64_unknown_linux_musl=""
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C target-feature=+crt-static'
fi

archive="$work/servo-$SERVO_REV.tar.gz"
verify_archive() {
    printf '%s  %s\n' "$SERVO_SHA256" "$1" | sha256sum --check --status
}
if [[ ! -f "$archive" ]]; then
    partial=$(mktemp "$work/servo-download.XXXXXXXX")
    curl --fail --silent --show-error --location --proto '=https' \
        --output "$partial" "https://codeload.github.com/servo/servo/tar.gz/$SERVO_REV"
    verify_archive "$partial" || { echo 'Servo source SHA-256 mismatch.' >&2; exit 1; }
    mv -- "$partial" "$archive"
fi
verify_archive "$archive" || { echo 'Servo source SHA-256 mismatch.' >&2; exit 1; }

# Build from a fresh verified extraction. Keep the target directory to allow a
# continuation without depending on a previously modified source checkout.
source_dir=$(mktemp -d "$work/source.XXXXXXXX")
tar -xzf "$archive" --strip-components=1 -C "$source_dir"
cd -- "$source_dir"
worker_rustc_flags=()
cargo_command=(build --package servoshell --bin servoshell --no-default-features --features bundled)
if [[ "$mode" != shell ]]; then
    probe="$tools_dir/../../user/nagi-servo-embed-probe"
    [[ ! -e nagi-servo-embed-probe ]]
    mkdir -p nagi-servo-embed-probe/src
    cp -- "$probe/Cargo.toml" nagi-servo-embed-probe/
    cp -- "$probe/src/lib.rs" nagi-servo-embed-probe/src/
    mkdir -p nagi-servo-embed-probe/src/bin
    cp -R -- "$probe/src/bin/nagi-servo-desktop-page" nagi-servo-embed-probe/src/bin/
    git apply --check "$tools_dir/patches/0001-register-nagi-embed-probe.patch"
    git apply "$tools_dir/patches/0001-register-nagi-embed-probe.patch"
    patch="$tools_dir/patches/0002-use-embedder-connected-tcp.patch"
    git apply --check "$patch"
    git apply "$patch"
    contract="$tools_dir/../../crates/nagi-network-broker-contract"
    broker="$tools_dir/../../user/nagi-servo-broker-fixture"
    mkdir -p crates/nagi-network-broker-contract/{src,tests} \
        nagi-servo-broker-fixture/{src,tests}
    # These copies are members of the extracted Servo workspace.
    sed '/^\[workspace\]$/d' "$contract/Cargo.toml" > crates/nagi-network-broker-contract/Cargo.toml
    sed -e '/^\[workspace\]$/d' -e 's|../../crates/nagi-network-broker-contract|../crates/nagi-network-broker-contract|' \
        "$broker/Cargo.toml" > nagi-servo-broker-fixture/Cargo.toml
    cp -- "$contract/src/lib.rs" crates/nagi-network-broker-contract/src/
    cp -- "$contract/tests/contract.rs" crates/nagi-network-broker-contract/tests/
    cp -- "$broker/src/lib.rs" nagi-servo-broker-fixture/src/
    cp -- "$broker/tests/bridge.rs" nagi-servo-broker-fixture/tests/
    patch="$tools_dir/patches/0003-register-broker-fixture.patch"
    git apply --check "$patch"
    git apply "$patch"
    patch="$tools_dir/patches/0004-probe-embedder-tcp-refusal.patch"
    git apply --check "$patch"
    git apply "$patch"
    nagi_root="$tools_dir/../.."
    for crate in nagi-desktop-surface-contract nagi-nipc-v1-stream nagi-model; do
        mkdir -p "crates/$crate"
        sed '/^\[workspace\]$/,$d' "$nagi_root/crates/$crate/Cargo.toml" > "crates/$crate/Cargo.toml"
        cp -R -- "$nagi_root/crates/$crate/src" "crates/$crate/"
    done
    mkdir -p sdk/rust
    cp -- "$nagi_root/sdk/rust/Cargo.toml" sdk/rust/
    cp -R -- "$nagi_root/sdk/rust/src" sdk/rust/
    patch="$tools_dir/patches/0005-register-desktop-surface-contract.patch"
    git apply --check "$patch"
    git apply "$patch"
    rustup run "$SERVO_RUST" cargo metadata --locked --format-version 1 \
        --filter-platform "$target" > "$work/embed-metadata.json"
    if [[ "$mode" == fixed-page || "$mode" == desktop-page ]]; then
        mkdir -p nagi-servo-embed-probe/src/bin
        probe_features=()
        if [[ "$mode" == desktop-page ]]; then
            binary=nagi-servo-desktop-page
            probe_features=(--features desktop-page)
        else
            binary=nagi-servo-fixed-page
            cp -- "$probe/src/bin/$binary.rs" nagi-servo-embed-probe/src/bin/
        fi
        cargo_command=(build --package nagi-servo-embed-probe --bin "$binary")
        cargo_command+=("${probe_features[@]}")
        if [[ "$target" == *-musl ]]; then
            # PID 1 stages only static ET_EXEC workers. Apply the flag to
            # the final binary and keep the other Servo targets unchanged.
            cargo_command[0]=rustc
            worker_rustc_flags=(-- -C relocation-model=static -C strip=symbols)
        fi
    else
        cargo_command=(test --package nagi-servo-embed-probe --package servo-net \
            --package nagi-network-broker-contract --package nagi-servo-broker-fixture \
            --lib --test contract --test bridge)
    fi
fi
actual_rust=$(sed -n 's/^channel = "\([^"]*\)"$/\1/p' rust-toolchain.toml)
[[ "$actual_rust" == "$SERVO_RUST" ]] || { echo 'Servo Rust pin mismatch.' >&2; exit 1; }
rustup run "$SERVO_RUST" rustc --version
export CARGO_TARGET_DIR="$work/target" CARGO_BUILD_JOBS=2
export CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_INCREMENTAL=false

# Keep resources built in, omit Servo's optional multiprocess mode and JIT.
# A successful build alone does not establish static linking or compatibility.
child=
cargo_pid=
stop_build() {
    if [[ -n "$child" ]]; then kill -TERM "$child" 2>/dev/null || true; fi
    if [[ -n "$cargo_pid" ]]; then kill -TERM -- "-$cargo_pid" 2>/dev/null || true; fi
}
trap 'stop_build; exit 130' INT TERM
log=$(mktemp "$work/build-$target.XXXXXXXX.log")
setsid timeout --foreground --signal=TERM --kill-after=60s 12h rustup run "$SERVO_RUST" cargo \
    "${cargo_command[@]}" --locked --release --target "$target" "${worker_rustc_flags[@]}" >"$log" 2>&1 &
cargo_pid=$!
# Monitor the same filesystem during Cargo's build and keep the failure log.
while kill -0 "$cargo_pid" 2>/dev/null; do
    if (( $(df -Pk "$work" | awk 'NR == 2 {print $4}') < disk_floor_kib )); then
        echo "S-1 hit the $disk_floor_kib KiB disk floor. Build log: $log" >&2
        stop_build
        wait "$cargo_pid" || true
        exit 1
    fi
    sleep 5 &
    child=$!
    wait "$child"
    child=
done
wait "$cargo_pid" || { echo "Servo build failed. Build log: $log" >&2; exit 1; }
if [[ "$mode" == embed-probe ]]; then
    cat "$log"
else
    if [[ "$mode" == shell ]]; then
        binary=servoshell
    fi
    printf 'Servo %s (%s)\nBinary: %s\nBuild log: %s\n' "$SERVO_REV" "$target" \
        "$CARGO_TARGET_DIR/$target/release/$binary" "$log"
fi
