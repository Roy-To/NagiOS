# Product Settings signing preimage

This host utility validates the fixed `org.nagi.settings` 0.1.0 manifest and
builds the canonical XAPP signed region from its Linux ELF. It writes only the
preimage bytes; it does not access a key, create a signature, or produce an
installable `.xapp`.

Run it with the lane's fixed Cargo target directory:

```sh
cargo run --offline --locked --release \
  --manifest-path apps/nagi-settings/package-preparer/Cargo.toml -- \
  apps/nagi-settings/manifests/org.nagi.settings.manifest \
  path/to/nagi-settings.elf \
  out/evidence/settings-product/nagi-settings.xapp.signed-region.bin
```

The manifest must keep the canonical AppId, name, version, and `nagi-settings.elf`
entry, with no grants or surfaces. C3's non-root execution UID/GID is a runtime
assignment and is not a package grant. The current `nagi-package` format caps a
complete XAPP at 64 KiB; the present product ELF exceeds that limit, so this
utility refuses to emit signing bytes until the package-size constraint is
resolved by its owner.
