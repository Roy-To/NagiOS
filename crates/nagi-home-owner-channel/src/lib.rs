//! Version 1 of the channel between the Home app and its PID 1 owner.
//!
//! Home asks for the apps it may show and names the one the user chose. The
//! messages carry no user, profile, Session or path: the owner binds the
//! channel to one child and one Session and decides those itself. The contract
//! is `docs/architecture/home-owner-channel-0.2-design.md`; search is part of
//! that design but not of this crate yet.
//!
//! A frame is a big-endian `u32` length and one JSON object. [`HomeEnd`] and
//! [`OwnerEnd`] hold the order of the messages, not the stream: whoever owns
//! the stream closes it after any error that ends the channel. This crate
//! checks form only. Whether an app is installed, startable or permitted is
//! the owner's decision.

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::{self, ErrorKind, Read, Write};

/// The only version either side accepts. There is no negotiation.
pub const VERSION: u32 = 1;
/// The largest frame, including its four-byte length.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
/// The package inventory holds no more than this.
pub const MAX_APPS: usize = 8;
pub const MAX_APP_ID_BYTES: usize = 64;
pub const MAX_APP_NAME_BYTES: usize = 64;

/// What Home asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeOperation {
    ListApps,
    OpenApp { id: String },
}

/// The owner's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeResult {
    Apps {
        apps: Vec<HomeApp>,
    },
    /// The list could not be read. This is not an empty list.
    AppsUnavailable,
    /// The owner will start the app once Home has exited. It ends the channel.
    OpenAccepted,
    OpenRefused,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomeApp {
    pub id: String,
    pub name: String,
}

