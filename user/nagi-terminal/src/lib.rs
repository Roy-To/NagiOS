//! Terminal Core for Nagi 0.2 (design: `docs/architecture/terminal-0.2-design.md`).
//!
//! Terminal runs only the built-in commands in [`commands::COMMANDS`]. It never
//! starts an external program, never builds a pipe or redirection, and keeps
//! typed commands in memory only. This crate has no host file, process or
//! network access; the PID 1 launch, isolation and screen route live elsewhere.

pub mod app;
pub mod commands;
pub mod input;
pub mod keys;
pub mod messages;
pub mod parse;
pub mod screen;
pub mod scrollback;
mod shell;
mod terminal;
pub mod workspace;
mod wrap;

pub use terminal::{Key, Outcome, State, Terminal, PROMPT};
