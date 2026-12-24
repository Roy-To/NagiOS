//! Terminal Core for Nagi 0.2 (design: `docs/architecture/terminal-0.2-design.md`).
//!
//! Terminal runs only the built-in commands in [`commands::COMMANDS`]. It never
//! starts an external program, never builds a pipe or redirection, and keeps
//! typed commands in memory only. It starts no process and has no network
//! access; its only host files are those of the workspace PID 1 hands over.
//! The PID 1 launch and isolation live elsewhere (design unit 3); the product
//! entry adds its own seccomp filter on top of them ([`self_restrict`]).

pub mod app;
pub mod commands;
#[cfg(all(target_os = "linux", feature = "linux-product-entry"))]
pub mod inherited;
pub mod input;
pub mod keys;
pub mod messages;
pub mod parse;
#[cfg(all(unix, feature = "linux-product-entry"))]
pub mod product;
pub mod screen;
pub mod scrollback;
#[cfg(all(target_os = "linux", feature = "linux-product-entry"))]
pub mod self_restrict;
mod shell;
mod terminal;
pub mod workspace;
mod wrap;

pub use terminal::{Key, Outcome, State, Terminal, PROMPT};
