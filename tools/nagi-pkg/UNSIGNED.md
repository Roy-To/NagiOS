# Unsigned third-party XAPP builds

Run the host tool with an SDK v1 manifest, a caller-supplied payload and a new output path.

```sh
nagi-pkg plan manifest.json path/to/payload
nagi-pkg build manifest.json path/to/payload demo.xapp
nagi-pkg info demo.xapp
nagi-pkg compare manifest.json path/to/payload demo.xapp
```

The builder validates the manifest once and packages the supplied bytes without executing them. It does not resolve the manifest target on disk. The caller must supply the correct artifact. The Level 0 library alone does not establish that a launchable artifact exists.

This provisional projection copies the identifier, version and English display name to XAPP v1. A flat target stays unchanged. The Level 0 target `bin/demo` becomes the flat entry `demo`. Other directories are rejected. Keep the SDK JSON alongside the build inputs. XAPP v1 does not preserve locale variants, publisher, origin, entrypoint kind, SDK version or state compatibility. Never infer trust from this output.

## Check before and after writing

`plan` uses the same in-memory encoder as `build`. It reads both inputs and
creates no output file. Its single JSON object has integer fields
`schema_version` (1), `payload_bytes`, `package_bytes`, `overhead_bytes`
(header and projected metadata), and `remaining_bytes` (space under the
1 MiB package limit). A successful plan cannot predict destination permissions
or changes to the inputs between commands.

`compare` encodes the two current inputs and checks every saved byte, including
the header, against this tool's unsigned output. An invalid saved container
gets the same structural diagnostic as `info`. It never writes to the inputs
or saved file. Success prints `unsigned XAPP bytes match`. Differences in SDK
fields omitted by the projection cannot be detected. A differently encoded
container can fail this comparison even if it parses. Matching bytes establish
neither publisher identity nor runtime compatibility.

For both commands, usage errors exit 2. Input, encoding or comparison failures
exit 1 with a diagnostic on stderr. Success exits 0.

## XAPP v1 field limits

The SDK accepts some values that cannot fit in XAPP v1. Before reading the payload, the builder checks the UTF-8 byte length of each projected field.

| SDK field | Maximum bytes |
| --- | ---: |
| `id` | 64 |
| `displayName.en-US` | 64 |
| `version` | 32 |
| `entrypoint.target` after removing an optional `bin/` prefix | 64 |

For example, `XAPP v1 id: 65 bytes, limit 64, excess 1` means the identifier is one byte too long. The builder rejects the input without truncating it or printing its value.

## Scope

Only third-party, single-payload manifests are supported. Resources, icons, services, intents and capability requests are rejected. The XAPP contains no grants or signature. Existing outputs are never overwritten. The complete package must fit in 1 MiB, including the header and manifest. The destination filesystem must support hard links. The builder writes and synchronizes a temporary file before publishing it at the requested path. Write and sync failures leave the requested path unused.

A successful build verifies the container only. Signing, installation, payload validity and runtime acceptance remain separate.

## Inspect a container

```sh
nagi-pkg info demo.xapp
nagi-pkg info --json demo.xapp
```

The default line is the ID, version and payload byte length separated by spaces.
Use `info -- --json` for a file literally named `--json` and the same separator
for other filenames starting with two hyphens. JSON mode accepts a single path
after the flag.

For a synthetic three-byte payload with the Hello Nagi manifest, the JSON
object contains the following fields. Key order is unspecified.

```json
{"schema_version":1,"id":"com.example.hello-nagi","version":"0.1.0","entry":"hello.napp","payload_bytes":3,"resources_bytes":0,"schemas_bytes":0,"license_bytes":0,"signature_bytes":0,"grant_count":0}
```

The schema version refers to this display format. Section lengths and declared
grant counts imply no signature verification, trust, authority or launchability.
Usage errors exit 2. Unreadable, oversized or malformed input exits 1 with
diagnostics on stderr. The diagnostic distinguishes a short header, bad magic
or version, inconsistent section lengths, oversized packages and invalid
metadata. JSON mode also rejects non-UTF-8 output fields.

## Run the real Hello Nagi sample on a host

From the checkout root on macOS, Linux or Windows, use Python 3.10+ and the
repository's pinned Rust toolchain. On Windows use `python` if necessary.
If the locked dependencies are not cached yet, prepare them once with
`cargo fetch --locked --manifest-path tools/nagi-pkg/Cargo.toml`.

```sh
python3 -B tools/nagi-pkg/check_hello.py
```

The script builds the sample stager and the CLI with locked dependencies
and Cargo offline mode. It reuses `out/ndp-host/target` for build artifacts.
The staged inputs and packages live in a fresh temporary directory.
A successful run exits zero and prints a JSON summary with
`host_round_trip` set to `passed` and `target_acceptance` set to `not_run`.

The check compares both unsigned packaging paths against the actual NAPP
from the SDK sample. The legacy sample has extra surface declarations and a
license section. The check also covers repeated builds, Unicode paths with
spaces, read-only input files, malformed sample payloads, refusal to overwrite
the generic build's output, and the exact and exceeded 1 MiB XAPP limit.
On POSIX hosts without destination write access it tests a read-only directory.

Run the package checks from the repository root on Linux or macOS:

```sh
rustup show
cargo fetch --locked --manifest-path tools/nagi-pkg/Cargo.toml
cargo test --locked --manifest-path tools/nagi-pkg/Cargo.toml --target-dir out/ndp-host/target
cargo fmt --manifest-path tools/nagi-pkg/Cargo.toml -- --check
cargo clippy --locked --manifest-path tools/nagi-pkg/Cargo.toml --target-dir out/ndp-host/target --all-targets -- -D warnings
python3 -B tools/nagi-pkg/check_hello.py
```

On macOS, run on a local volume that supports hard links to verify publication,
cleanup, and read-only directory behavior on that host. The workflow in
`.github/workflows/ndp-developer-platform.yml` runs these package checks and
the existing NDP host checks on Linux. The Level 0 library still needs its own
entrypoint payload. Installation and launch on Minagi are separate target
acceptance steps.
