# Product Settings process

`nagi-settings` reuses the existing Settings session and callback interfaces.
Its product renderer keeps localized labels, selection, focus and status inside
the C2 surface while reusing the existing Settings session semantics. C3
launches it as `org.nagi.settings` and passes
the connected C2 AF_UNIX surface stream on inherited FD 3. The app uses the
shared `DESKTOP_SURFACE_APP_ID` routing constant, which the release Desktop
also supplies. C2 remains responsible for authenticating the channel owner;
the routing value grants no authority. The app requests no package grants.

In the release Desktop, PID 1 also passes a connected AF_UNIX stream on
inherited FD 4. It is bound to this one child and to the signed-in owner's
Settings snapshot, and carries only the bounded requests of
`crates/nagi-settings-owner-channel`: read, replace, and copy the stored
language for the next login screen. The app names no object, profile, path or
Session. PID 1 checks every replacement before it is stored
(`user/nagi-init/src/linux_release_settings_owner.rs`). Without FD 4 the app
uses an unavailable provider and rejects reads, writes and the language copy.

Password change is not available from this surface in this version; Settings
stays open and says so. The app never opens a path or derives authority from a
`libnagi` Session.

C3's assigned Settings UID/GID is 65530. That is process-owner metadata, not a
manifest grant; the XAPP manifest therefore remains grant-free.

Build the release ELF with the lane's fixed target directory and a Linux musl
cross-linker:

```sh
CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=/path/to/rust-lld \
cargo build --manifest-path apps/nagi-settings/Cargo.toml \
  --target x86_64-unknown-linux-musl \
  --features linux-settings-product --bin nagi-settings \
  --release --locked --offline
```

The independent package preparer documents unsigned XAPP preimage generation.
The canonical XAPP v1 format caps the complete package at 1 MiB. The preparer
validates the full layout, including the signature field, against that limit
before it emits only the unsigned signed-region preimage.
