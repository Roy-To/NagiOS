# Product Settings process

`nagi-settings` reuses the existing Settings panel, surface adapter, and
session callback interfaces. C3 launches it as `org.nagi.settings` and passes
the connected C2 AF_UNIX surface stream on inherited FD 3. The current app
adapter uses `org.nagi.desktop` as routing metadata; the release Desktop
caller's value still needs owner confirmation, and a mismatch fails surface
setup. C2 remains responsible for authenticating the channel owner. The app
requests no package grants.

The signed-in Settings implementation currently runs inside PID 1, where the
normal caller supplies `SettingsRuntime` callbacks backed by the C1 live
Session and Settings-only snapshot. A separate process does not inherit those
Rust callbacks or the Session capability. No C1 app-process callback contract
is present in this source tree, so this binary uses an unavailable provider,
rejects writes and locale mirroring, and exits if password change is requested.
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
The current release ELF is larger than `nagi-package`'s 64 KiB maximum XAPP;
the preparer refuses to emit signing bytes until that package-size constraint
is resolved by its owner.
