# Terminal Core

Host-portable core of the Nagi 0.2 Terminal app (`org.nagi.terminal`, shown
as "Terminal"). The design is `docs/architecture/terminal-0.2-design.md`
(M27.05); this package is its §7 unit 1.

- Only the built-in commands in `src/commands.rs` run. A word that is not in
  that table, including a file path, returns "unknown command" and is never
  executed. There is no PATH search, external program, pipe, redirection,
  glob, variable expansion or AI entry point.
- The scrollback keeps at most 2,000 lines or 1 MiB, whichever is smaller.
  Shown text is sanitized: control characters appear as visible symbols and
  bidirectional overrides as `U+FFFD`.
- Typed commands are kept in memory only and are never saved.
- The input line accepts printable ASCII only until the shared input method
  path exists.
- Messages are provided in `en-US` and `ja-JP` (`locales/`); command names stay
  English. `src/messages.rs` reads the catalogs the same way as the shared
  `user/nagi-localization` crate, kept separate so that shared catalog is not
  changed; merging the two is follow-up work.
- `Debug` output of the input line, history and scrollback shows sizes only,
  never typed or shown text.
- Workspace commands (`pwd`, `cd`, `ls`, `cat`, `mkdir`, `touch`, `cp`, `mv`,
  `rm`) act only on logical paths inside the storage area that PID 1 gives
  Terminal (`DirWorkspace`). `..` never leaves the area, links are refused,
  host paths are never shown, and output is bounded. `rm` always asks for `y`;
  `cp` and `mv` ask before replacing. There is no recursive delete.
- `keys` maps the surface's US-layout key codes to Terminal keys, and
  `screen` lays out and draws RGBA frames within the surface contract's
  1024×768. Each row starts with a marker for its kind (`! ` error, `* `
  notice, two spaces for output), so output cannot look like an error or
  typed input. The bitmap font is the 0.1 apps' generated font in
  `user/nagi-init`, included read-only as `user/nagi-calendar` does.
- `nagi-terminal-product` (feature `linux-product-entry`, on by default) is the
  product executable. PID 1 starts it with `--locale en-US` or
  `--locale ja-JP` and the Desktop surface stream on descriptor 3, as for the
  other first-party apps. It draws on the whole assigned surface. Its
  workspace is the storage area PID 1 mounts at `/data` inside the app's root,
  as for Settings (`product::WORKSPACE_ROOT`). When nothing is there, or it is
  not a folder, is a link or cannot be read, Terminal still starts, shows the
  reason as its first line, and workspace commands fail as unavailable; no
  host path is shown. PID 1 does not hand Terminal an area yet (design units
  3a and 4 in `docs/architecture/terminal-0.2-launch-design.md`, other
  owners), so until then the product shows that the area is not available.
  A new focus generation on an input event is treated as focus that
  left and came back, which releases held Shift and Ctrl. Adding it to the
  boot image is design unit 3. Before it reads descriptor 3, the product adds
  its own seccomp filter (`src/self_restrict.rs`, launch design Q1 option A):
  from then on `execve`, `execveat` and `memfd_create` fail with `EPERM`, a
  call that is not the x86-64 ABI ends the process and an x32 call is
  refused. If the filter cannot be added, the product stops with code 1 and
  draws nothing. Unsafe code is allowed only in the function in
  `src/inherited.rs` that adopts descriptor 3, the entry function that calls
  it, and the function in `src/self_restrict.rs` that adds the filter;
  `tests/unsafe_guard.rs` checks that.
- Call `Screen::fit` before the first `layout` and whenever the screen size
  changes, so Page Up and Page Down count the rows that are drawn.

This package starts no process and has no network or service access. Launch
by PID 1, the per-app UID, the storage area itself and the sandbox (Landlock,
namespaces, seccomp) are design unit 3; the in-process path checks are not the
enforced boundary. Host tests are H-level evidence only and are not
Linux image acceptance.

```sh
cargo test --locked --manifest-path user/nagi-terminal/Cargo.toml
```

To build the product executable the way CI builds the Files product (static,
musl, with musl's start files so the entry point is set), then check it with
`.github/scripts/check_static_product_elf.py`:

```sh
sysroot=$(rustc +nightly-2025-08-01 --print sysroot)
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="$sysroot/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C relocation-model=static"
export CARGO_PROFILE_RELEASE_OPT_LEVEL=z CARGO_PROFILE_RELEASE_PANIC=abort \
  CARGO_PROFILE_RELEASE_LTO=true CARGO_PROFILE_RELEASE_STRIP=true \
  CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
cargo +nightly-2025-08-01 build --manifest-path user/nagi-terminal/Cargo.toml \
  --locked --release --target x86_64-unknown-linux-musl --bin nagi-terminal-product
python3 -I .github/scripts/check_static_product_elf.py nagi-terminal-product \
  user/nagi-terminal/target/x86_64-unknown-linux-musl/release/nagi-terminal-product
```

This is a standalone Cargo workspace like `user/nagi-calendar`. When a crate
in the root workspace first depends on it by path (design units 3 and 4), add
`user/nagi-terminal` to the root `Cargo.toml` `exclude` list as well.
