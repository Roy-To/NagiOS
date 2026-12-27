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

Host validation does not activate runtime features or satisfy the M30 release gate.
