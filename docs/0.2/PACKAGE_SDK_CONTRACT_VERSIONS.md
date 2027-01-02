# Package and SDK contract versions

A package can carry independent version numbers for the app, its manifest
schema, and the SDK it requires. The Rust crate version, generated binding
revision, and wire protocols also have their own compatibility rules.

| Contract | Current version | Scope and compatibility |
| --- | --- | --- |
| [Rust SDK crate](../../sdk/rust/Cargo.toml) | `0.1.0` | Cargo package version for the checked-in Rust SDK. |
| [Public app SDK contract](../../sdk/rust/src/app_contract/mod.rs) | `1.0` | The requested major must match and the requested minor cannot exceed the host minor. |
| [Public app manifest JSON schema](../../sdk/rust/schemas/app-manifest.schema.json) | `1` | The manifest carries the schema version independently of the SDK request. Semantic checks run through the SDK validator used by [the CLI](../../tools/nagi-pkg/src/app_manifest.rs). |
| [Generated application bindings](../../idl/application.nidl) | `application@1` | The C and Rust binding sources are generated from the same IDL service declaration; the C header exposes `NAGI_APPLICATION_SERVICE_VERSION` to C clients. |
| [SDK IPC envelope](../../sdk/rust/src/app_contract/ipc.rs) and [NIPC stream adapter](../../crates/nagi-nipc-v1-stream/src/lib.rs) | `1` | The stream adapter checks the exact SDK envelope version before reading the body. |
| [SDK IPC error payload](../../sdk/rust/src/app_contract/error.rs) | SDK IPC envelope version | The enclosing IPC message carries the protocol version. The error payload itself carries a correlation ID, error code, retry flag, and optional localization key. |
| [Registered service contract](../../crates/nagi-service-contract/src/model.rs) | Per-service version | The descriptor lists exact major/minor pairs. Service discovery and calls require an advertised pair independently of the carrier protocol. |
| [Typed Action IPC](../../crates/nagi-action-ipc/src/lib.rs) | `1` | This separate protocol has its own request and reply codec. |
| [XAPP package container](../../user/nagi-package/src/lib.rs) | `1` | The package reader checks the container version and parses the legacy package metadata. The [current sample's SDK JSON](../../sdk/README.md#build-and-package-the-sample) is staged alongside the package. |
| [NAPP sample payload](../../sdk/rust/src/lib.rs) | `1` | The portable Hello Nagi executable carries its own format byte inside XAPP. The [M16 acceptance loader](../../user/nagi-init/src/m16_package.rs) checks that byte before executing the sample. |
| [Installer inventory schema](../../tools/nagi-installer/src/state.rs) | `1` | Describes the persisted inventory of installed packages. The inventory loader checks its schema version. |
| [Installer journal schema](../../tools/nagi-installer/src/state.rs) | `1` | Describes pending installer transactions. Recovery checks this schema version independently of the inventory version. |
| [Installed package digest index](../../user/nagi-init-package-provider/src/linux_package_persistence.rs) | `1` | Package service storage uses the independent `package-digest-index.v1` format and checks its header when reopening it. The Host receipt example reports evidence from this store as text. |
| [Build fingerprint document](../../tools/nagi-cli/src/development/fingerprint.rs) | `1` | The fingerprint reader checks `schema_version` before comparing recorded compatibility inputs and artifact details. Generate fresh fingerprints when the artifact bytes change. |
| [Release artifact manifest](../../tools/nagi-release/release.py) | `1` | `release-manifest.json` has its own `schema_version`. Verification checks the listed artifact paths, sizes, and digests. |
| [Release image build provenance](../../tools/nagi-release/release.py) | `1` | The image's `.build-info` sidecar has a separate `format_version`. The assembler checks this version and binds the recorded source revision and digest to the selected image. |
| [System slot manifest](../../crates/nagi-slot-manifest/src/lib.rs) | `1` | `SLOT.MAN` uses the exact text header `nagi-slot-manifest 1` and records the installed system version, rollback index, and kernel and initramfs digests. |
| [System update bundle](../../crates/nagi-slot-manifest/src/lib.rs) | `1` | The `NAGIUPD1` framing declares the section lengths. The verifier checks the embedded signed slot manifest and both payload digests. |

The app declares its own semantic version and
[application state compatibility range](../../sdk/rust/src/app_contract/state.rs).
That state revision belongs to the app. The SDK compares a stored revision
with the app's current and minimum readable revisions before migration.

Follow the [SDK version policy](../../sdk/rust/docs/APP_SDK_CONTRACT.md#independent-version-policy)
when changing a contract. Record the version and migration impact, and
verify the old and new representations through the supported consumers.

For a system update, distinguish the release version recorded in
`SLOT.MAN` from the rollback index and the two format revisions. Trial
eligibility compares the candidate index with the confirmed slot's index.
A lower candidate index is rejected even when both format revisions are
supported. The update installer verifies the bundle before staging it in
the inactive slot.

- [Authenticated slot manifests](../decisions/0061-authenticated-slot-manifests.md)
- [In-guest system update installer](../decisions/0062-in-guest-system-update-installer.md)

This inventory describes the checked-in contracts. Product integration and
target acceptance are tracked in the [acceptance audit](ACCEPTANCE_AUDIT_20261223.md).
