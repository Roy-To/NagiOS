//! Provisional framing and request ordering for an already bound private channel.
//! The caller owns the connection, process, session checks and all actual I/O.

#![forbid(unsafe_code)]

mod lifecycle;
mod wire;

pub use lifecycle::{Admission, Lifecycle, Stop};
pub use wire::{
    read_frame, write_frame, Client, Failure, FrameError, Message, Stage, Terminal,
    MAX_ANSWER_BYTES, MAX_FRAME_BYTES, MAX_MEASURED_TOKENS, MAX_PROMPT_BYTES, VERSION,
};
