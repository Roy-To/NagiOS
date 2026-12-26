# Package and SDK contract versions

A package can carry independent version numbers for the app, its manifest
schema, and the SDK it requires. The Rust crate version, generated binding
revision, and wire protocols also have their own compatibility rules.

| Contract | Current version | Scope and compatibility |
| --- | --- | --- |
| [Rust SDK crate](../../sdk/rust/Cargo.toml) | `0.1.0` | Cargo package version for the checked-in Rust SDK. |
| [Public app SDK contract](../../sdk/rust/src/app_contract/mod.rs) | `1.0` | The requested major must match and the requested minor cannot exceed the host minor. |
| [Public app manifest JSON schema](../../sdk/rust/schemas/app-manifest.schema.json) | `1` | The manifest carries the schema version independently of the SDK request. Semantic checks run through the SDK validator used by [the CLI](../../tools/nagi-pkg/src/app_manifest.rs). |
| [Generated application bindings](../../idl/application.nidl) | `application@1` | The C and Rust binding sources are generated from the same IDL service declaration. |
| [SDK IPC envelope](../../sdk/rust/src/app_contract/ipc.rs) and [NIPC stream adapter](../../crates/nagi-nipc-v1-stream/src/lib.rs) | `1` | The stream adapter checks the exact SDK envelope version before reading the body. |
| [Typed Action IPC](../../crates/nagi-action-ipc/src/lib.rs) | `1` | This separate protocol has its own request and reply codec. |
| [XAPP package container](../../user/nagi-package/src/lib.rs) | `1` | The package reader checks the container version and parses the legacy package metadata. The [current sample's SDK JSON](../../sdk/README.md#build-and-package-the-sample) is staged alongside the package. |
| [Installer inventory and journal](../../tools/nagi-installer/src/state.rs) | `1` each | Store-local schemas for persisted inventory and recovery. They have their own compatibility checks. |

The app declares its own semantic version and state compatibility range.
Follow the [SDK version policy](../../sdk/rust/docs/APP_SDK_CONTRACT.md#independent-version-policy)
when changing a contract. Record the version and migration impact, and
verify the old and new representations through the supported consumers.

This inventory describes the checked-in contracts. Product integration and
target acceptance are tracked in the [acceptance audit](ACCEPTANCE_AUDIT_20261223.md).
