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

This package starts no process and has no network or service access. Launch
by PID 1, the per-app UID, the storage area itself and the sandbox (Landlock,
namespaces, seccomp) are design unit 3; the in-process path checks are not the
enforced boundary. Host tests are H-level evidence only and are not
Linux image acceptance.

```sh
cargo test --locked --manifest-path user/nagi-terminal/Cargo.toml
```

This is a standalone Cargo workspace like `user/nagi-calendar`. When a crate
in the root workspace first depends on it by path (design units 3 and 4), add
`user/nagi-terminal` to the root `Cargo.toml` `exclude` list as well.
