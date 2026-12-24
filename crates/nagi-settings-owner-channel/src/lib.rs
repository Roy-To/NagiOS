//! Bounded Settings snapshot channel between one Settings child and its PID 1
//! owner.
//!
//! The channel carries no ObjectId, profile, path, or Session selector. The
//! enclosing process binds the channel to one live, owner-authorized Settings
//! snapshot.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io::{self, Read, Write};

/// The Settings codec's 32-byte header plus its 4096-byte JSON payload limit.
pub const MAX_SNAPSHOT_BYTES: usize = 32 + 4096;

// The largest valid Settings message is about 16.6 KiB: a 4,128-byte snapshot
// plus JSON syntax and revisions. Leave room for that envelope without
// reserving tens of MiB for an untrusted length prefix. This includes the
// four-byte prefix.
const MAX_FRAME_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum SettingsOwnerRequest {
    Read,
    Replace {
        expected_revision: Option<u64>,
        bytes: Vec<u8>,
    },
    MirrorStoredLocale,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub enum SettingsOwnerReply {
    Snapshot { snapshot: Option<WireSnapshot> },
    ReadUnavailable,
    WriteOutcome { outcome: SettingsOwnerWriteOutcome },
    Mirrored { locale: String },
    MirrorFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSnapshot {
    pub revision: u64,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum SettingsOwnerWriteOutcome {
    Applied { revision: u64 },
    Conflict { current_revision: Option<u64> },
    Rejected,
    NotApplied,
    OutcomeUnknown,
}

/// Decode and validate one bounded request frame.
pub fn read_request(reader: &mut impl Read) -> io::Result<SettingsOwnerRequest> {
    let value = read_value(reader)?;
    validate_request_fields(&value)?;
    let request = serde_json::from_value(value).map_err(|_| invalid_frame())?;
    validate_request(&request)?;
    Ok(request)
}

/// Write one request. Invalid or oversized requests are never partially sent.
pub fn write_request(writer: &mut impl Write, request: &SettingsOwnerRequest) -> io::Result<()> {
    validate_request(request)?;
    writer.write_all(&encode_frame(request)?)
}

/// Decode and validate one bounded reply frame.
pub fn read_reply(reader: &mut impl Read) -> io::Result<SettingsOwnerReply> {
    let value = read_value(reader)?;
    validate_reply_fields(&value)?;
    let reply = serde_json::from_value(value).map_err(|_| invalid_frame())?;
    validate_reply(&reply)?;
    Ok(reply)
}

/// Write one reply. Invalid or oversized replies are never partially sent.
pub fn write_reply(writer: &mut impl Write, reply: &SettingsOwnerReply) -> io::Result<()> {
    validate_reply(reply)?;
    writer.write_all(&encode_frame(reply)?)
}

fn validate_request(request: &SettingsOwnerRequest) -> io::Result<()> {
    match request {
        SettingsOwnerRequest::Read | SettingsOwnerRequest::MirrorStoredLocale => Ok(()),
        SettingsOwnerRequest::Replace {
            expected_revision,
            bytes,
        } => {
            validate_optional_revision(*expected_revision)?;
            validate_snapshot_bytes(bytes)
        }
    }
}

fn validate_request_fields(value: &Value) -> io::Result<()> {
    let object = value.as_object().ok_or_else(invalid_frame)?;
    match object.get("operation").and_then(Value::as_str) {
        Some("read") => require_fields(object, &["operation"]),
        Some("replace") => require_fields(object, &["operation", "expected_revision", "bytes"]),
        Some("mirror_stored_locale") => require_fields(object, &["operation"]),
        _ => Err(invalid_frame()),
    }
}

fn validate_reply(reply: &SettingsOwnerReply) -> io::Result<()> {
    match reply {
        SettingsOwnerReply::Snapshot { snapshot } => match snapshot {
            Some(snapshot) => validate_snapshot(snapshot),
            None => Ok(()),
        },
        SettingsOwnerReply::ReadUnavailable
        | SettingsOwnerReply::Mirrored { .. }
        | SettingsOwnerReply::MirrorFailed => Ok(()),
        SettingsOwnerReply::WriteOutcome { outcome } => validate_outcome(outcome),
    }
}

fn validate_reply_fields(value: &Value) -> io::Result<()> {
    let object = value.as_object().ok_or_else(invalid_frame)?;
    match object.get("result").and_then(Value::as_str) {
        Some("snapshot") => {
            require_fields(object, &["result", "snapshot"])?;
            let Some(snapshot) = object.get("snapshot") else {
                return Err(invalid_frame());
            };
            if !snapshot.is_null() {
                require_fields(
                    snapshot.as_object().ok_or_else(invalid_frame)?,
                    &["revision", "bytes"],
                )?;
            }
            Ok(())
        }
        Some("read_unavailable") => require_fields(object, &["result"]),
        Some("write_outcome") => {
            require_fields(object, &["result", "outcome"])?;
            validate_outcome_fields(object.get("outcome").ok_or_else(invalid_frame)?)
        }
        Some("mirrored") => require_fields(object, &["result", "locale"]),
        Some("mirror_failed") => require_fields(object, &["result"]),
        _ => Err(invalid_frame()),
    }
}

fn validate_outcome_fields(value: &Value) -> io::Result<()> {
    let object = value.as_object().ok_or_else(invalid_frame)?;
    match object.get("outcome").and_then(Value::as_str) {
        Some("applied") => require_fields(object, &["outcome", "revision"]),
        Some("conflict") => require_fields(object, &["outcome", "current_revision"]),
        Some("rejected" | "not_applied" | "outcome_unknown") => {
            require_fields(object, &["outcome"])
        }
        _ => Err(invalid_frame()),
    }
}

fn require_fields(object: &Map<String, Value>, allowed: &[&str]) -> io::Result<()> {
    if object.len() != allowed.len() || object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(invalid_frame());
    }
    Ok(())
}

fn validate_snapshot(snapshot: &WireSnapshot) -> io::Result<()> {
    validate_revision(snapshot.revision)?;
    validate_snapshot_bytes(&snapshot.bytes)
}

fn validate_outcome(outcome: &SettingsOwnerWriteOutcome) -> io::Result<()> {
    match outcome {
        SettingsOwnerWriteOutcome::Applied { revision } => validate_revision(*revision),
        SettingsOwnerWriteOutcome::Conflict { current_revision } => {
            validate_optional_revision(*current_revision)
        }
        SettingsOwnerWriteOutcome::Rejected
        | SettingsOwnerWriteOutcome::NotApplied
        | SettingsOwnerWriteOutcome::OutcomeUnknown => Ok(()),
    }
}

fn validate_snapshot_bytes(bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(invalid_frame());
    }
    Ok(())
}

fn validate_optional_revision(revision: Option<u64>) -> io::Result<()> {
    revision.map_or(Ok(()), validate_revision)
}

fn validate_revision(revision: u64) -> io::Result<()> {
    if revision == 0 {
        Err(invalid_frame())
    } else {
        Ok(())
    }
}

fn encode_frame<T: Serialize>(message: &T) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(message).map_err(|_| invalid_frame())?;
    let frame_bytes = bytes.len().checked_add(4).ok_or_else(invalid_frame)?;
    if bytes.is_empty() || frame_bytes > MAX_FRAME_BYTES || bytes.len() > u32::MAX as usize {
        return Err(invalid_frame());
    }

    let mut frame = Vec::new();
    frame
        .try_reserve_exact(frame_bytes)
        .map_err(|_| invalid_frame())?;
    frame.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    frame.append(&mut bytes);
    Ok(frame)
}

fn read_value(reader: &mut impl Read) -> io::Result<Value> {
    let mut header = [0; 4];
    reader.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header) as usize;
    let frame_bytes = length.checked_add(header.len()).ok_or_else(invalid_frame)?;
    if length == 0 || frame_bytes > MAX_FRAME_BYTES {
        return Err(invalid_frame());
    }

    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| invalid_frame())?;
    bytes.resize(length, 0);
    reader.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(|_| invalid_frame())
}

fn invalid_frame() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Settings owner frame")
}
