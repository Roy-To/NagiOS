# Independent provenance / SBOM host contracts

Exercises the existing fingerprint public API and Legal library with independent wire fixtures and negative mutations. This standalone package is outside the root workspace.

```sh
cargo test --manifest-path tools/provenance-sbom-contract/Cargo.toml --locked --offline -j 1 -- --test-threads=1
cargo fmt --manifest-path tools/provenance-sbom-contract/Cargo.toml -- --check
cargo clippy --manifest-path tools/provenance-sbom-contract/Cargo.toml --locked --offline --all-targets -j 1 -- -D warnings
```

Coverage includes missing manifests and required fields, duplicate JSON keys (including every nested string map and escaped equivalent keys), artifact/input/package records, logical path traversal, tampered source digests, source revision and recorded artifact hash/size mismatches, and unknown-license preservation. Unknown licenses remain unknown / SPDX NOASSERTION and require review. Fingerprint comparison checks recorded metadata; it does not attest the current bytes of external artifacts or authorize artifact reuse.

Schema v1 represents the repository root with an empty relative path. Only directory inputs may use that name. A small Git-repository fixture verifies `--input .` generation and manifest read/compare; empty file/tool/artifact paths remain invalid.

## Clean Host rebuild

The Unix test `two_clean_checkouts_rebuild_the_same_host_artifact_and_fingerprint`
builds a small executable with the pinned compiler in two separate clean
checkouts. It hashes both executables directly and compares the recorded
artifact inventories. A third build from the same source changes the
executable with a compiler flag deliberately omitted from the recorded inputs.
The three executables are also run to check the expected output. Comparing
two records of the same variant isolates the recorded build-flag difference.
A new Git revision with the same tree makes the recorded source revision
incompatible even when both records identify the same executable bytes. An
uncommitted edit at that same revision is checked separately. Generate a
fresh fingerprint from each build output before comparing. The test changes
one copy's executable after recording it: the original records still match,
but a fresh record reports the changed executable even when its byte length
is unchanged.

This test covers the Host executable fixture and fingerprint tool. Product
reproducibility requires fixed Linux build inputs and comparison of the
actual unsigned product outputs before per-run signing or Data creation.

### Observed limit of the Host comparison

At source revision `fb24a12312af9fd6d1f240bc63f1b675c17e414d`, two clean
macOS arm64 release builds of `nagi-pkg` agreed on the sample manifest
validation result and differed in executable bytes. Remapping both source roots
and using one code generation unit still left 6,381 differing bytes in the
Mach-O `__TEXT,__text` section, as well as differences in unwind data. The
remaining variation therefore reaches the compiled code. Those observations
establish a Host discrepancy and leave Linux product reproducibility open.

A follow-up at the same revision used two checkout roots and one Cargo
target directory. Both roots were remapped to `/source`, with incremental
compilation disabled, one code generation unit, and v0 symbol mangling.
The build sequence was checkout A, checkout B, and a forced relink and
recompile of `nagi-pkg` in checkout A. The two A binaries matched byte for
byte. B produced the same validation output and a different executable.
The corresponding code sections had the same size and 538 differing
bytes. The second A build recompiled only `nagi-pkg`, so this demonstrates
a repeat build with cached dependencies in the same checkout.

The verbose Cargo logs showed different crate metadata arguments for the
checkout-local crates `nagi-model`, `nagi-package`, `nagi-sdk`, and
`nagi-pkg` across the two roots. The linked `nagi-package` and `nagi-sdk`
archives differed in object bytes and Rust metadata. The direct registry
dependency archives used by the CLI were identical. This locates differences
before the final link. The measurements do not establish which input changed
each machine-code instruction.

### Linux-target CLI cross-build

At the same fixed revision and in the same A–B–A order, the pinned toolchain
cross-compiled `nagi-pkg` on macOS for `x86_64-unknown-linux-musl`. The
shared target directory contained static x86-64 ELF executables produced by
`rust-lld`. The two A executables matched. The binary from the separate B
checkout differed, with the same source and flags. Cargo compiled 31, 4,
and 1 units during the three builds. This is a cross-build of the CLI with
cached dependencies on later builds. The artifacts were inspected as files.

Removing symbols from separate copies kept the two cross-checkout binaries
different. Their `.text` sections were both 529,065 bytes long and differed
at 545 byte positions. The unstripped files also differed in their unwind
tables and symbol data.

As in the macOS build, the cross-build logs showed different Cargo
metadata arguments for the checkout-local crates. The direct `nagi-package`
and `nagi-sdk` archives differed, while the three direct registry dependency
archives matched. This establishes variation in inputs to the Linux-target
link as well. A reproducibility decision for the Linux product still
requires comparing the actual unsigned product outputs from fixed Linux
build inputs.

### Cargo path-trimming comparison

The same Linux-target A–B–A comparison used the pinned nightly's
`-Z trim-paths --config 'profile.release.trim-paths="all"'` in addition to
the original source-root remapping. The verbose log confirmed
`-Zremap-path-scope=all` on the checkout-local crates. A and the forced A
recompile matched. B still differed after stripping, but the differences
in the 529,065-byte code section dropped from 545 bytes to four. Cargo's
crate metadata arguments still differed across roots.

With the manual source-root remapping removed and the Cargo option still
enabled, the two checkout A builds again matched. The cross-checkout pair
still differed. In both path-trimming configurations the stripped binaries
were 661,864 bytes each, with four differing bytes in `.text` and eight
in `.rodata`. The two unwind sections matched. Disassembly of the build
with both remaps located the four code bytes in immediate operands in
`main` and `build_hello`. These operands referenced two read-only data
records whose positions were swapped between checkouts.