impl HomeApp {
    /// Name an app from its manifest. Manifests may hold names that cannot be
    /// shown; those apps are listed under their ID.
    pub fn from_manifest(id: &str, name: &[u8]) -> Self {
        let name = std::str::from_utf8(name)
            .ok()
            .filter(|name| is_app_name(name))
            .unwrap_or(id);
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum WireRequest {
    ListApps {
        version: u32,
        request_id: u64,
    },
    OpenApp {
        version: u32,
        request_id: u64,
        id: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
enum WireReply {
    Apps {
        version: u32,
        request_id: u64,
        apps: Vec<HomeApp>,
    },
    AppsUnavailable {
        version: u32,
        request_id: u64,
    },
    OpenAccepted {
        version: u32,
        request_id: u64,
    },
    OpenRefused {
        version: u32,
        request_id: u64,
    },
}

/// Home's side: one request, then its answer.
#[derive(Debug, Default)]
pub struct HomeEnd {
    last_request_id: u64,
    closed: bool,
}

impl HomeEnd {
    pub fn new() -> Self {
        Self::default()
    }

    /// Send `operation` and wait for its answer.
    ///
    /// `InvalidInput` means that nothing was sent and the channel goes on. Any
    /// other error ends the channel, as does [`HomeResult::OpenAccepted`];
    /// later calls send nothing and return `NotConnected`.
    pub fn call(
        &mut self,
        stream: &mut (impl Read + Write),
        operation: &HomeOperation,
    ) -> io::Result<HomeResult> {
        ensure_open(self.closed)?;
        check_operation(operation).map_err(|_| misuse())?;
        let request_id = self.last_request_id.checked_add(1).ok_or_else(misuse)?;
        let frame = encode_frame(&match operation {
            HomeOperation::ListApps => WireRequest::ListApps {
                version: VERSION,
                request_id,
            },
            HomeOperation::OpenApp { id } => WireRequest::OpenApp {
                version: VERSION,
                request_id,
                id: id.clone(),
            },
        })?;

        self.closed = true;
        self.last_request_id = request_id;
        send(stream, &frame)?;
        let result = read_reply(stream, request_id)?;
        if !answers(operation, &result) {
            return Err(violation());
        }
        self.closed = result == HomeResult::OpenAccepted;
        Ok(result)
    }
}

/// PID 1's side: it answers each request once, in kind.
#[derive(Debug, Default)]
pub struct OwnerEnd {
    last_request_id: u64,
    unanswered: Option<HomeOperation>,
    closed: bool,
}

impl OwnerEnd {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read the next request.
    ///
    /// `InvalidInput` means that the last request has no answer yet; nothing
    /// was read. Any other error ends the channel without an answer.
    pub fn receive(&mut self, reader: &mut impl Read) -> io::Result<HomeOperation> {
        ensure_open(self.closed)?;
        if self.unanswered.is_some() {
            return Err(misuse());
        }
        self.closed = true;
        let (request_id, operation) = read_request(reader)?;
        if request_id <= self.last_request_id {
            return Err(violation());
        }
        self.closed = false;
        self.last_request_id = request_id;
        self.unanswered = Some(operation.clone());
        Ok(operation)
    }

    /// Answer the request that [`Self::receive`] returned.
    ///
    /// `InvalidInput` means that `result` does not fit; nothing was written
    /// and the request still needs an answer. Any other error ends the
    /// channel, as does [`HomeResult::OpenAccepted`].
    pub fn reply(&mut self, writer: &mut impl Write, result: &HomeResult) -> io::Result<()> {
        ensure_open(self.closed)?;
        let operation = self.unanswered.as_ref().ok_or_else(misuse)?;
        if !answers(operation, result) {
            return Err(misuse());
        }
        check_result(result).map_err(|_| misuse())?;
        let (version, request_id) = (VERSION, self.last_request_id);
        let frame = encode_frame(&match result {
            HomeResult::Apps { apps } => WireReply::Apps {
                version,
                request_id,
                apps: apps.clone(),
            },
            HomeResult::AppsUnavailable => WireReply::AppsUnavailable {
                version,
                request_id,
            },
            HomeResult::OpenAccepted => WireReply::OpenAccepted {
                version,
                request_id,
            },
            HomeResult::OpenRefused => WireReply::OpenRefused {
                version,
                request_id,
            },
        })?;

        self.closed = true;
        self.unanswered = None;
        send(writer, &frame)?;
        self.closed = *result == HomeResult::OpenAccepted;
        Ok(())
    }
}

fn answers(operation: &HomeOperation, result: &HomeResult) -> bool {
    match operation {
        HomeOperation::ListApps => {
            matches!(
                result,
                HomeResult::Apps { .. } | HomeResult::AppsUnavailable
            )
        }
        HomeOperation::OpenApp { .. } => {
            matches!(result, HomeResult::OpenAccepted | HomeResult::OpenRefused)
        }
    }
}

fn read_request(reader: &mut impl Read) -> io::Result<(u64, HomeOperation)> {
    let (version, request_id, operation) = match read_message(reader)? {
        WireRequest::ListApps {
            version,
            request_id,
        } => (version, request_id, HomeOperation::ListApps),
        WireRequest::OpenApp {
            version,
            request_id,
            id,
        } => (version, request_id, HomeOperation::OpenApp { id }),
    };
    check_version(version)?;
    check_operation(&operation)?;
    Ok((request_id, operation))
}

fn read_reply(reader: &mut impl Read, expected_request_id: u64) -> io::Result<HomeResult> {
    let (version, request_id, result) = match read_message(reader)? {
        WireReply::Apps {
            version,
            request_id,
            apps,
        } => (version, request_id, HomeResult::Apps { apps }),
        WireReply::AppsUnavailable {
            version,
            request_id,
        } => (version, request_id, HomeResult::AppsUnavailable),
        WireReply::OpenAccepted {
            version,
            request_id,
        } => (version, request_id, HomeResult::OpenAccepted),
        WireReply::OpenRefused {
            version,
            request_id,
        } => (version, request_id, HomeResult::OpenRefused),
    };
    check_version(version)?;
    if request_id != expected_request_id {
        return Err(violation());
    }
    check_result(&result)?;
    Ok(result)
}

fn check_version(version: u32) -> io::Result<()> {
    check(version == VERSION)
}

fn check_operation(operation: &HomeOperation) -> io::Result<()> {
    match operation {
        HomeOperation::ListApps => Ok(()),
        HomeOperation::OpenApp { id } => check(is_app_id(id)),
    }
}

fn check_result(result: &HomeResult) -> io::Result<()> {
    let HomeResult::Apps { apps } = result else {
        return Ok(());
    };
    let mut ids = BTreeSet::new();
    check(
        apps.len() <= MAX_APPS
            && apps
                .iter()
                .all(|app| is_app_id(&app.id) && is_app_name(&app.name) && ids.insert(&app.id)),
    )
}

/// The characters and length that a package manifest allows in an ID.
fn is_app_id(id: &str) -> bool {
    (1..=MAX_APP_ID_BYTES).contains(&id.len())
        && id
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_'))
}

fn is_app_name(name: &str) -> bool {
    name.len() <= MAX_APP_NAME_BYTES
        && !name.trim().is_empty()
        && !name.chars().any(char::is_control)
}

fn encode_frame(message: &impl Serialize) -> io::Result<Vec<u8>> {
    let body = serde_json::to_vec(message).map_err(|_| misuse())?;
    if body.len() + 4 > MAX_FRAME_BYTES {
        return Err(misuse());
    }
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// The peer answers only what has left this side, so a buffer is emptied too.
fn send(writer: &mut impl Write, frame: &[u8]) -> io::Result<()> {
    writer
        .write_all(frame)
        .and_then(|()| writer.flush())
        .map_err(stream_error)
}

fn read_message<T: DeserializeOwned>(reader: &mut impl Read) -> io::Result<T> {
    let mut header = [0; 4];
    reader.read_exact(&mut header).map_err(stream_error)?;
    let length = u32::from_be_bytes(header) as usize;
    check((1..=MAX_FRAME_BYTES - header.len()).contains(&length))?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body).map_err(stream_error)?;

    // Serde also reads a struct from a JSON array, so the shape is checked
    // first. The typed pass reads the bytes again, not this value, because a
    // `Value` silently keeps the last of two equal keys.
    let shape: Value = serde_json::from_slice(&body).map_err(|_| violation())?;
    check(shape.is_object())?;
    if let Some(apps) = shape.get("apps").and_then(Value::as_array) {
        check(apps.iter().all(Value::is_object))?;
    }
    serde_json::from_slice(&body).map_err(|_| violation())
}

fn check(valid: bool) -> io::Result<()> {
    valid.then_some(()).ok_or_else(violation)
}

fn ensure_open(closed: bool) -> io::Result<()> {
    if closed {
        return Err(io::Error::new(
            ErrorKind::NotConnected,
            "the Home owner channel has ended",
        ));
    }
    Ok(())
}

/// `InvalidInput` promises that the channel goes on, which no stream error does.
fn stream_error(error: io::Error) -> io::Error {
    match error.kind() {
        ErrorKind::InvalidInput => io::Error::other(error),
        _ => error,
    }
}

/// The other side broke the contract.
fn violation() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid Home owner frame")
}

/// This side asked for something the contract does not allow.
fn misuse() -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, "invalid use of the Home channel")
}
