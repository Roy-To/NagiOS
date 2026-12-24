# Product Settings process

`nagi-settings` reuses the existing Settings session and callback interfaces.
Its product renderer keeps localized labels, selection, focus and status inside
the C2 surface while reusing the existing Settings session semantics. C3
launches it as `org.nagi.settings` and passes
the connected C2 AF_UNIX surface stream on inherited FD 3. The app uses the
shared `DESKTOP_SURFACE_APP_ID` routing constant, which the release Desktop
also supplies. C2 remains responsible for authenticating the channel owner;
the routing value grants no authority. The app requests no package grants.

The signed-in Settings implementation currently runs inside PID 1, where the
normal caller supplies `SettingsRuntime` callbacks backed by the C1 live
Session and Settings-only snapshot. A separate process does not inherit those
Rust callbacks or the Session capability. No C1 app-process callback contract
is present in this source tree, so this binary uses an unavailable provider,
rejects writes and locale mirroring, and keeps Settings open while explaining
that password change is unavailable from this surface in this version.
It never opens a path or derives authority from a `libnagi` Session. Do not
connect it to product storage until C1 supplies the same-Session root and
callback boundary and C3 wires that owner input into this process.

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
