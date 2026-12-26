# Installed package receipt on a Host snapshot

Use a dedicated, offline copy of an installed package store and its existing
digest index. Supply the store's expected owner UID and the raw 32-byte
verification key from the trust configuration that applies to that copy.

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
validation or signature error yields an error without an evidence receipt.

The receipt binds the package bytes to the local installed inventory and
the supplied trust anchor. Distribution origin, build attestation, and
target runtime acceptance have their own evidence.
