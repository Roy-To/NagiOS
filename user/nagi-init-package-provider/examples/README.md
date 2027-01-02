# Installed package receipt on a Host snapshot

Use a dedicated, offline copy of one consistent installed package store
generation. Capture the existing digest index and the package files it
references together, while the source store is quiescent. Supply the copy's
expected numeric owner UID and the raw 32-byte public verification key from
its trust configuration. The copied directory must belong to that UID and
must not be writable by its group or by other users.

```sh
cargo run --locked --offline -p nagi-init-package-provider \
  --example installed_package_receipt -- \
  "$STORE_COPY" "$STORE_OWNER_UID" "$TRUSTED_PUBLIC_KEY" "$APP_ID"
```

The example restores the signed inventory through the existing package-store
adapter and verifies the selected current generation. On success it prints the
signed identifier and version, generation, signed-package and executable
digests and sizes, and the verification-key digest. The adapter takes the
normal store lock and may create its lock file in the isolated copy. A store
validation or signature error exits with status 1, writes a diagnostic to
standard error, and leaves standard output empty. If the copy is incomplete,
recapture the index and package files together before using the receipt. An
output write or flush error also exits with status 1. A consumer should
require a successful exit before using the captured output.

The built-in apps are not in that store: PID 1 runs them from the verified
System image. To check one of them, pass its package file instead:

```sh
cargo run --locked --offline -p nagi-init-package-provider \
  --example installed_package_receipt -- \
  --system-package "$PACKAGE_FILE" "$TRUSTED_PUBLIC_KEY" "$APP_ID"
```

This receipt has no `generation`, because a built-in package gets one only
for the length of a boot.

The receipt binds the package bytes to the local installed inventory and
the supplied trust anchor. Distribution origin, build attestation, and
target runtime acceptance have their own evidence.
