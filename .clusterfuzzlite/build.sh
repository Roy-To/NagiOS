#!/usr/bin/env bash
set -euo pipefail

cd "$SRC/nagios"
if [ "$(git rev-parse HEAD)" != "$CFL_EXTRA_NAGI_EXPECTED_SHA" ]; then
    echo "ClusterFuzzLite checkout does not match the workflow revision" >&2
    exit 1
fi
target=x86_64-unknown-linux-gnu
export CARGO_BUILD_JOBS=2

cargo fetch --locked --manifest-path fuzz/Cargo.toml --target "$target"
cargo test --locked --offline --manifest-path fuzz/Cargo.toml --target "$target" --lib --no-run
if ! cargo test --locked --offline --manifest-path fuzz/Cargo.toml --target "$target" --lib > /dev/null 2>&1; then
    echo "Exhaustive synthetic parser regressions failed" >&2
    exit 1
fi
echo "Exhaustive synthetic parser regressions passed"
lock_checksum=$(sha256sum fuzz/Cargo.lock)
CARGO_NET_OFFLINE=true cargo fuzz build -O --sanitizer address --target "$target" --target-dir "$WORK/nagi-fuzz"
printf '%s\n' "$lock_checksum" | sha256sum --check --status

for name in writer_markdown sheets_formula nipc_receive; do
    install -m 755 "$WORK/nagi-fuzz/$target/release/$name" "$OUT/$name"
done
