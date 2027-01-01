use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

pub const VERSION: u8 = 1;
pub const MAX_FRAME_BYTES: usize = 128 * 1024;
pub const MAX_PROMPT_BYTES: usize = 8 * 1024;
pub const MAX_ANSWER_BYTES: usize = 16 * 1024;
pub const MAX_MEASURED_TOKENS: u8 = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "body",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Message {
    Client(Client),
    Stage(Stage),
    Terminal(Terminal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "body",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Client {
    Start(String),
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    CheckingModel,
    LoadingModel,
    Generating,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "body",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Terminal {
    Answer(String),
    MeasuredAnswer { text: String, generated_tokens: u8 },
    Failed(Failure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Busy,
    InvalidRequest,
    ModelUnavailable,
    ModelMismatch,
    MemoryUnavailable,
    InsufficientMemory,
    Deadline,
    Cancelled,
    EngineExited,
    Transport,
    OutputTooLarge,
}

#[derive(Debug)]
pub enum FrameError {
    Io(io::Error),
    TooLarge,
    Invalid,
    Version,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Incoming {
    version: u8,
    id: u64,
    message: Message,
}

#[derive(Serialize)]
struct Outgoing<'a> {
    version: u8,
    id: u64,
    message: &'a Message,
}

fn validate(id: u64, message: &Message) -> Result<(), FrameError> {
    if id == 0 {
        return Err(FrameError::Invalid);
    }
    let oversized = match message {
        Message::Client(Client::Start(prompt)) => prompt.len() > MAX_PROMPT_BYTES,
        Message::Terminal(Terminal::Answer(answer)) => answer.len() > MAX_ANSWER_BYTES,
        Message::Terminal(Terminal::MeasuredAnswer {
            text,
            generated_tokens,
        }) => {
            if !(1..=MAX_MEASURED_TOKENS).contains(generated_tokens) {
                return Err(FrameError::Invalid);
            }
            text.len() > MAX_ANSWER_BYTES
        }
        _ => false,
    };
    if oversized {
        return Err(FrameError::TooLarge);
    }
    Ok(())
}

/// Reads one length-prefixed UTF-8 JSON frame. An oversize prefix is rejected
/// before reading or allocating the payload. A framing error ends the channel.
pub fn read_frame(reader: &mut impl Read) -> Result<Option<(u64, Message)>, FrameError> {
    let mut prefix = [0; 4];
    match reader.read_exact(&mut prefix[..1]) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(FrameError::Io(error)),
    }
    reader
        .read_exact(&mut prefix[1..])
        .map_err(FrameError::Io)?;
    let len = u32::from_be_bytes(prefix) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge);
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).map_err(FrameError::Io)?;
    let frame: Incoming = serde_json::from_slice(&body).map_err(|_| FrameError::Invalid)?;
    if frame.version != VERSION {
        return Err(FrameError::Version);
    }
    validate(frame.id, &frame.message)?;
    Ok(Some((frame.id, frame.message)))
}

/// Validates the whole frame before writing any bytes. A transport failure
/// may have left an incomplete frame, so the caller must close that stream.
pub fn write_frame(writer: &mut impl Write, id: u64, message: &Message) -> Result<(), FrameError> {
    validate(id, message)?;
    let body = serde_json::to_vec(&Outgoing {
        version: VERSION,
        id,
        message,
    })
    .map_err(|_| FrameError::Invalid)?;
    if body.len() > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge);
    }
    writer
        .write_all(&(body.len() as u32).to_be_bytes())
        .map_err(FrameError::Io)?;
    writer.write_all(&body).map_err(FrameError::Io)
}