A separate run used one initially empty Cargo target directory for each
checkout, with Cargo path trimming alone. Each cross-build compiled 31 units.
Each full executable was byte-identical to the previous executable from its
own checkout. The two checkout outputs still differed, so the discrepancy
also occurs with independent fresh Cargo target directories. These measurements
cover the cross-built CLI and leave unsigned Linux product outputs to be
verified separately.

### Rebuild the Linux-target CLI at a fixed checkout path

At source `0ad2749671f3d823e4a0ec66dd65ff2590c4c811`, two independently
created clean checkouts produced identical Linux x86-64 musl `nagi-pkg` ELF
files when each checkout used the same absolute path and its own empty Cargo
target directory. Moving the second checkout to a different absolute path
produced a different ELF with the same pinned toolchain and flags.

From an existing clone that contains the pinned commit, put rustup's tool
proxies on PATH and use the installed nightly and x86-64 musl target. Before
either measured build, populate the Cargo cache with the locked dependencies
for the pinned revision's CLI or PID 1 manifest and x86-64 musl target, using
`cargo fetch --locked --target x86_64-unknown-linux-musl --manifest-path <manifest>`
in a checkout of that revision. Set `NAGI_REBUILD_SCRATCH_ROOT` to a scratch
directory on the approved build disk. This Bash example keeps both artifacts
and removes only the temporary worktree it creates for each build.

```bash
set -euo pipefail
repo="$(git rev-parse --show-toplevel)"
rev=0ad2749671f3d823e4a0ec66dd65ff2590c4c811
toolchain=nightly-2025-08-01
scratch="$(mktemp -d "$NAGI_REBUILD_SCRATCH_ROOT/nagi-cli-rebuild.XXXXXX")"
checkout="$scratch/source"
sysroot="$(rustc +"$toolchain" --print sysroot)"
host="$(rustc +"$toolchain" -vV | awk '/^host:/ {print $2}')"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="$sysroot/lib/rustlib/$host/bin/rust-lld"
export CARGO_BUILD_JOBS=2

for pass in a b; do
    git -C "$repo" worktree add --detach "$checkout" "$rev"
    test -z "$(git -C "$checkout" status --porcelain)"
    (
        cd "$checkout"
        CARGO_TARGET_DIR="$scratch/target-$pass" cargo +"$toolchain" build \
            --manifest-path tools/nagi-pkg/Cargo.toml --bin nagi-pkg \
            --release --locked --offline --target x86_64-unknown-linux-musl \
            -Z trim-paths --config 'profile.release.trim-paths="all"'
    )
    test -z "$(git -C "$checkout" status --porcelain)"
    git -C "$repo" worktree remove "$checkout"
done

artifact=x86_64-unknown-linux-musl/release/nagi-pkg
shasum -a 256 "$scratch/target-a/$artifact" "$scratch/target-b/$artifact"
cmp "$scratch/target-a/$artifact" "$scratch/target-b/$artifact"
```

The two outputs measured from the fixed path had SHA-256
`ba4ca5250c3916dcba20be5d41fcfb4859d9e411d1cc2fdf00c3e68b0c28c4b8`.
Running the documented recipe in a different scratch directory also produced
two identical files, both SHA-256 `00cb76cca468fb8ff3ef39047656f23d5317ef76694445cdf3c710e20d1162ec`.
The absolute path and build host are part of that measurement, so compare the
two files from the same experiment. The test ran on macOS and compared the
Linux-target CLI files. Linux execution and the full unsigned product build
still require separate verification.

After the package validation and installer rollback fixes merged, the same
comparison at main `a20b6e396df96845b9571098a13f7860007d7278` again produced
two byte-identical x86-64 musl CLI ELFs. Both had SHA-256
`a1524708976b8dc0f82e7359aa15daf86bb7d794c9e9d2d8206801f0ae7b42f5`
in that scratch path.

Host validation does not activate runtime features or satisfy the M30 release gate.

### Linux-target PID 1 confirmation

The same checkout procedure also reproduced the normal development-image PID 1
at source `3363b5fff99b07254593fcb83d0dc44779566a19`. Each of two
independently created clean checkouts occupied the same absolute path. Each
build used a fresh Cargo target directory, the pinned nightly, and the tracked
public boot catalog key. Both x86-64 Linux musl ELFs were 5,328,256 bytes and
matched byte for byte, with SHA-256
`0a92343535da10fbdf32580bcd8f5faf1389879a1b12f09fe6e1bc4a174b15c0`.

For the PID 1 build, use the pinned revision's `PID1_FEATURES` and
`PID1_CFGS` in
[`build_main_image.py`](../linux-boot/build_main_image.py). In the build
subshell above, invoke `cargo rustc` with `--manifest-path
user/nagi-init/Cargo.toml --bin nagi-init --release --locked --offline
--target x86_64-unknown-linux-musl --no-default-features`, followed by
`--features` with `PID1_FEATURES` and one `--cfg` per `PID1_CFGS` entry
after `--`. Set `NAGI_LINUX_BOOT_CATALOG_PUBLIC_KEY` to
`$checkout/release/linux-0.1/public/ed25519.raw`. Compare the two
`x86_64-unknown-linux-musl/release/nagi-init` files.

A third clean build used a different absolute checkout path and a fresh
target directory with the same revision, compiler, key, and build options.
Its ELF was 5,336,016 bytes and had SHA-256
`6e1f4b51c19c589df9630c1a82591da867982488a3c1c53dbed2086dad03b2d2`.
The `.text` section changed from 3,101,695 to 3,099,871 bytes. Reuse the
tested absolute checkout path when repeating the comparison.

This comparison covers the PID 1 executable. The kernel, signed boot bundle,
System image, and release execution require separate evidence.
