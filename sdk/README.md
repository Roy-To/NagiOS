# Nagi SDK

The checked-in SDK is an early Nagi 0.1 Developer Preview surface, not a
complete application framework. Its current Rust crate is `nagi-sdk` in
[`sdk/rust`](rust/); the C header and implementation are in
[`sdk/c`](c/). The current sample is [`samples/hello-nagi`](../samples/hello-nagi/).

## Current API surface

The Rust crate is `no_std`. It re-exports the shared application and logical
identity types (`AppId`, `AppSessionId`, `NodeId`, `SurfaceId`, and related
IDs), plus `Application` and presentation helpers. The C surface currently
provides `nagi_application_open` and `nagi_application_surface` for the same
application/session and presentation concepts.

The generated Rust and C bindings come from
[`idl/application.nidl`](../idl/application.nidl). Files marked generated,
including `sdk/rust/src/generated.rs` and the C header/source, should be
updated through the IDL generator rather than edited by hand.

Run `python3 sdk/tests/check_application.py` from the repository root to
regenerate the three binding files in a temporary directory, compare them
byte for byte, and exercise the public C and Rust APIs on the host. The
check uses Cargo and a C11 compiler with GCC-compatible flags (`CC`, default
`cc`). The generated files use LF line endings to match the generator across
Git checkout settings. The test checks session and surface IDs across all
three presentation classes and verifies that
the C API leaves outputs untouched when it rejects an argument.

Example from the sample:

```rust
use nagi_sdk::{
    AppSessionId, Application, PresentationContext, PresentationSurface, HELLO_APP_ID,
};

pub fn compact_surface() -> PresentationSurface {
    let app = Application::new(HELLO_APP_ID, AppSessionId(1));
    app.presentation(PresentationContext::compact(320, 200))
}
```

The `Application` helper constructs logical identity and presentation data; it
does not itself start a process or open a Window Server connection.
The C functions validate their pointers and nonzero dimensions, then fill the
presentation IDs; they do not make an IPC call or grant authority.

## Build and package the sample

[Hello Nagi](../samples/hello-nagi/manifest.json) is a standalone Cargo
workspace. It depends only on the Rust SDK. Its [app manifest v1](rust/docs/APP_SDK_CONTRACT.md#manifest-v1)
requests SDK 1.0, declares English and Japanese display names, and requests
no capabilities. The portable entrypoint is a NAPP payload.

From the repository root, build the sample and stage both files on the host.
The first build needs the repository toolchain. Offline packaging also
requires the locked dependencies of `nagi-pkg` in the Cargo cache.

```sh
(
  set -e
  cargo build --manifest-path samples/hello-nagi/Cargo.toml --offline --locked
  cargo run --manifest-path samples/hello-nagi/Cargo.toml --bin hello-nagi-package \
    --offline --locked -- --stage out/artifacts/hello-nagi
  cargo run --manifest-path tools/nagi-pkg/Cargo.toml --offline --locked -- \
    manifest validate out/artifacts/hello-nagi/manifest.json
  cargo run --manifest-path tools/nagi-pkg/Cargo.toml --offline --locked -- \
    build-hello out/artifacts/hello-nagi/hello.napp out/artifacts/hello-nagi.xapp
)
```

`--stage` writes the embedded JSON and the payload to the specified directory.
Passing a single output filename still writes only the NAPP. See the
[manifest diagnostics](rust/docs/MANIFEST_DIAGNOSTICS.md) for validation
errors and fixes. The validator checks metadata only. The M16 `build-hello`
command packages the NAPP using its existing key/value metadata. The JSON
stays alongside the payload and is outside the XAPP signature boundary.

The package tool also exposes `build-signed-hello` and `info`; its signing key
is a fixed host-side test key and is not a production signing workflow. The
`./nagi m16` acceptance command stages the sample package in a QEMU image and
checks guest package install, list/info, launch, atomic update, and removal.
That single sample acceptance is not a general installer or a claim that all
SDK capabilities in the primary specification exist.

## Build Hello Nagi from a separate Cargo project

Start at the Nagi checkout root with the repository's pinned Rust toolchain.
Set `NAGI_HOST_PROJECTS` to an existing absolute directory outside the checkout.
The SDK is a local path dependency of the new project.

```sh
(
  set -e
  export RUSTUP_TOOLCHAIN=nightly-2025-08-01
  nagi="$(pwd -P)"
  sample="$(mktemp -d "${NAGI_HOST_PROJECTS:?Choose a directory outside the checkout}/hello-nagi.XXXXXX")"
  cargo init --lib --name hello-nagi --edition 2021 --vcs none "$sample"
  cp -R "$nagi/samples/hello-nagi/src/." "$sample/src/"
  cp "$nagi/samples/hello-nagi/manifest-v1.json" "$sample/manifest-v1.json"
  cp "$nagi/samples/hello-nagi/manifest.json" "$sample/manifest.json"

  cd "$sample"
  cargo add --offline --path "$nagi/sdk/rust"
  cargo build --locked --offline
  cargo run --locked --offline --bin hello-nagi-package -- bin/hello-nagi.napp
  cargo run --locked --offline \
    --manifest-path "$nagi/tools/nagi-pkg/Cargo.toml" -- \
    manifest validate manifest-v1.json
)
```

The last step uses the real manifest CLI and should report `sdk=1.0`.
The [sample manifest](../samples/hello-nagi/manifest-v1.json) describes the
portable artifact generated at `bin/hello-nagi.napp`. Manifest validation
checks metadata. It does not check the artifact's bytes, build an XAPP, or
install or launch an app. Cargo's cache must already have the package CLI's
locked dependencies for the offline run.

## Not yet provided by this SDK surface

The current public files do not define general file-handle, IPC, network,
audio, clipboard, notification, or Action-registration APIs, nor a complete
UI toolkit or application lifecycle client. Do not infer those interfaces
from the broader SDK plan in the implementation specification. Check the
current milestone evidence in [`docs/implementation_status.md`](../docs/implementation_status.md)
and the relevant workstream before relying on any additional API.

Application identity and presentation follow the
[unified device/application model](../docs/architecture/unified-device-application-model.md).
Packages and service calls remain subject to Nagi's capability and permission
boundaries; an SDK helper does not grant authority. See
[ADR 0011](../docs/decisions/0011-m11-user-space-permission-broker.md),
[ADR 0016](../docs/decisions/0016-package-signature-and-staging.md), and the
[primary implementation specification](../docs/Nagi_OS_0.1_Codex_Implementation_Spec.md).

The project has not selected an overall Nagi OS license. Review the root
[README](../README.md) and [third-party notices](../THIRD_PARTY_NOTICES.md)
before redistributing artifacts; the sample package's test metadata does not
set a license for the repository.
