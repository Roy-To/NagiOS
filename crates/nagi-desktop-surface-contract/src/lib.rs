//! Bounded NIPC v1 surface and focus-input payloads for the Linux 0.1 Desktop.
//!
//! This crate defines wire validation and a host-testable surface lease state
//! machine. It does not authenticate a socket, mint a C1 Session, or prove C3
//! ownership. The Desktop adapter must construct [`SurfaceOwnerBinding`] only
//! from its already-validated C1 Session and live C3 process record, and must
//! call [`SurfaceLease::receive_frame`] with that authenticated binding rather
//! than values supplied by the application payload.

use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::vec::Vec;
use std::{fmt, io, net::Shutdown, os::unix::net::UnixStream};
use std::{io::Read, io::Write};

use nagi_nipc_v1_stream::{read_frame, write_frame, FrameError};
use nagi_sdk::app_contract::{
    CorrelationId, IpcEnvelope, MessageKind, OrderingMetadata, IPC_PROTOCOL_VERSION,
    MAX_IPC_PAYLOAD_BYTES,
};
use nagi_sdk::AppId;

pub const DESKTOP_SURFACE_APP_ID: AppId = AppId::from_identifier(b"org.nagi.desktop");

/// Routing identifier for the development-only local Servo page.
pub const DEVELOPMENT_SERVO_SURFACE_IDENTIFIER: &[u8] = b"org.nagi.dev.servo";
pub const DEVELOPMENT_SERVO_SURFACE_APP_ID: AppId =
    AppId::from_identifier(DEVELOPMENT_SERVO_SURFACE_IDENTIFIER);

pub const MAX_SURFACE_WIDTH: u16 = 1024;
pub const MAX_SURFACE_HEIGHT: u16 = 768;
pub const BYTES_PER_PIXEL: usize = 4;
pub const MAX_FRAME_BYTES: usize =
    MAX_SURFACE_WIDTH as usize * MAX_SURFACE_HEIGHT as usize * BYTES_PER_PIXEL;
pub const MAX_FRAME_CHUNK_BYTES: usize = 256 * 1024;

pub const FRAME_BEGIN_PAYLOAD_TYPE: &str = "nagi.desktop.frame-begin@1";
pub const FRAME_CHUNK_PAYLOAD_TYPE: &str = "nagi.desktop.frame-chunk@1";
pub const FRAME_COMMIT_PAYLOAD_TYPE: &str = "nagi.desktop.frame-commit@1";
pub const INPUT_EVENT_PAYLOAD_TYPE: &str = "nagi.desktop.input-event@1";
pub const SURFACE_READY_PAYLOAD_TYPE: &str = "nagi.desktop.surface-ready@1";
/// The release launcher sets this exact variable on supported app surfaces.
pub const POINTER_WHEEL_LAUNCH_ENV: &str = "NAGI_DESKTOP_POINTER_WHEEL";
/// The release launcher sets this exact variable for timestamped input delivery.
pub const INPUT_CONTEXT_LAUNCH_ENV: &str = "NAGI_DESKTOP_INPUT_CONTEXT";

const WHEEL_SUPPORT_PAYLOAD_TYPE: &str = "nagi.desktop.pointer-wheel-support@1";
const INPUT_CONTEXT_SUPPORT_PAYLOAD_TYPE: &str = "nagi.desktop.input-context-support@1";
pub const INPUT_CONTEXT_EVENT_PAYLOAD_TYPE: &str = "nagi.desktop.input-context@1";

const FRAME_BEGIN_BYTES: usize = 28;
const FRAME_CHUNK_HEADER_BYTES: usize = 28;
const FRAME_COMMIT_BYTES: usize = 24;
const INPUT_COMMON_BYTES: usize = 33;
const SURFACE_READY_BYTES: usize = 20;
const MAX_C1_SESSION_ID_BYTES: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceError {
    InvalidOwnerBinding,
    InvalidEnvelope,
    UnknownPayloadType,
    InvalidPayload,
    InvalidFrameSize,
    FrameTooLarge,
    FrameSequenceNotIncreasing,
    FrameInProgressMismatch,
    InvalidChunkLength,
    InvalidChunkOffset,
    IncompleteFrame,
    InvalidFocusGeneration,
    InvalidInputEvent,
    UnauthorizedOwner,
    Revoked,
    InvalidLifecycleTransition,
    ReapDoesNotMatchOwner,
    SurfaceNotReady,
    StaleInputEvent,
}

/// Server-side binding copied from trusted C1/C3 owners after authentication.
/// The exact opaque C1 Session ID is retained without hashing or truncation.
/// The numeric fields are correlation values, not proofs and must never be
/// accepted from a frame payload as authority.
#[derive(Clone, Eq, PartialEq)]
pub struct SurfaceOwnerBinding {
    session_id: Arc<str>,
    process_id: u32,
    c3_process_generation: u64,
    surface_id: u64,
    surface_generation: u64,
}

impl fmt::Debug for SurfaceOwnerBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SurfaceOwnerBinding")
            .field("session_id", &"<redacted>")
            .field("process_id", &self.process_id)
            .field("c3_process_generation", &self.c3_process_generation)
            .field("surface_id", &self.surface_id)
            .field("surface_generation", &self.surface_generation)
            .finish()
    }
}

impl SurfaceOwnerBinding {
    pub fn new(
        c1_session_id: &str,
        process_id: u32,
        c3_process_generation: u64,
        surface_id: u64,
        surface_generation: u64,
    ) -> Result<Self, SurfaceError> {
        if c1_session_id.is_empty()
            || c1_session_id.len() > MAX_C1_SESSION_ID_BYTES
            || process_id == 0
            || c3_process_generation == 0
            || surface_id == 0
            || surface_generation == 0
        {
            return Err(SurfaceError::InvalidOwnerBinding);
        }
        Ok(Self {
            session_id: Arc::from(c1_session_id),
            process_id,
            c3_process_generation,
            surface_id,
            surface_generation,
        })
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub const fn process_id(&self) -> u32 {
        self.process_id
    }

    pub const fn c3_process_generation(&self) -> u64 {
        self.c3_process_generation
    }

    pub const fn surface_id(&self) -> u64 {
        self.surface_id
    }

    pub const fn surface_generation(&self) -> u64 {
        self.surface_generation
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameBegin {
    pub surface_id: u64,
    pub surface_generation: u64,
    pub frame_id: u64,
    pub width: u16,
    pub height: u16,
}

impl FrameBegin {
    pub fn encode_payload(self) -> Result<Vec<u8>, SurfaceError> {
        self.validate()?;
        let mut bytes = Vec::with_capacity(FRAME_BEGIN_BYTES);
        push_u64(&mut bytes, self.surface_id);
        push_u64(&mut bytes, self.surface_generation);
        push_u64(&mut bytes, self.frame_id);
        push_u16(&mut bytes, self.width);
        push_u16(&mut bytes, self.height);
        Ok(bytes)
    }

    fn decode(payload: &[u8]) -> Result<Self, SurfaceError> {
        if payload.len() != FRAME_BEGIN_BYTES {
            return Err(SurfaceError::InvalidPayload);
        }
        let value = Self {
            surface_id: read_u64(payload, 0)?,
            surface_generation: read_u64(payload, 8)?,
            frame_id: read_u64(payload, 16)?,
            width: read_u16(payload, 24)?,
            height: read_u16(payload, 26)?,
        };
        value.validate()?;
        Ok(value)
    }

    fn validate(self) -> Result<usize, SurfaceError> {
        if self.surface_id == 0 || self.surface_generation == 0 || self.frame_id == 0 {
            return Err(SurfaceError::InvalidPayload);
        }
        if self.width == 0
            || self.height == 0
            || self.width > MAX_SURFACE_WIDTH
            || self.height > MAX_SURFACE_HEIGHT
        {
            return Err(SurfaceError::InvalidFrameSize);
        }
        let bytes = usize::from(self.width)
            .checked_mul(usize::from(self.height))
            .and_then(|pixels| pixels.checked_mul(BYTES_PER_PIXEL))
            .ok_or(SurfaceError::FrameTooLarge)?;
        if bytes > MAX_FRAME_BYTES {
            return Err(SurfaceError::FrameTooLarge);
        }
        Ok(bytes)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameChunk<'a> {
    pub surface_id: u64,
    pub surface_generation: u64,
    pub frame_id: u64,
    pub offset: u32,
    pub pixels: &'a [u8],
}

impl FrameChunk<'_> {
    pub fn encode_payload(&self) -> Result<Vec<u8>, SurfaceError> {
        validate_chunk_bytes(self.pixels.len())?;
        let payload_len = FRAME_CHUNK_HEADER_BYTES
            .checked_add(self.pixels.len())
            .ok_or(SurfaceError::FrameTooLarge)?;
        if payload_len > MAX_IPC_PAYLOAD_BYTES {
            return Err(SurfaceError::FrameTooLarge);
        }
        if self.surface_id == 0 || self.surface_generation == 0 || self.frame_id == 0 {
            return Err(SurfaceError::InvalidPayload);
        }
        let mut bytes = Vec::with_capacity(payload_len);
        push_u64(&mut bytes, self.surface_id);
        push_u64(&mut bytes, self.surface_generation);
        push_u64(&mut bytes, self.frame_id);
        push_u32(&mut bytes, self.offset);
        bytes.extend_from_slice(self.pixels);
        Ok(bytes)
    }

    fn decode(payload: &[u8]) -> Result<FrameChunk<'_>, SurfaceError> {
        if payload.len() <= FRAME_CHUNK_HEADER_BYTES {
            return Err(SurfaceError::InvalidChunkLength);
        }
        let pixels = &payload[FRAME_CHUNK_HEADER_BYTES..];
        validate_chunk_bytes(pixels.len())?;
        let value = FrameChunk {
            surface_id: read_u64(payload, 0)?,
            surface_generation: read_u64(payload, 8)?,
            frame_id: read_u64(payload, 16)?,
            offset: read_u32(payload, 24)?,
            pixels,
        };
        if value.surface_id == 0 || value.surface_generation == 0 || value.frame_id == 0 {
            return Err(SurfaceError::InvalidPayload);
        }
        Ok(value)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameCommit {
    pub surface_id: u64,
    pub surface_generation: u64,
    pub frame_id: u64,
}

impl FrameCommit {
    pub fn encode_payload(self) -> Result<Vec<u8>, SurfaceError> {
        self.validate()?;
        let mut bytes = Vec::with_capacity(FRAME_COMMIT_BYTES);
        push_u64(&mut bytes, self.surface_id);
        push_u64(&mut bytes, self.surface_generation);
        push_u64(&mut bytes, self.frame_id);
        Ok(bytes)
    }

    fn decode(payload: &[u8]) -> Result<Self, SurfaceError> {
        if payload.len() != FRAME_COMMIT_BYTES {
            return Err(SurfaceError::InvalidPayload);
        }
        let value = Self {
            surface_id: read_u64(payload, 0)?,
            surface_generation: read_u64(payload, 8)?,
            frame_id: read_u64(payload, 16)?,
        };
        value.validate()?;
        Ok(value)
    }

    fn validate(self) -> Result<(), SurfaceError> {
        if self.surface_id == 0 || self.surface_generation == 0 || self.frame_id == 0 {
            return Err(SurfaceError::InvalidPayload);
        }
        Ok(())
    }
}

/// The Desktop assigns this route after accepting the app's C3-owned channel.
/// Surface identifiers are routing data only; they are not authentication or
/// authority tokens.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurfaceReady {
    pub surface_id: u64,
    pub surface_generation: u64,
    pub max_width: u16,
    pub max_height: u16,
}

impl SurfaceReady {
    /// The Desktop's existing NIPC route correlation for this assignment.
    pub fn correlation_id(self) -> CorrelationId {
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&self.surface_id.to_be_bytes());
        bytes[8..].copy_from_slice(&self.surface_generation.to_be_bytes());
        CorrelationId(bytes)
    }

    pub fn encode_payload(self) -> Result<Vec<u8>, SurfaceError> {
        self.validate()?;
        let mut bytes = Vec::with_capacity(SURFACE_READY_BYTES);
        push_u64(&mut bytes, self.surface_id);
        push_u64(&mut bytes, self.surface_generation);
        push_u16(&mut bytes, self.max_width);
        push_u16(&mut bytes, self.max_height);
        Ok(bytes)
    }

    fn decode(payload: &[u8]) -> Result<Self, SurfaceError> {
        if payload.len() != SURFACE_READY_BYTES {
            return Err(SurfaceError::InvalidPayload);
        }
        let ready = Self {
            surface_id: read_u64(payload, 0)?,
            surface_generation: read_u64(payload, 8)?,
            max_width: read_u16(payload, 16)?,
            max_height: read_u16(payload, 18)?,
        };
        ready.validate()?;
        Ok(ready)
    }

    fn validate(self) -> Result<(), SurfaceError> {
        if self.surface_id == 0
            || self.surface_generation == 0
            || self.max_width == 0
            || self.max_height == 0
            || self.max_width > MAX_SURFACE_WIDTH
            || self.max_height > MAX_SURFACE_HEIGHT
        {
            return Err(SurfaceError::InvalidPayload);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceFrameMessage<'a> {
    Begin(FrameBegin),
    Chunk(FrameChunk<'a>),
    Commit(FrameCommit),
}

/// Decode a typed NIPC v1 event. The transport adapter remains responsible for
/// validating its socket peer, app route, and C1/C3 binding.
pub fn decode_frame_message<'a>(
    envelope: &IpcEnvelope<'a>,
) -> Result<SurfaceFrameMessage<'a>, SurfaceError> {
    validate_event_envelope(envelope)?;
    match envelope.payload_type {
        FRAME_BEGIN_PAYLOAD_TYPE => Ok(SurfaceFrameMessage::Begin(FrameBegin::decode(
            envelope.payload,
        )?)),
        FRAME_CHUNK_PAYLOAD_TYPE => Ok(SurfaceFrameMessage::Chunk(FrameChunk::decode(
            envelope.payload,
        )?)),
        FRAME_COMMIT_PAYLOAD_TYPE => Ok(SurfaceFrameMessage::Commit(FrameCommit::decode(
            envelope.payload,
        )?)),
        _ => Err(SurfaceError::UnknownPayloadType),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceInputKind {
    Key {
        code: u16,
        pressed: bool,
    },
    PointerMotion {
        x: u16,
        y: u16,
    },
    PointerButton {
        button: u16,
        pressed: bool,
        x: u16,
        y: u16,
    },
    /// Signed 120-units-per-notch deltas, positive right and up.
    PointerWheel {
        x: u16,
        y: u16,
        horizontal: i16,
        vertical: i16,
    },
}

/// Accumulates high-resolution vertical wheel reports within one focus.
#[derive(Debug, Default)]
pub struct VerticalWheel {
    generation: u64,
    remainder: i32,
}

impl VerticalWheel {
    /// Move three rows per notch within the viewport and discard only
    /// the remainder pointing past the resulting edge.
    pub fn scroll_position(
        &mut self,
        generation: u64,
        delta: i16,
        current: usize,
        max_scroll: usize,
    ) -> usize {
        if generation != self.generation {
            self.generation = generation;
            self.remainder = 0;
        }
        let units = self.remainder + i32::from(delta);
        let movement = -3 * (units / 120) as isize;
        let next = current
            .min(max_scroll)
            .saturating_add_signed(movement)
            .min(max_scroll);
        self.remainder = units % 120;
        if (next == 0 && self.remainder > 0) || (next == max_scroll && self.remainder < 0) {
            self.remainder = 0;
        }
        next
    }
}

/// Compatibility selected for the authenticated surface at launch. Legacy
/// clients must never receive a wheel payload they cannot decode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceInputSupport {
    Legacy,
    PointerWheel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurfaceInputEvent {
    pub surface_id: u64,
    pub surface_generation: u64,
    pub focus_generation: u64,
    pub sequence: u64,
    pub kind: SurfaceInputKind,
}

impl SurfaceInputEvent {
    pub fn encode_payload(self) -> Result<Vec<u8>, SurfaceError> {
        self.validate()?;
        let mut bytes = Vec::with_capacity(44);
        push_u64(&mut bytes, self.surface_id);
        push_u64(&mut bytes, self.surface_generation);
        push_u64(&mut bytes, self.focus_generation);
        push_u64(&mut bytes, self.sequence);
        match self.kind {
            SurfaceInputKind::Key { code, pressed } => {
                bytes.push(1);
                push_u16(&mut bytes, code);
                bytes.push(u8::from(pressed));
            }
            SurfaceInputKind::PointerMotion { x, y } => {
                bytes.push(2);
                push_u16(&mut bytes, x);
                push_u16(&mut bytes, y);
            }
            SurfaceInputKind::PointerButton {
                button,
                pressed,
                x,
                y,
            } => {
                bytes.push(3);
                push_u16(&mut bytes, button);
                bytes.push(u8::from(pressed));
                push_u16(&mut bytes, x);
                push_u16(&mut bytes, y);
            }
            SurfaceInputKind::PointerWheel {
                x,
                y,
                horizontal,
                vertical,
            } => {
                bytes.push(4);
                push_u16(&mut bytes, x);
                push_u16(&mut bytes, y);
                bytes.extend_from_slice(&horizontal.to_le_bytes());
                bytes.extend_from_slice(&vertical.to_le_bytes());
            }
        }
        if bytes.len() > MAX_IPC_PAYLOAD_BYTES {
            return Err(SurfaceError::InvalidInputEvent);
        }
        Ok(bytes)
    }

    pub fn decode(envelope: &IpcEnvelope<'_>) -> Result<Self, SurfaceError> {
        validate_event_envelope(envelope)?;
        if envelope.payload_type != INPUT_EVENT_PAYLOAD_TYPE
            || envelope.payload.len() < INPUT_COMMON_BYTES
        {
            return Err(SurfaceError::InvalidPayload);
        }
        let payload = envelope.payload;
        let common = Self {
            surface_id: read_u64(payload, 0)?,
            surface_generation: read_u64(payload, 8)?,
            focus_generation: read_u64(payload, 16)?,
            sequence: read_u64(payload, 24)?,
            kind: match payload[32] {
                1 if payload.len() == 36 => SurfaceInputKind::Key {
                    code: read_u16(payload, 33)?,
                    pressed: read_bool(payload, 35)?,
                },
                2 if payload.len() == 37 => SurfaceInputKind::PointerMotion {
                    x: read_u16(payload, 33)?,
                    y: read_u16(payload, 35)?,
                },
                3 if payload.len() == 40 => SurfaceInputKind::PointerButton {
                    button: read_u16(payload, 33)?,
                    pressed: read_bool(payload, 35)?,
                    x: read_u16(payload, 36)?,
                    y: read_u16(payload, 38)?,
                },
                4 if payload.len() == 41 => SurfaceInputKind::PointerWheel {
                    x: read_u16(payload, 33)?,
                    y: read_u16(payload, 35)?,
                    horizontal: read_u16(payload, 37)? as i16,
                    vertical: read_u16(payload, 39)? as i16,
                },
                _ => return Err(SurfaceError::InvalidInputEvent),
            },
        };
        common.validate()?;
        Ok(common)
    }

    fn decode_payload(payload: &[u8]) -> Result<Self, SurfaceError> {
        if payload.len() < INPUT_COMMON_BYTES {
            return Err(SurfaceError::InvalidPayload);
        }
        let kind = match payload[32] {
            1 if payload.len() == 36 => SurfaceInputKind::Key {
                code: read_u16(payload, 33)?,
                pressed: read_bool(payload, 35)?,
            },
            2 if payload.len() == 37 => SurfaceInputKind::PointerMotion {
                x: read_u16(payload, 33)?,
                y: read_u16(payload, 35)?,
            },
            3 if payload.len() == 40 => SurfaceInputKind::PointerButton {
                button: read_u16(payload, 33)?,
                pressed: read_bool(payload, 35)?,
                x: read_u16(payload, 36)?,
                y: read_u16(payload, 38)?,
            },
            4 if payload.len() == 41 => SurfaceInputKind::PointerWheel {
                x: read_u16(payload, 33)?,
                y: read_u16(payload, 35)?,
                horizontal: read_u16(payload, 37)? as i16,
                vertical: read_u16(payload, 39)? as i16,
            },
            _ => return Err(SurfaceError::InvalidInputEvent),
        };
        let event = Self {
            surface_id: read_u64(payload, 0)?,
            surface_generation: read_u64(payload, 8)?,
            focus_generation: read_u64(payload, 16)?,
            sequence: read_u64(payload, 24)?,
            kind,
        };
        event.validate()?;
        Ok(event)
    }

    fn validate(self) -> Result<(), SurfaceError> {
        if self.surface_id == 0
            || self.surface_generation == 0
            || self.focus_generation == 0
            || self.sequence == 0
        {
            return Err(SurfaceError::InvalidInputEvent);
        }
        match self.kind {
            SurfaceInputKind::Key { code, .. } if code != 0 => Ok(()),
            SurfaceInputKind::PointerMotion { x, y }
                if x < MAX_SURFACE_WIDTH && y < MAX_SURFACE_HEIGHT =>
            {
                Ok(())
            }
            SurfaceInputKind::PointerButton { button, x, y, .. }
                if button != 0 && x < MAX_SURFACE_WIDTH && y < MAX_SURFACE_HEIGHT =>
            {
                Ok(())
            }
            SurfaceInputKind::PointerWheel {
                x,
                y,
                horizontal,
                vertical,
            } if x < MAX_SURFACE_WIDTH
                && y < MAX_SURFACE_HEIGHT
                && (horizontal != 0 || vertical != 0) =>
            {
                Ok(())
            }
            _ => Err(SurfaceError::InvalidInputEvent),
        }
    }
}

/// Trusted Desktop observation attached to one focus-routed input. Timestamps
/// use CLOCK_MONOTONIC and are absent when the kernel device did not confirm
/// that clock. The visible frame metadata is sampled only after its framebuffer
/// commit succeeds; apps may use it to reject input that predates a prompt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurfaceInputContext {
    pub event: SurfaceInputEvent,
    pub input_monotonic_ns: Option<u64>,
    pub displayed_frame_id: Option<u64>,
    pub displayed_monotonic_ns: Option<u64>,
}

impl SurfaceInputContext {
    pub fn encode_payload(self) -> Result<Vec<u8>, SurfaceError> {
        self.event.validate()?;
        if self.displayed_frame_id.is_some() != self.displayed_monotonic_ns.is_some()
            || self.displayed_frame_id == Some(0)
        {
            return Err(SurfaceError::InvalidInputEvent);
        }
        let mut payload = self.event.encode_payload()?;
        for value in [
            self.input_monotonic_ns,
            self.displayed_frame_id,
            self.displayed_monotonic_ns,
        ] {
            payload.push(u8::from(value.is_some()));
            push_u64(&mut payload, value.unwrap_or(0));
        }
        if payload.len() > MAX_IPC_PAYLOAD_BYTES {
            return Err(SurfaceError::InvalidInputEvent);
        }
        Ok(payload)
    }

    pub fn decode(envelope: &IpcEnvelope<'_>) -> Result<Self, SurfaceError> {
        validate_event_envelope(envelope)?;
        if envelope.payload_type != INPUT_CONTEXT_EVENT_PAYLOAD_TYPE
            || envelope.payload.len() < INPUT_COMMON_BYTES + 27
        {
            return Err(SurfaceError::InvalidPayload);
        }
        let payload = envelope.payload;
        let event_len = match payload[32] {
            1 => 36,
            2 => 37,
            3 => 40,
            4 => 41,
            _ => return Err(SurfaceError::InvalidInputEvent),
        };
        if payload.len() != event_len + 27 {
            return Err(SurfaceError::InvalidPayload);
        }
        let event = SurfaceInputEvent::decode_payload(&payload[..event_len])?;
        let mut offset = event_len;
        let mut take_optional = || -> Result<Option<u64>, SurfaceError> {
            let present = read_bool(payload, offset)?;
            let value = read_u64(payload, offset + 1)?;
            offset += 9;
            if present {
                Ok(Some(value))
            } else if value == 0 {
                Ok(None)
            } else {
                Err(SurfaceError::InvalidPayload)
            }
        };
        let context = Self {
            event,
            input_monotonic_ns: take_optional()?,
            displayed_frame_id: take_optional()?,
            displayed_monotonic_ns: take_optional()?,
        };
        if context.displayed_frame_id.is_some() != context.displayed_monotonic_ns.is_some()
            || context.displayed_frame_id == Some(0)
        {
            return Err(SurfaceError::InvalidInputEvent);
        }
        Ok(context)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceLeaseState {
    Active,
    RevokedAwaitingExactReap,
    Retired,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputSecurityMode {
    Ordinary,
    Secure,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SurfaceFrame {
    pub frame_id: u64,
    pub width: u16,
    pub height: u16,
    /// RGBA8 bytes in little-endian channel order with a tight stride.
    pub pixels: Vec<u8>,
}

struct PendingFrame {
    frame_id: u64,
    width: u16,
    height: u16,
    expected_bytes: usize,
    pixels: Vec<u8>,
}

struct FrameAssembler {
    surface_id: u64,
    surface_generation: u64,
    last_committed_frame_id: u64,
    pending: Option<PendingFrame>,
}

impl FrameAssembler {
    fn new(surface_id: u64, surface_generation: u64) -> Self {
        Self {
            surface_id,
            surface_generation,
            last_committed_frame_id: 0,
            pending: None,
        }
    }

    fn begin(&mut self, begin: FrameBegin) -> Result<(), SurfaceError> {
        let expected_bytes = begin.validate()?;
        self.ensure_surface(begin.surface_id, begin.surface_generation)?;
        if self.pending.is_some() {
            return Err(SurfaceError::FrameInProgressMismatch);
        }
        if begin.frame_id <= self.last_committed_frame_id {
            return Err(SurfaceError::FrameSequenceNotIncreasing);
        }
        self.pending = Some(PendingFrame {
            frame_id: begin.frame_id,
            width: begin.width,
            height: begin.height,
            expected_bytes,
            pixels: Vec::with_capacity(expected_bytes),
        });
        Ok(())
    }

    fn push_chunk(&mut self, chunk: FrameChunk<'_>) -> Result<(), SurfaceError> {
        self.ensure_surface(chunk.surface_id, chunk.surface_generation)?;
        validate_chunk_bytes(chunk.pixels.len())?;
        let Some(pending) = self.pending.as_mut() else {
            return Err(SurfaceError::FrameInProgressMismatch);
        };
        let current_offset =
            u32::try_from(pending.pixels.len()).map_err(|_| SurfaceError::InvalidChunkOffset)?;
        if chunk.frame_id != pending.frame_id {
            return Err(SurfaceError::FrameInProgressMismatch);
        }
        if chunk.offset != current_offset {
            self.pending = None;
            return Err(SurfaceError::InvalidChunkOffset);
        }
        let end = pending
            .pixels
            .len()
            .checked_add(chunk.pixels.len())
            .ok_or(SurfaceError::FrameTooLarge)?;
        if end > pending.expected_bytes {
            self.pending = None;
            return Err(SurfaceError::FrameTooLarge);
        }
        pending.pixels.extend_from_slice(chunk.pixels);
        Ok(())
    }

    fn commit(&mut self, commit: FrameCommit) -> Result<SurfaceFrame, SurfaceError> {
        commit.validate()?;
        self.ensure_surface(commit.surface_id, commit.surface_generation)?;
        let Some(pending) = self.pending.take() else {
            return Err(SurfaceError::FrameInProgressMismatch);
        };
        if commit.frame_id != pending.frame_id {
            return Err(SurfaceError::FrameInProgressMismatch);
        }
        if pending.pixels.len() != pending.expected_bytes {
            return Err(SurfaceError::IncompleteFrame);
        }
        self.last_committed_frame_id = pending.frame_id;
        Ok(SurfaceFrame {
            frame_id: pending.frame_id,
            width: pending.width,
            height: pending.height,
            pixels: pending.pixels,
        })
    }

    fn abort(&mut self) {
        self.pending = None;
    }

    fn ensure_surface(&self, surface_id: u64, surface_generation: u64) -> Result<(), SurfaceError> {
        if surface_id != self.surface_id || surface_generation != self.surface_generation {
            return Err(SurfaceError::FrameInProgressMismatch);
        }
        Ok(())
    }
}

/// Desktop-owned state for one server-created surface lease.
pub struct SurfaceLease {
    owner: SurfaceOwnerBinding,
    max_width: u16,
    max_height: u16,
    state: SurfaceLeaseState,
    assembler: FrameAssembler,
    presented: Option<SurfaceFrame>,
    quarantined: Option<SurfaceFrame>,
    last_focus_generation: u64,
    focused_generation: Option<u64>,
    input_sequence: u64,
    input_support: SurfaceInputSupport,
}

impl SurfaceLease {
    /// Create a server-side lease using the dimensions assigned to the app.
    /// The limits are retained here so decoded app frame messages cannot
    /// exceed the Desktop assignment even if they fit the protocol-wide cap.
    pub fn new(
        owner: SurfaceOwnerBinding,
        max_width: u16,
        max_height: u16,
    ) -> Result<Self, SurfaceError> {
        Self::with_input_support(owner, max_width, max_height, SurfaceInputSupport::Legacy)
    }

    pub fn with_input_support(
        owner: SurfaceOwnerBinding,
        max_width: u16,
        max_height: u16,
        input_support: SurfaceInputSupport,
    ) -> Result<Self, SurfaceError> {
        if max_width == 0
            || max_height == 0
            || max_width > MAX_SURFACE_WIDTH
            || max_height > MAX_SURFACE_HEIGHT
        {
            return Err(SurfaceError::InvalidFrameSize);
        }
        let assembler = FrameAssembler::new(owner.surface_id, owner.surface_generation);
        Ok(Self {
            owner,
            max_width,
            max_height,
            state: SurfaceLeaseState::Active,
            assembler,
            presented: None,
            quarantined: None,
            last_focus_generation: 0,
            focused_generation: None,
            input_sequence: 0,
            input_support,
        })
    }

    pub const fn state(&self) -> SurfaceLeaseState {
        self.state
    }

    pub fn presented_frame(&self) -> Option<&SurfaceFrame> {
        (self.state == SurfaceLeaseState::Active)
            .then_some(self.presented.as_ref())
            .flatten()
    }

    /// Accept one already-decoded app frame message from a peer authenticated
    /// against the C1/C3 values retained by this server-side lease.
    pub fn receive_frame(
        &mut self,
        authenticated_owner: &SurfaceOwnerBinding,
        message: SurfaceFrameMessage<'_>,
    ) -> Result<bool, SurfaceError> {
        self.ensure_active()?;
        self.ensure_owner(authenticated_owner)?;
        match message {
            SurfaceFrameMessage::Begin(begin) => {
                if begin.width > self.max_width || begin.height > self.max_height {
                    return Err(SurfaceError::InvalidFrameSize);
                }
                self.assembler.begin(begin)?;
                Ok(false)
            }
            SurfaceFrameMessage::Chunk(chunk) => {
                self.assembler.push_chunk(chunk)?;
                Ok(false)
            }
            SurfaceFrameMessage::Commit(commit) => {
                self.presented = Some(self.assembler.commit(commit)?);
                Ok(true)
            }
        }
    }

    /// Advance focus only from the Desktop's focus owner; app input cannot
    /// select or change its own destination.
    pub fn focus(&mut self, focus_generation: u64) -> Result<(), SurfaceError> {
        self.ensure_active()?;
        if focus_generation == 0 || focus_generation <= self.last_focus_generation {
            return Err(SurfaceError::InvalidFocusGeneration);
        }
        self.last_focus_generation = focus_generation;
        self.focused_generation = Some(focus_generation);
        Ok(())
    }

    pub fn blur(&mut self, focus_generation: u64) -> Result<(), SurfaceError> {
        self.ensure_active()?;
        if focus_generation == 0 || focus_generation <= self.last_focus_generation {
            return Err(SurfaceError::InvalidFocusGeneration);
        }
        self.last_focus_generation = focus_generation;
        self.focused_generation = None;
        Ok(())
    }

    /// The Desktop sends input only to the focused lease. Secure input mode
    /// intentionally produces no app event; C1 retains its existing password
    /// path.
    pub fn dispatch_input(
        &mut self,
        authenticated_owner: &SurfaceOwnerBinding,
        mode: InputSecurityMode,
        kind: SurfaceInputKind,
    ) -> Result<Option<SurfaceInputEvent>, SurfaceError> {
        self.ensure_active()?;
        self.ensure_owner(authenticated_owner)?;
        if mode == InputSecurityMode::Secure {
            return Ok(None);
        }
        let Some(focus_generation) = self.focused_generation else {
            return Ok(None);
        };
        if matches!(kind, SurfaceInputKind::PointerWheel { .. })
            && self.input_support == SurfaceInputSupport::Legacy
        {
            return Ok(None);
        }
        let sequence = self
            .input_sequence
            .checked_add(1)
            .ok_or(SurfaceError::InvalidInputEvent)?;
        let event = SurfaceInputEvent {
            surface_id: self.owner.surface_id,
            surface_generation: self.owner.surface_generation,
            focus_generation,
            sequence,
            kind,
        };
        event.validate()?;
        self.input_sequence = sequence;
        Ok(Some(event))
    }

    /// Immediately stop accepting frames and input. Committed pixels become
    /// invisible but remain quarantined until the exact C3 child has been
    /// reaped; uncertain reap results must not call `confirm_exact_reap`.
    pub fn revoke(&mut self) -> Result<(), SurfaceError> {
        self.ensure_active()?;
        self.state = SurfaceLeaseState::RevokedAwaitingExactReap;
        self.focused_generation = None;
        self.assembler.abort();
        self.quarantined = self.presented.take();
        Ok(())
    }

    /// Release quarantined pixels only after the caller has received C3's
    /// exact-reap confirmation for the same retained owner binding.
    pub fn confirm_exact_reap(
        &mut self,
        reaped_owner: &SurfaceOwnerBinding,
    ) -> Result<(), SurfaceError> {
        if reaped_owner != &self.owner {
            return Err(SurfaceError::ReapDoesNotMatchOwner);
        }
        if self.state != SurfaceLeaseState::RevokedAwaitingExactReap {
            return Err(SurfaceError::InvalidLifecycleTransition);
        }
        self.quarantined = None;
        self.state = SurfaceLeaseState::Retired;
        Ok(())
    }

    fn ensure_active(&self) -> Result<(), SurfaceError> {
        if self.state == SurfaceLeaseState::Active {
            Ok(())
        } else {
            Err(SurfaceError::Revoked)
        }
    }

    fn ensure_owner(&self, observed: &SurfaceOwnerBinding) -> Result<(), SurfaceError> {
        if observed == &self.owner {
            Ok(())
        } else {
            Err(SurfaceError::UnauthorizedOwner)
        }
    }
}

/// Desktop-side NIPC endpoint for one C3-provisioned child stream.
///
/// This adapter owns only the surface protocol and lease state. Its caller
/// must supply the per-child stream and construct the owner binding from the
/// already-validated C1 Session and exact C3 app-process record. App IDs,
/// correlation IDs, and the numeric owner fields remain routing/correlation
/// data; this type does not authenticate a peer or create authority.
pub struct SurfaceServer {
    stream: UnixStream,
    channel: Arc<SharedSurfaceServerChannel>,
    owner: SurfaceOwnerBinding,
    config: SurfaceClientConfig,
    assignment: SurfaceReady,
    lease: SurfaceLease,
    last_app_sequence: u64,
    next_desktop_sequence: u64,
    // `None` means the app has not yet sent either its context capability or
    // its first frame. Drop input during that short startup window: treating
    // an unconsumed opt-in as a legacy client could send the wrong wire event
    // to a context-aware reader.
    input_context_supported: Option<bool>,
    initialized: bool,
}

struct SharedSurfaceServerChannel {
    poisoned: AtomicBool,
    shutdown_complete: Mutex<bool>,
}

impl SharedSurfaceServerChannel {
    fn is_poisoned(&self) -> bool {
        self.poisoned.load(AtomicOrdering::Acquire)
    }

    fn mark_poisoned(&self) {
        self.poisoned.store(true, AtomicOrdering::Release);
    }

    fn shutdown(&self, stream: &UnixStream) -> io::Result<()> {
        let mut shutdown_complete = self
            .shutdown_complete
            .lock()
            .map_err(|_| io::Error::other("surface server shutdown state poisoned"))?;
        if *shutdown_complete {
            return Ok(());
        }
        stream.shutdown(Shutdown::Both)?;
        *shutdown_complete = true;
        Ok(())
    }
}

/// Owner-only handle for interrupting blocking Desktop-side surface I/O.
/// It carries no authority or wire data; callers must still revoke the lease
/// and confirm the exact C3 reap in order.
#[derive(Clone)]
pub struct SurfaceServerIoCancelHandle {
    stream: Arc<UnixStream>,
    channel: Arc<SharedSurfaceServerChannel>,
}

impl SurfaceServerIoCancelHandle {
    /// Wake a pending server read or write and prevent new server operations.
    /// A blocked operation returns through the server's terminal error path,
    /// which revokes the lease. The owner must still call `revoke` after the
    /// worker returns, including when the operation completed during the race.
    pub fn cancel_pending_io(&self) -> io::Result<()> {
        self.channel.mark_poisoned();
        self.channel.shutdown(&self.stream)
    }
}

#[derive(Debug)]
pub enum SurfaceServerError {
    Contract(SurfaceError),
    Transport(FrameError),
    Io(io::Error),
    ChannelPoisoned,
    PeerClosed,
}

struct DeadlineReader<'a> {
    stream: &'a UnixStream,
    deadline: Instant,
    still_live: &'a mut dyn FnMut() -> bool,
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            if !(self.still_live)() {
                return Err(io::Error::other("surface receive cancelled"));
            }
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            let timeout = remaining.clamp(Duration::from_micros(1), Duration::from_millis(25));
            self.stream.set_read_timeout(Some(timeout))?;
            match self.stream.read(buffer) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                result => return result,
            }
        }
    }
}

impl SurfaceServer {
    /// Create the protocol endpoint after C3 has supplied an exclusive child
    /// stream and the C2 caller has checked the C1/C3 owner binding.
    pub fn new(
        stream: UnixStream,
        owner: SurfaceOwnerBinding,
        config: SurfaceClientConfig,
        assignment: SurfaceReady,
    ) -> Result<Self, SurfaceError> {
        Self::with_input_support(
            stream,
            owner,
            config,
            assignment,
            SurfaceInputSupport::Legacy,
        )
    }

    pub fn with_input_support(
        stream: UnixStream,
        owner: SurfaceOwnerBinding,
        config: SurfaceClientConfig,
        assignment: SurfaceReady,
        input_support: SurfaceInputSupport,
    ) -> Result<Self, SurfaceError> {
        assignment.validate()?;
        if owner.surface_id() != assignment.surface_id
            || owner.surface_generation() != assignment.surface_generation
        {
            return Err(SurfaceError::InvalidOwnerBinding);
        }
        let lease = SurfaceLease::with_input_support(
            owner.clone(),
            assignment.max_width,
            assignment.max_height,
            input_support,
        )?;
        Ok(Self {
            stream,
            channel: Arc::new(SharedSurfaceServerChannel {
                poisoned: AtomicBool::new(false),
                shutdown_complete: Mutex::new(false),
            }),
            owner,
            config,
            assignment,
            lease,
            last_app_sequence: 0,
            next_desktop_sequence: 1,
            input_context_supported: None,
            initialized: false,
        })
    }

    /// Create an owner-held cancellation handle before moving this server into
    /// a blocking per-child worker. After cancelling, wait for that worker to
    /// return, call `revoke`, then wait for C3's exact reap before retiring the
    /// lease with `confirm_exact_reap`.
    pub fn io_cancel_handle(&self) -> Result<SurfaceServerIoCancelHandle, SurfaceServerError> {
        let stream = Arc::new(self.stream.try_clone().map_err(SurfaceServerError::Io)?);
        Ok(SurfaceServerIoCancelHandle {
            stream,
            channel: Arc::clone(&self.channel),
        })
    }

    /// Send the Desktop-assigned surface route. Repeated calls return the
    /// original assignment without sending a second event.
    pub fn initialize(&mut self) -> Result<SurfaceReady, SurfaceServerError> {
        self.ensure_usable()?;
        if self.initialized {
            return Ok(self.assignment);
        }
        let payload = self
            .assignment
            .encode_payload()
            .map_err(SurfaceServerError::Contract)?;
        self.write_desktop_event(SURFACE_READY_PAYLOAD_TYPE, &payload)?;
        self.initialized = true;
        Ok(self.assignment)
    }

    pub const fn state(&self) -> SurfaceLeaseState {
        self.lease.state()
    }

    pub const fn assignment(&self) -> SurfaceReady {
        self.assignment
    }

    /// Check the complete C1/C3/surface owner before a caller performs
    /// revoke or exact-reap side effects on a returned server.
    pub fn matches_owner_binding(&self, expected: &SurfaceOwnerBinding) -> bool {
        &self.owner == expected
    }

    /// Return the last committed frame only while the shared channel remains
    /// live. Cancellation hides it immediately, before lease revocation.
    pub fn presented_frame(&self) -> Option<&SurfaceFrame> {
        if self.channel.is_poisoned() {
            None
        } else {
            self.lease.presented_frame()
        }
    }

    pub fn focus(&mut self, focus_generation: u64) -> Result<(), SurfaceServerError> {
        self.ensure_initialized()?;
        self.lease
            .focus(focus_generation)
            .map_err(SurfaceServerError::Contract)
    }

    pub fn blur(&mut self, focus_generation: u64) -> Result<(), SurfaceServerError> {
        self.ensure_initialized()?;
        self.lease
            .blur(focus_generation)
            .map_err(SurfaceServerError::Contract)
    }

    /// Read one app frame event. A complete commit returns Some(true), an
    /// accepted begin/chunk returns Some(false), and an orderly peer close is
    /// reported as PeerClosed. Any malformed event terminally closes the
    /// channel before returning its error.
    pub fn receive_frame(&mut self) -> Result<Option<bool>, SurfaceServerError> {
        self.receive_frame_using(read_frame)
    }

    /// Use a single absolute deadline for the complete event, including partial
    /// reads. Recheck the owner's liveness between reads and short socket waits.
    /// A cancelled or incomplete event terminates the channel.
    pub fn receive_frame_until(
        &mut self,
        deadline: Instant,
        mut still_live: impl FnMut() -> bool,
    ) -> Result<Option<bool>, SurfaceServerError> {
        self.receive_frame_using(|stream| {
            let previous_timeout = stream.read_timeout()?;
            let result = read_frame(&mut DeadlineReader {
                stream,
                deadline,
                still_live: &mut still_live,
            });
            let restore = stream.set_read_timeout(previous_timeout);
            let wire = result?;
            restore?;
            if !still_live() {
                return Err(io::Error::other("surface receive cancelled").into());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::from(io::ErrorKind::TimedOut).into());
            }
            Ok(wire)
        })
    }

    fn receive_frame_using(
        &mut self,
        read_wire: impl FnOnce(&mut UnixStream) -> Result<Option<Vec<u8>>, FrameError>,
    ) -> Result<Option<bool>, SurfaceServerError> {
        self.ensure_initialized()?;
        let wire = match read_wire(&mut self.stream) {
            Ok(Some(wire)) => wire,
            Ok(None) => {
                if self.channel.is_poisoned() {
                    let _ = self.ensure_usable();
                    return Err(SurfaceServerError::ChannelPoisoned);
                }
                return self.poison(SurfaceServerError::PeerClosed);
            }
            Err(error) => {
                if self.channel.is_poisoned() {
                    let _ = self.ensure_usable();
                    return Err(SurfaceServerError::ChannelPoisoned);
                }
                return self.poison(SurfaceServerError::Transport(error));
            }
        };
        // Cancellation may race with a successful read. Do not decode or
        // publish data received after the owner has made the channel terminal.
        self.ensure_usable()?;
        let envelope = match IpcEnvelope::decode(&wire) {
            Ok(envelope) => envelope,
            Err(_) => {
                return self.poison(SurfaceServerError::Contract(SurfaceError::InvalidEnvelope));
            }
        };
        if !self.app_route_matches(&envelope) {
            return self.poison(SurfaceServerError::Contract(SurfaceError::InvalidEnvelope));
        }
        let expected_sequence = match self.last_app_sequence.checked_add(1) {
            Some(sequence) => sequence,
            None => {
                return self.poison(SurfaceServerError::Contract(SurfaceError::InvalidEnvelope));
            }
        };
        if envelope.ordering.sequence != Some(expected_sequence) {
            return self.poison(SurfaceServerError::Contract(SurfaceError::InvalidEnvelope));
        }
        let frame_started =
            self.lease.assembler.pending.is_some() || self.lease.presented.is_some();
        if envelope.payload_type == WHEEL_SUPPORT_PAYLOAD_TYPE {
            // Optional capabilities are the first one or two app events,
            // before any frame starts. Legacy clients still send their first
            // frame at sequence one.
            if expected_sequence > 2
                || frame_started
                || !envelope.payload.is_empty()
                || self.lease.input_support != SurfaceInputSupport::Legacy
            {
                return self.poison(SurfaceServerError::Contract(SurfaceError::InvalidPayload));
            }
            self.lease.input_support = SurfaceInputSupport::PointerWheel;
            self.last_app_sequence = expected_sequence;
            return Ok(Some(false));
        }
        if envelope.payload_type == INPUT_CONTEXT_SUPPORT_PAYLOAD_TYPE {
            if expected_sequence > 2
                || frame_started
                || !envelope.payload.is_empty()
                || self.input_context_supported == Some(true)
            {
                return self.poison(SurfaceServerError::Contract(SurfaceError::InvalidPayload));
            }
            self.input_context_supported = Some(true);
            self.last_app_sequence = expected_sequence;
            return Ok(Some(false));
        }
        let message = match decode_frame_message(&envelope) {
            Ok(message) => message,
            Err(error) => return self.poison(SurfaceServerError::Contract(error)),
        };
        // A first frame without the optional capability establishes the
        // legacy wire mode. Until either this or the opt-in is read, input
        // dispatch stays fail-closed.
        if self.input_context_supported.is_none() {
            self.input_context_supported = Some(false);
        }
        match self.lease.receive_frame(&self.owner, message) {
            Ok(presented) => {
                // If cancellation raced with frame assembly, revoke before the
                // worker can return a newly committed frame to its owner.
                self.ensure_usable()?;
                self.last_app_sequence = expected_sequence;
                Ok(Some(presented))
            }
            Err(error) => self.poison(SurfaceServerError::Contract(error)),
        }
    }

    /// Send normal input only when this lease is focused. Secure input and
    /// input for an unfocused surface produce no app event.
    pub fn dispatch_input(
        &mut self,
        mode: InputSecurityMode,
        kind: SurfaceInputKind,
    ) -> Result<bool, SurfaceServerError> {
        self.ensure_initialized()?;
        self.ensure_usable()?;
        let event = match self.lease.dispatch_input(&self.owner, mode, kind) {
            Ok(Some(event)) => event,
            Ok(None) => return Ok(false),
            Err(error) => return self.poison(SurfaceServerError::Contract(error)),
        };
        let payload = match event.encode_payload() {
            Ok(payload) => payload,
            Err(error) => return self.poison(SurfaceServerError::Contract(error)),
        };
        self.write_desktop_event(INPUT_EVENT_PAYLOAD_TYPE, &payload)?;
        Ok(true)
    }

    /// Dispatch an input event with kernel origin and the last successfully
    /// committed display frame. Context-aware clients must use this instead of
    /// guessing input age from socket receive time. Legacy clients keep the
    /// original wire event unchanged.
    pub fn dispatch_input_with_context(
        &mut self,
        mode: InputSecurityMode,
        kind: SurfaceInputKind,
        input_monotonic_ns: Option<u64>,
        displayed_frame: Option<(u64, Option<u64>)>,
    ) -> Result<bool, SurfaceServerError> {
        self.ensure_initialized()?;
        self.ensure_usable()?;
        match self.input_context_supported {
            // The app's capability event may already be queued on the stream
            // while the desktop input queue wakes first. Do not emit legacy
            // input until the app has explicitly opted in or its first frame
            // has established that it is a legacy client.
            None => return Ok(false),
            Some(false) => return self.dispatch_input(mode, kind),
            Some(true) => {}
        }
        let event = match self.lease.dispatch_input(&self.owner, mode, kind) {
            Ok(Some(event)) => event,
            Ok(None) => return Ok(false),
            Err(error) => return self.poison(SurfaceServerError::Contract(error)),
        };
        let (displayed_frame_id, displayed_monotonic_ns) = match displayed_frame {
            // If the display clock is unavailable, omit both fields instead
            // of poisoning an otherwise valid input channel with a partial
            // context. Confirmation-sensitive apps will fail closed on None.
            Some((frame_id, Some(timestamp))) => (Some(frame_id), Some(timestamp)),
            None | Some((_, None)) => (None, None),
        };
        let payload = match (SurfaceInputContext {
            event,
            input_monotonic_ns,
            displayed_frame_id,
            displayed_monotonic_ns,
        })
        .encode_payload()
        {
            Ok(payload) => payload,
            Err(error) => return self.poison(SurfaceServerError::Contract(error)),
        };
        self.write_desktop_event(INPUT_CONTEXT_EVENT_PAYLOAD_TYPE, &payload)?;
        Ok(true)
    }

    /// Stop frame and input traffic immediately. Pixels remain quarantined in
    /// the lease until the caller confirms C3's exact reap for this owner.
    pub fn revoke(&mut self) -> Result<(), SurfaceServerError> {
        match self.lease.state() {
            SurfaceLeaseState::Active => {
                self.lease.revoke().map_err(SurfaceServerError::Contract)?;
            }
            SurfaceLeaseState::RevokedAwaitingExactReap => {}
            SurfaceLeaseState::Retired => {
                return Err(SurfaceServerError::Contract(
                    SurfaceError::InvalidLifecycleTransition,
                ));
            }
        }
        self.channel.mark_poisoned();
        self.channel
            .shutdown(&self.stream)
            .map_err(SurfaceServerError::Io)
    }

    pub fn confirm_exact_reap(
        &mut self,
        reaped_owner: &SurfaceOwnerBinding,
    ) -> Result<(), SurfaceServerError> {
        self.lease
            .confirm_exact_reap(reaped_owner)
            .map_err(SurfaceServerError::Contract)
    }

    fn ensure_initialized(&mut self) -> Result<(), SurfaceServerError> {
        self.ensure_usable()?;
        if self.initialized {
            Ok(())
        } else {
            Err(SurfaceServerError::Contract(SurfaceError::SurfaceNotReady))
        }
    }

    fn ensure_usable(&mut self) -> Result<(), SurfaceServerError> {
        if self.channel.is_poisoned() {
            if self.lease.state() == SurfaceLeaseState::Active {
                let _ = self.lease.revoke();
            }
            let _ = self.channel.shutdown(&self.stream);
            Err(SurfaceServerError::ChannelPoisoned)
        } else {
            Ok(())
        }
    }

    fn app_route_matches(&self, envelope: &IpcEnvelope<'_>) -> bool {
        envelope.protocol_version == IPC_PROTOCOL_VERSION
            && envelope.kind == MessageKind::Event
            && envelope.source == self.config.app_id
            && envelope.destination == Some(self.config.desktop_id)
            && envelope.correlation_id == self.config.correlation_id
            && envelope.request_id.is_none()
            && envelope.payload.len() <= MAX_IPC_PAYLOAD_BYTES
    }

    fn write_desktop_event(
        &mut self,
        payload_type: &'static str,
        payload: &[u8],
    ) -> Result<(), SurfaceServerError> {
        self.ensure_usable()?;
        let sequence = self.next_desktop_sequence;
        let Some(next_sequence) = sequence.checked_add(1) else {
            return self.poison(SurfaceServerError::Contract(SurfaceError::InvalidEnvelope));
        };
        let envelope = IpcEnvelope {
            protocol_version: IPC_PROTOCOL_VERSION,
            source: self.config.desktop_id,
            destination: Some(self.config.app_id),
            kind: MessageKind::Event,
            correlation_id: self.config.correlation_id,
            request_id: None,
            ordering: OrderingMetadata {
                timestamp_micros: None,
                sequence: Some(sequence),
            },
            payload_type,
            payload,
        };
        if let Err(error) = write_frame(&mut self.stream, &envelope) {
            if self.channel.is_poisoned() {
                let _ = self.ensure_usable();
                return Err(SurfaceServerError::ChannelPoisoned);
            }
            return self.poison(SurfaceServerError::Transport(error));
        }
        // A small write can complete just before shutdown reaches the socket.
        // Recheck terminal state so the caller observes cancellation and the
        // lease is revoked before this worker relinquishes the server.
        self.ensure_usable()?;
        self.next_desktop_sequence = next_sequence;
        Ok(())
    }

    fn poison<T>(&mut self, error: SurfaceServerError) -> Result<T, SurfaceServerError> {
        self.channel.mark_poisoned();
        if self.lease.state() == SurfaceLeaseState::Active {
            let _ = self.lease.revoke();
        }
        let _ = self.channel.shutdown(&self.stream);
        Err(error)
    }
}

/// Per-child NIPC route configuration shared by the Desktop endpoint and app
/// client. The app and Desktop IDs identify the route; C1 Session and C3
/// process generation remain server-side and are never app-supplied credentials.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurfaceClientConfig {
    pub app_id: AppId,
    pub desktop_id: AppId,
    pub correlation_id: CorrelationId,
}

/// Minimal app-side NIPC surface client over a C3-created inherited stream.
/// `initialize` obtains the server-assigned surface route before any frame is
/// accepted. A transport/protocol failure after sending starts poisons the
/// client so the app cannot retry a partial frame on the same stream.
pub struct SurfaceClient<S> {
    stream: S,
    config: SurfaceClientConfig,
    ready: Option<SurfaceReady>,
    next_frame_id: u64,
    next_event_sequence: u64,
    last_input_sequence: u64,
    last_focus_generation: u64,
    input_context_supported: bool,
    poisoned: bool,
}

#[derive(Debug)]
pub enum SurfaceClientError {
    Contract(SurfaceError),
    Transport(FrameError),
    StreamClone(io::Error),
    ChannelPoisoned,
}

impl<S: Read + Write> SurfaceClient<S> {
    pub fn new(stream: S, config: SurfaceClientConfig) -> Self {
        Self {
            stream,
            config,
            ready: None,
            next_frame_id: 1,
            next_event_sequence: 1,
            last_input_sequence: 0,
            last_focus_generation: 0,
            input_context_supported: false,
            poisoned: false,
        }
    }

    /// Read the Desktop's one-time surface assignment. Repeating this call
    /// returns the same non-authoritative surface route.
    pub fn initialize(&mut self) -> Result<SurfaceReady, SurfaceClientError> {
        self.ensure_usable()?;
        if let Some(ready) = self.ready {
            return Ok(ready);
        }
        let Some(wire) = self.read_wire()? else {
            return self.poison_contract(SurfaceError::InvalidEnvelope);
        };
        let envelope = match IpcEnvelope::decode(&wire) {
            Ok(envelope) => envelope,
            Err(_) => return self.poison_contract(SurfaceError::InvalidEnvelope),
        };
        if !self.route_matches(&envelope, self.config.desktop_id, self.config.app_id)
            || envelope.payload_type != SURFACE_READY_PAYLOAD_TYPE
            || envelope.ordering.sequence != Some(1)
        {
            return self.poison_contract(SurfaceError::InvalidEnvelope);
        }
        let ready = match SurfaceReady::decode(envelope.payload) {
            Ok(ready) => ready,
            Err(error) => return self.poison_contract(error),
        };
        self.ready = Some(ready);
        Ok(ready)
    }

    /// Copy a full RGBA8 little-endian frame using bounded NIPC v1 chunks.
    pub fn present_frame(
        &mut self,
        width: u16,
        height: u16,
        pixels: &[u8],
    ) -> Result<u64, SurfaceClientError> {
        self.ensure_usable()?;
        let ready = self
            .ready
            .ok_or(SurfaceClientError::Contract(SurfaceError::SurfaceNotReady))?;
        if width > ready.max_width || height > ready.max_height {
            return Err(SurfaceClientError::Contract(SurfaceError::InvalidFrameSize));
        }
        let frame_id = self.next_frame_id;
        let begin = FrameBegin {
            surface_id: ready.surface_id,
            surface_generation: ready.surface_generation,
            frame_id,
            width,
            height,
        };
        let expected_bytes = begin.validate().map_err(SurfaceClientError::Contract)?;
        if pixels.len() != expected_bytes {
            return Err(SurfaceClientError::Contract(SurfaceError::InvalidFrameSize));
        }
        self.next_frame_id = frame_id.checked_add(1).ok_or(SurfaceClientError::Contract(
            SurfaceError::FrameSequenceNotIncreasing,
        ))?;
        let result = self.present_frame_inner(begin, pixels);
        if result.is_err() {
            self.poisoned = true;
        }
        result.map(|()| frame_id)
    }

    /// Receive focus-routed input from the Desktop. EOF means the channel was
    /// closed; stale generation, sequence, or route data poisons the client.
    pub fn receive_input_event(&mut self) -> Result<Option<SurfaceInputEvent>, SurfaceClientError> {
        self.ensure_usable()?;
        let ready = self
            .ready
            .ok_or(SurfaceClientError::Contract(SurfaceError::SurfaceNotReady))?;
        let Some(wire) = self.read_wire()? else {
            self.poisoned = true;
            return Ok(None);
        };
        let envelope = match IpcEnvelope::decode(&wire) {
            Ok(envelope) => envelope,
            Err(_) => return self.poison_contract(SurfaceError::InvalidEnvelope),
        };
        if !self.route_matches(&envelope, self.config.desktop_id, self.config.app_id)
            || envelope.payload_type != INPUT_EVENT_PAYLOAD_TYPE
        {
            return self.poison_contract(SurfaceError::InvalidEnvelope);
        }
        let event = match SurfaceInputEvent::decode(&envelope) {
            Ok(event) => event,
            Err(error) => return self.poison_contract(error),
        };
        if event.surface_id != ready.surface_id
            || event.surface_generation != ready.surface_generation
            || event.sequence <= self.last_input_sequence
            || event.focus_generation < self.last_focus_generation
        {
            return self.poison_contract(SurfaceError::StaleInputEvent);
        }
        self.last_input_sequence = event.sequence;
        self.last_focus_generation = event.focus_generation;
        Ok(Some(event))
    }

    /// Opt in before presenting or splitting the client. Call this only
    /// when the launch environment is known to support wheel negotiation;
    /// the default client exchange is unchanged for legacy environments.
    pub fn advertise_pointer_wheel_support(&mut self) -> Result<(), SurfaceClientError> {
        self.ensure_usable()?;
        if self.ready.is_none() || self.next_event_sequence != 1 {
            return Err(SurfaceClientError::Contract(
                SurfaceError::InvalidInputEvent,
            ));
        }
        self.write_app_event(WHEEL_SUPPORT_PAYLOAD_TYPE, &[])
    }

    /// Advertise only when the sealed release launch environment identifies
    /// a Desktop that understands the initial capability event.
    pub fn negotiate_launched_pointer_wheel(&mut self) -> Result<(), SurfaceClientError> {
        self.negotiate_pointer_wheel(std::env::var_os(POINTER_WHEEL_LAUNCH_ENV).as_deref())
    }

    /// Opt in to Desktop input carrying the evdev origin timestamp and last
    /// successful display commit. The launcher only sets this for a matching
    /// server; a missing capability remains a fail-closed app condition.
    pub fn negotiate_launched_input_context(&mut self) -> Result<bool, SurfaceClientError> {
        if std::env::var_os(INPUT_CONTEXT_LAUNCH_ENV).as_deref() != Some(std::ffi::OsStr::new("1"))
        {
            return Ok(false);
        }
        self.advertise_input_context_support()?;
        Ok(true)
    }

    pub fn advertise_input_context_support(&mut self) -> Result<(), SurfaceClientError> {
        self.ensure_usable()?;
        if self.ready.is_none()
            || self.next_frame_id != 1
            || self.next_event_sequence > 2
            || self.input_context_supported
        {
            return Err(SurfaceClientError::Contract(
                SurfaceError::InvalidInputEvent,
            ));
        }
        self.write_app_event(INPUT_CONTEXT_SUPPORT_PAYLOAD_TYPE, &[])?;
        self.input_context_supported = true;
        Ok(())
    }

    fn negotiate_pointer_wheel(
        &mut self,
        launch_hint: Option<&std::ffi::OsStr>,
    ) -> Result<(), SurfaceClientError> {
        if launch_hint == Some(std::ffi::OsStr::new("1")) {
            self.advertise_pointer_wheel_support()?;
        }
        Ok(())
    }

    pub fn into_inner(self) -> S {
        self.stream
    }

    fn present_frame_inner(
        &mut self,
        begin: FrameBegin,
        pixels: &[u8],
    ) -> Result<(), SurfaceClientError> {
        let begin_payload = begin
            .encode_payload()
            .map_err(SurfaceClientError::Contract)?;
        self.write_app_event(FRAME_BEGIN_PAYLOAD_TYPE, &begin_payload)?;
        let mut offset = 0usize;
        for chunk in pixels.chunks(MAX_FRAME_CHUNK_BYTES) {
            let frame_chunk = FrameChunk {
                surface_id: begin.surface_id,
                surface_generation: begin.surface_generation,
                frame_id: begin.frame_id,
                offset: u32::try_from(offset)
                    .map_err(|_| SurfaceClientError::Contract(SurfaceError::InvalidChunkOffset))?,
                pixels: chunk,
            };
            let payload = frame_chunk
                .encode_payload()
                .map_err(SurfaceClientError::Contract)?;
            self.write_app_event(FRAME_CHUNK_PAYLOAD_TYPE, &payload)?;
            offset = offset
                .checked_add(chunk.len())
                .ok_or(SurfaceClientError::Contract(SurfaceError::FrameTooLarge))?;
        }
        let commit_payload = FrameCommit {
            surface_id: begin.surface_id,
            surface_generation: begin.surface_generation,
            frame_id: begin.frame_id,
        }
        .encode_payload()
        .map_err(SurfaceClientError::Contract)?;
        self.write_app_event(FRAME_COMMIT_PAYLOAD_TYPE, &commit_payload)
    }

    fn write_app_event(
        &mut self,
        payload_type: &'static str,
        payload: &[u8],
    ) -> Result<(), SurfaceClientError> {
        let sequence = self.next_event_sequence;
        self.next_event_sequence = sequence
            .checked_add(1)
            .ok_or(SurfaceClientError::Contract(SurfaceError::InvalidPayload))?;
        let envelope = IpcEnvelope {
            protocol_version: IPC_PROTOCOL_VERSION,
            source: self.config.app_id,
            destination: Some(self.config.desktop_id),
            kind: MessageKind::Event,
            correlation_id: self.config.correlation_id,
            request_id: None,
            ordering: OrderingMetadata {
                timestamp_micros: None,
                sequence: Some(sequence),
            },
            payload_type,
            payload,
        };
        write_frame(&mut self.stream, &envelope)
            .map(|_| ())
            .map_err(|error| {
                self.poisoned = true;
                SurfaceClientError::Transport(error)
            })
    }

    fn read_wire(&mut self) -> Result<Option<Vec<u8>>, SurfaceClientError> {
        match read_frame(&mut self.stream) {
            Ok(frame) => Ok(frame),
            Err(error) => {
                self.poisoned = true;
                Err(SurfaceClientError::Transport(error))
            }
        }
    }

    fn route_matches(&self, envelope: &IpcEnvelope<'_>, source: AppId, destination: AppId) -> bool {
        envelope.protocol_version == IPC_PROTOCOL_VERSION
            && envelope.kind == MessageKind::Event
            && envelope.source == source
            && envelope.destination == Some(destination)
            && envelope.correlation_id == self.config.correlation_id
            && envelope.request_id.is_none()
            && envelope.payload.len() <= MAX_IPC_PAYLOAD_BYTES
    }

    fn ensure_usable(&self) -> Result<(), SurfaceClientError> {
        if self.poisoned {
            Err(SurfaceClientError::ChannelPoisoned)
        } else {
            Ok(())
        }
    }

    fn poison_contract<T>(&mut self, error: SurfaceError) -> Result<T, SurfaceClientError> {
        self.poisoned = true;
        Err(SurfaceClientError::Contract(error))
    }
}

/// App-side frame sender returned by [`SurfaceClient<UnixStream>::into_split`].
/// It shares the inherited full-duplex channel and terminal state with the
/// input reader; any terminal error shuts down both directions.
pub struct SurfaceFrameWriter {
    stream: UnixStream,
    config: SurfaceClientConfig,
    ready: SurfaceReady,
    next_frame_id: u64,
    next_event_sequence: u64,
    shared: Arc<SharedSurfaceChannel>,
}

impl SurfaceFrameWriter {
    /// Copy a complete bounded RGBA8 frame to Desktop.
    pub fn present_frame(
        &mut self,
        width: u16,
        height: u16,
        pixels: &[u8],
    ) -> Result<u64, SurfaceClientError> {
        self.ensure_usable()?;
        if width > self.ready.max_width || height > self.ready.max_height {
            return Err(SurfaceClientError::Contract(SurfaceError::InvalidFrameSize));
        }
        let frame_id = self.next_frame_id;
        let begin = FrameBegin {
            surface_id: self.ready.surface_id,
            surface_generation: self.ready.surface_generation,
            frame_id,
            width,
            height,
        };
        let expected_bytes = begin.validate().map_err(SurfaceClientError::Contract)?;
        if pixels.len() != expected_bytes {
            return Err(SurfaceClientError::Contract(SurfaceError::InvalidFrameSize));
        }
        self.next_frame_id = frame_id.checked_add(1).ok_or(SurfaceClientError::Contract(
            SurfaceError::FrameSequenceNotIncreasing,
        ))?;
        let result = self.present_frame_inner(begin, pixels);
        if result.is_err() {
            self.shared.poison();
        }
        result.map(|()| frame_id)
    }

    fn present_frame_inner(
        &mut self,
        begin: FrameBegin,
        pixels: &[u8],
    ) -> Result<(), SurfaceClientError> {
        let begin_payload = begin
            .encode_payload()
            .map_err(SurfaceClientError::Contract)?;
        self.write_app_event(FRAME_BEGIN_PAYLOAD_TYPE, &begin_payload)?;
        let mut offset = 0usize;
        for chunk in pixels.chunks(MAX_FRAME_CHUNK_BYTES) {
            let frame_chunk = FrameChunk {
                surface_id: begin.surface_id,
                surface_generation: begin.surface_generation,
                frame_id: begin.frame_id,
                offset: u32::try_from(offset)
                    .map_err(|_| SurfaceClientError::Contract(SurfaceError::InvalidChunkOffset))?,
                pixels: chunk,
            };
            let payload = frame_chunk
                .encode_payload()
                .map_err(SurfaceClientError::Contract)?;
            self.write_app_event(FRAME_CHUNK_PAYLOAD_TYPE, &payload)?;
            offset = offset
                .checked_add(chunk.len())
                .ok_or(SurfaceClientError::Contract(SurfaceError::FrameTooLarge))?;
        }
        let commit_payload = FrameCommit {
            surface_id: begin.surface_id,
            surface_generation: begin.surface_generation,
            frame_id: begin.frame_id,
        }
        .encode_payload()
        .map_err(SurfaceClientError::Contract)?;
        self.write_app_event(FRAME_COMMIT_PAYLOAD_TYPE, &commit_payload)
    }

    fn write_app_event(
        &mut self,
        payload_type: &'static str,
        payload: &[u8],
    ) -> Result<(), SurfaceClientError> {
        let sequence = self.next_event_sequence;
        self.next_event_sequence = sequence
            .checked_add(1)
            .ok_or(SurfaceClientError::Contract(SurfaceError::InvalidPayload))?;
        let envelope = IpcEnvelope {
            protocol_version: IPC_PROTOCOL_VERSION,
            source: self.config.app_id,
            destination: Some(self.config.desktop_id),
            kind: MessageKind::Event,
            correlation_id: self.config.correlation_id,
            request_id: None,
            ordering: OrderingMetadata {
                timestamp_micros: None,
                sequence: Some(sequence),
            },
            payload_type,
            payload,
        };
        write_frame(&mut self.stream, &envelope)
            .map(|_| ())
            .map_err(SurfaceClientError::Transport)
    }

    fn ensure_usable(&self) -> Result<(), SurfaceClientError> {
        if self.shared.is_poisoned() {
            Err(SurfaceClientError::ChannelPoisoned)
        } else {
            Ok(())
        }
    }
}

/// Dedicated blocking input reader returned by
/// [`SurfaceClient<UnixStream>::into_split`]. Run it on a reader task and
/// forward received events to the app's normal event loop.
pub struct SurfaceInputReceiver {
    stream: UnixStream,
    config: SurfaceClientConfig,
    ready: SurfaceReady,
    last_input_sequence: u64,
    last_focus_generation: u64,
    input_context_supported: bool,
    shared: Arc<SharedSurfaceChannel>,
}

impl SurfaceInputReceiver {
    /// Block until the next Desktop input event, EOF, or a transport/protocol
    /// error. A separate event loop can keep checking Session state while this
    /// receiver runs on its own task. A terminal error poisons and shuts down the
    /// same channel used by the frame writer.
    pub fn receive_input_event(&mut self) -> Result<Option<SurfaceInputEvent>, SurfaceClientError> {
        if self.shared.is_poisoned() {
            return Err(SurfaceClientError::ChannelPoisoned);
        }
        let Some(wire) = (match read_frame(&mut self.stream) {
            Ok(frame) => frame,
            Err(error) => {
                self.shared.poison();
                return Err(SurfaceClientError::Transport(error));
            }
        }) else {
            self.shared.poison();
            return Ok(None);
        };
        let envelope = match IpcEnvelope::decode(&wire) {
            Ok(envelope) => envelope,
            Err(_) => return self.poison_contract(SurfaceError::InvalidEnvelope),
        };
        if !route_matches(&envelope, self.config.desktop_id, self.config.app_id)
            || envelope.payload_type != INPUT_EVENT_PAYLOAD_TYPE
            || envelope.correlation_id != self.config.correlation_id
        {
            return self.poison_contract(SurfaceError::InvalidEnvelope);
        }
        let event = match SurfaceInputEvent::decode(&envelope) {
            Ok(event) => event,
            Err(error) => return self.poison_contract(error),
        };
        if event.surface_id != self.ready.surface_id
            || event.surface_generation != self.ready.surface_generation
            || event.sequence <= self.last_input_sequence
            || event.focus_generation < self.last_focus_generation
        {
            return self.poison_contract(SurfaceError::StaleInputEvent);
        }
        self.last_input_sequence = event.sequence;
        self.last_focus_generation = event.focus_generation;
        Ok(Some(event))
    }

    /// Receive a context-aware event after `advertise_input_context_support`.
    /// Missing timestamps are retained as `None`; callers making a visible
    /// confirmation decision must reject them.
    pub fn receive_input_context(
        &mut self,
    ) -> Result<Option<SurfaceInputContext>, SurfaceClientError> {
        if self.shared.is_poisoned() {
            return Err(SurfaceClientError::ChannelPoisoned);
        }
        if !self.input_context_supported {
            return self.poison_contract(SurfaceError::InvalidInputEvent);
        }
        let Some(wire) = (match read_frame(&mut self.stream) {
            Ok(frame) => frame,
            Err(error) => {
                self.shared.poison();
                return Err(SurfaceClientError::Transport(error));
            }
        }) else {
            self.shared.poison();
            return Ok(None);
        };
        let envelope = match IpcEnvelope::decode(&wire) {
            Ok(envelope) => envelope,
            Err(_) => return self.poison_contract(SurfaceError::InvalidEnvelope),
        };
        if !route_matches(&envelope, self.config.desktop_id, self.config.app_id)
            || envelope.payload_type != INPUT_CONTEXT_EVENT_PAYLOAD_TYPE
            || envelope.correlation_id != self.config.correlation_id
        {
            return self.poison_contract(SurfaceError::InvalidEnvelope);
        }
        let context = match SurfaceInputContext::decode(&envelope) {
            Ok(context) => context,
            Err(error) => return self.poison_contract(error),
        };
        let event = context.event;
        if event.surface_id != self.ready.surface_id
            || event.surface_generation != self.ready.surface_generation
            || event.sequence <= self.last_input_sequence
            || event.focus_generation < self.last_focus_generation
        {
            return self.poison_contract(SurfaceError::StaleInputEvent);
        }
        self.last_input_sequence = event.sequence;
        self.last_focus_generation = event.focus_generation;
        Ok(Some(context))
    }

    fn poison_contract<T>(&mut self, error: SurfaceError) -> Result<T, SurfaceClientError> {
        self.shared.poison();
        Err(SurfaceClientError::Contract(error))
    }
}

struct SharedSurfaceChannel {
    poisoned: AtomicBool,
    shutdown_stream: UnixStream,
}

impl SharedSurfaceChannel {
    fn is_poisoned(&self) -> bool {
        self.poisoned.load(AtomicOrdering::Acquire)
    }

    fn poison(&self) {
        self.poisoned.store(true, AtomicOrdering::Release);
        let _ = self.shutdown_stream.shutdown(Shutdown::Both);
    }

    fn cancel(&self) -> io::Result<()> {
        self.poisoned.store(true, AtomicOrdering::Release);
        self.shutdown_stream.shutdown(Shutdown::Both)
    }
}

/// Shutdown handle for an app's split surface stream. Calling `cancel` marks
/// the shared channel terminal, wakes a blocked [`SurfaceInputReceiver`], and
/// closes both directions; Desktop must independently close its endpoint when
/// the bound Session or child lease is revoked.
pub struct SurfaceInputCancel {
    shared: Arc<SharedSurfaceChannel>,
}

impl SurfaceInputCancel {
    pub fn cancel(&self) -> io::Result<()> {
        self.shared.cancel()
    }
}

impl SurfaceClient<UnixStream> {
    /// Bootstrap on the exclusive stream inherited from C3. The launch owner
    /// supplies the stream and the app supplies its own fixed package identity.
    /// The first Desktop event provides routing metadata, not authentication.
    pub fn from_inherited_stream(
        mut stream: UnixStream,
        app_identifier: &[u8],
    ) -> Result<(Self, SurfaceReady), SurfaceClientError> {
        let app_id = AppId::from_identifier(app_identifier);
        let wire = read_frame(&mut stream)
            .map_err(SurfaceClientError::Transport)?
            .ok_or(SurfaceClientError::Contract(SurfaceError::InvalidEnvelope))?;
        let envelope = IpcEnvelope::decode(&wire)
            .map_err(|_| SurfaceClientError::Contract(SurfaceError::InvalidEnvelope))?;
        if !route_matches(&envelope, DESKTOP_SURFACE_APP_ID, app_id)
            || envelope.payload_type != SURFACE_READY_PAYLOAD_TYPE
            || envelope.ordering.sequence != Some(1)
        {
            return Err(SurfaceClientError::Contract(SurfaceError::InvalidEnvelope));
        }
        let ready = SurfaceReady::decode(envelope.payload).map_err(SurfaceClientError::Contract)?;
        if envelope.correlation_id != ready.correlation_id() {
            return Err(SurfaceClientError::Contract(SurfaceError::InvalidEnvelope));
        }
        let mut client = Self::new(
            stream,
            SurfaceClientConfig {
                app_id,
                desktop_id: DESKTOP_SURFACE_APP_ID,
                correlation_id: envelope.correlation_id,
            },
        );
        client.ready = Some(ready);
        Ok((client, ready))
    }

    /// Split the initialized inherited channel into a frame writer, a
    /// blocking input reader, and a cancellation handle. The input reader can
    /// live on a dedicated task so the app's main loop can revalidate Session
    /// state on its existing timer cadence. Cancelling shuts down the complete
    /// shared channel.
    pub fn into_split(
        self,
    ) -> Result<(SurfaceFrameWriter, SurfaceInputReceiver, SurfaceInputCancel), SurfaceClientError>
    {
        self.ensure_usable()?;
        let ready = self
            .ready
            .ok_or(SurfaceClientError::Contract(SurfaceError::SurfaceNotReady))?;
        let input_stream = self
            .stream
            .try_clone()
            .map_err(SurfaceClientError::StreamClone)?;
        let shutdown_stream = self
            .stream
            .try_clone()
            .map_err(SurfaceClientError::StreamClone)?;
        let shared = Arc::new(SharedSurfaceChannel {
            poisoned: AtomicBool::new(self.poisoned),
            shutdown_stream,
        });
        Ok((
            SurfaceFrameWriter {
                stream: self.stream,
                config: self.config,
                ready,
                next_frame_id: self.next_frame_id,
                next_event_sequence: self.next_event_sequence,
                shared: Arc::clone(&shared),
            },
            SurfaceInputReceiver {
                stream: input_stream,
                config: self.config,
                ready,
                last_input_sequence: self.last_input_sequence,
                last_focus_generation: self.last_focus_generation,
                input_context_supported: self.input_context_supported,
                shared: Arc::clone(&shared),
            },
            SurfaceInputCancel { shared },
        ))
    }
}

fn route_matches(envelope: &IpcEnvelope<'_>, source: AppId, destination: AppId) -> bool {
    envelope.protocol_version == IPC_PROTOCOL_VERSION
        && envelope.kind == MessageKind::Event
        && envelope.source == source
        && envelope.destination == Some(destination)
        && envelope.request_id.is_none()
        && envelope.payload.len() <= MAX_IPC_PAYLOAD_BYTES
}

fn validate_event_envelope(envelope: &IpcEnvelope<'_>) -> Result<(), SurfaceError> {
    if envelope.protocol_version != IPC_PROTOCOL_VERSION
        || envelope.kind != MessageKind::Event
        || envelope.request_id.is_some()
        || envelope.payload.len() > MAX_IPC_PAYLOAD_BYTES
    {
        return Err(SurfaceError::InvalidEnvelope);
    }
    Ok(())
}

fn validate_chunk_bytes(length: usize) -> Result<(), SurfaceError> {
    if length == 0 || length > MAX_FRAME_CHUNK_BYTES {
        return Err(SurfaceError::InvalidChunkLength);
    }
    Ok(())
}

fn push_u16(buffer: &mut Vec<u8>, value: u16) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(buffer: &mut Vec<u8>, value: u32) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(buffer: &mut Vec<u8>, value: u64) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

fn read_u16(buffer: &[u8], offset: usize) -> Result<u16, SurfaceError> {
    let bytes = buffer
        .get(offset..offset + 2)
        .ok_or(SurfaceError::InvalidPayload)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(buffer: &[u8], offset: usize) -> Result<u32, SurfaceError> {
    let bytes = buffer
        .get(offset..offset + 4)
        .ok_or(SurfaceError::InvalidPayload)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u64(buffer: &[u8], offset: usize) -> Result<u64, SurfaceError> {
    let bytes = buffer
        .get(offset..offset + 8)
        .ok_or(SurfaceError::InvalidPayload)?;
    Ok(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

fn read_bool(buffer: &[u8], offset: usize) -> Result<bool, SurfaceError> {
    match *buffer.get(offset).ok_or(SurfaceError::InvalidPayload)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(SurfaceError::InvalidPayload),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc};
    use std::thread;
    use std::time::{Duration, Instant};

    use nagi_nipc_v1_stream::{read_frame, write_frame};
    use nagi_sdk::{
        app_contract::{CorrelationId, IpcEnvelope, OrderingMetadata},
        AppId,
    };

    use super::*;

    fn owner() -> SurfaceOwnerBinding {
        SurfaceOwnerBinding::new("session_epoch.41_surface_test", 41, 9, 3, 5).unwrap()
    }

    #[test]
    fn owner_binding_keeps_the_exact_c1_session_id_and_redacts_debug() {
        let c1_session_id = "session_epoch.17_issued_session";
        let binding = SurfaceOwnerBinding::new(c1_session_id, 41, 9, 3, 5).unwrap();
        assert_eq!(binding.session_id(), c1_session_id);
        assert!(!format!("{binding:?}").contains(c1_session_id));

        let foreign_session =
            SurfaceOwnerBinding::new("session_epoch.17_other_session", 41, 9, 3, 5).unwrap();
        let lease = SurfaceLease::new(binding, MAX_SURFACE_WIDTH, MAX_SURFACE_HEIGHT).unwrap();
        assert_eq!(
            lease.ensure_owner(&foreign_session),
            Err(SurfaceError::UnauthorizedOwner)
        );
    }

    #[test]
    fn desktop_server_matches_the_complete_owner_binding() {
        let (stream, _peer) = UnixStream::pair().unwrap();
        let binding = owner();
        let server =
            SurfaceServer::new(stream, binding.clone(), route_config(), assignment()).unwrap();
        assert!(server.matches_owner_binding(&binding));

        for foreign in [
            SurfaceOwnerBinding::new("other-session", 41, 9, 3, 5).unwrap(),
            SurfaceOwnerBinding::new("session_epoch.41_surface_test", 42, 9, 3, 5).unwrap(),
            SurfaceOwnerBinding::new("session_epoch.41_surface_test", 41, 10, 3, 5).unwrap(),
            SurfaceOwnerBinding::new("session_epoch.41_surface_test", 41, 9, 4, 5).unwrap(),
            SurfaceOwnerBinding::new("session_epoch.41_surface_test", 41, 9, 3, 6).unwrap(),
        ] {
            assert!(!server.matches_owner_binding(&foreign));
        }
    }

    #[test]
    fn owner_binding_rejects_empty_or_overlong_c1_session_ids() {
        assert_eq!(
            SurfaceOwnerBinding::new("", 41, 9, 3, 5),
            Err(SurfaceError::InvalidOwnerBinding)
        );
        assert_eq!(
            SurfaceOwnerBinding::new(&"s".repeat(MAX_C1_SESSION_ID_BYTES + 1), 41, 9, 3, 5),
            Err(SurfaceError::InvalidOwnerBinding)
        );
    }

    #[test]
    fn public_surface_contracts_stay_device_neutral_and_accept_generic_input() {
        let small_ready = assignment();
        let full_ready = SurfaceReady {
            max_width: MAX_SURFACE_WIDTH,
            max_height: MAX_SURFACE_HEIGHT,
            ..small_ready
        };
        let small_ready_payload = small_ready.encode_payload().unwrap();
        let full_ready_payload = full_ready.encode_payload().unwrap();
        assert_eq!(small_ready_payload.len(), SURFACE_READY_BYTES);
        assert_eq!(full_ready_payload.len(), SURFACE_READY_BYTES);
        assert_eq!(&small_ready_payload[..16], &full_ready_payload[..16]);
        assert_ne!(small_ready_payload, full_ready_payload);
        assert_eq!(SurfaceReady::decode(&small_ready_payload), Ok(small_ready));
        assert_eq!(SurfaceReady::decode(&full_ready_payload), Ok(full_ready));

        let small_frame = begin(1, 32, 24);
        let full_frame = begin(1, MAX_SURFACE_WIDTH, MAX_SURFACE_HEIGHT);
        let small_frame_payload = small_frame.encode_payload().unwrap();
        let full_frame_payload = full_frame.encode_payload().unwrap();
        assert_eq!(small_frame_payload.len(), FRAME_BEGIN_BYTES);
        assert_eq!(full_frame_payload.len(), FRAME_BEGIN_BYTES);
        assert_eq!(&small_frame_payload[..24], &full_frame_payload[..24]);
        assert_eq!(FrameBegin::decode(&small_frame_payload), Ok(small_frame));
        assert_eq!(FrameBegin::decode(&full_frame_payload), Ok(full_frame));

        for (kind, tag) in [
            (
                SurfaceInputKind::Key {
                    code: 30,
                    pressed: true,
                },
                1,
            ),
            (SurfaceInputKind::PointerMotion { x: 7, y: 8 }, 2),
            (
                SurfaceInputKind::PointerButton {
                    button: 1,
                    pressed: false,
                    x: 7,
                    y: 8,
                },
                3,
            ),
            (
                SurfaceInputKind::PointerWheel {
                    x: 7,
                    y: 8,
                    horizontal: 0,
                    vertical: 120,
                },
                4,
            ),
        ] {
            let event = SurfaceInputEvent {
                surface_id: 3,
                surface_generation: 5,
                focus_generation: 1,
                sequence: 9,
                kind,
            };
            let payload = event.encode_payload().unwrap();
            assert_eq!(payload[32], tag);
            assert_eq!(
                SurfaceInputEvent::decode(&event_envelope(INPUT_EVENT_PAYLOAD_TYPE, &payload)),
                Ok(event)
            );
        }
    }

    fn route_config() -> SurfaceClientConfig {
        SurfaceClientConfig {
            app_id: AppId::from_identifier(b"org.nagi.notes"),
            desktop_id: AppId::from_identifier(b"org.nagi.desktop"),
            correlation_id: CorrelationId([4; 16]),
        }
    }

    fn assignment() -> SurfaceReady {
        SurfaceReady {
            surface_id: 3,
            surface_generation: 5,
            max_width: 32,
            max_height: 24,
        }
    }

    fn event_envelope<'a>(payload_type: &'a str, payload: &'a [u8]) -> IpcEnvelope<'a> {
        IpcEnvelope {
            protocol_version: IPC_PROTOCOL_VERSION,
            source: AppId::from_identifier(b"org.nagi.notes"),
            destination: None,
            kind: MessageKind::Event,
            correlation_id: CorrelationId([0; 16]),
            request_id: None,
            ordering: nagi_sdk::app_contract::OrderingMetadata {
                timestamp_micros: None,
                sequence: Some(1),
            },
            payload_type,
            payload,
        }
    }

    fn routed_event<'a>(
        source: AppId,
        destination: AppId,
        payload_type: &'a str,
        payload: &'a [u8],
        sequence: u64,
    ) -> IpcEnvelope<'a> {
        IpcEnvelope {
            protocol_version: IPC_PROTOCOL_VERSION,
            source,
            destination: Some(destination),
            kind: MessageKind::Event,
            correlation_id: CorrelationId([4; 16]),
            request_id: None,
            ordering: OrderingMetadata {
                timestamp_micros: None,
                sequence: Some(sequence),
            },
            payload_type,
            payload,
        }
    }

    fn append_envelope(wire: &mut Vec<u8>, envelope: &IpcEnvelope<'_>) {
        write_frame(wire, envelope).unwrap();
    }

    fn begin(frame_id: u64, width: u16, height: u16) -> FrameBegin {
        FrameBegin {
            surface_id: 3,
            surface_generation: 5,
            frame_id,
            width,
            height,
        }
    }

    #[test]
    fn typed_nipc_frame_messages_are_bounded_and_decoded() {
        let encoded = begin(1, 2, 2).encode_payload().unwrap();
        let envelope = event_envelope(FRAME_BEGIN_PAYLOAD_TYPE, &encoded);
        assert_eq!(
            decode_frame_message(&envelope),
            Ok(SurfaceFrameMessage::Begin(begin(1, 2, 2)))
        );

        let chunk = FrameChunk {
            surface_id: 3,
            surface_generation: 5,
            frame_id: 1,
            offset: 0,
            pixels: &[0x11; MAX_FRAME_CHUNK_BYTES + 1],
        };
        assert_eq!(
            chunk.encode_payload(),
            Err(SurfaceError::InvalidChunkLength)
        );

        let oversized = FrameBegin {
            width: MAX_SURFACE_WIDTH,
            height: MAX_SURFACE_HEIGHT + 1,
            ..begin(2, 1, 1)
        };
        assert_eq!(
            oversized.encode_payload(),
            Err(SurfaceError::InvalidFrameSize)
        );
    }

    #[test]
    fn desktop_server_and_app_client_exchange_a_committed_frame_on_the_child_stream() {
        let (desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let config = route_config();
        let ready = assignment();
        let mut server = SurfaceServer::new(desktop_stream, owner(), config, ready).unwrap();
        let mut client = SurfaceClient::new(app_stream, config);

        assert_eq!(server.initialize().unwrap(), ready);
        assert_eq!(server.initialize().unwrap(), ready);
        assert_eq!(client.initialize().unwrap(), ready);
        client.present_frame(2, 2, &[0x5a; 16]).unwrap();

        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(true));
        let frame = server.presented_frame().unwrap();
        assert_eq!((frame.frame_id, frame.width, frame.height), (1, 2, 2));
        assert_eq!(frame.pixels, [0x5a; 16]);
    }

    #[test]
    fn bounded_receive_commits_a_complete_frame_and_restores_socket_timeout() {
        let (desktop, app) = UnixStream::pair().unwrap();
        let previous = Some(Duration::from_secs(1));
        desktop.set_read_timeout(previous).unwrap();
        let observer = desktop.try_clone().unwrap();
        let config = route_config();
        let mut server = SurfaceServer::new(desktop, owner(), config, assignment()).unwrap();
        let mut client = SurfaceClient::new(app, config);
        server.initialize().unwrap();
        client.initialize().unwrap();
        client.present_frame(2, 2, &[0x5a; 16]).unwrap();

        let deadline = Instant::now() + Duration::from_secs(1);
        for expected in [false, false, true] {
            assert_eq!(
                server.receive_frame_until(deadline, || true).unwrap(),
                Some(expected)
            );
        }
        assert_eq!(server.presented_frame().unwrap().pixels, [0x5a; 16]);
        assert_eq!(observer.read_timeout().unwrap(), previous);
    }

    #[test]
    fn bounded_receive_closes_a_partial_event_at_the_deadline_or_loss_of_owner() {
        for cancel in [false, true] {
            let (desktop, mut app) = UnixStream::pair().unwrap();
            app.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            let config = route_config();
            let mut server = SurfaceServer::new(desktop, owner(), config, assignment()).unwrap();
            server.initialize().unwrap();
            read_frame(&mut app).unwrap().unwrap();
            app.write_all(b"N").unwrap();

            let budget = if cancel {
                Duration::from_secs(2)
            } else {
                Duration::from_millis(70)
            };
            let deadline = Instant::now() + budget;
            let mut calls = 0;
            let error = server
                .receive_frame_until(deadline, || {
                    calls += 1;
                    !cancel || calls == 1
                })
                .unwrap_err();
            let SurfaceServerError::Transport(FrameError::Io(error)) = error else {
                panic!("unexpected error: {error:?}");
            };
            if cancel {
                assert_eq!(error.kind(), io::ErrorKind::Other);
            } else {
                assert_eq!(error.kind(), io::ErrorKind::TimedOut);
                assert!(calls >= 2);
            }
            assert!(server.presented_frame().is_none());
            assert_eq!(app.read(&mut [0_u8; 1]).unwrap(), 0);
            server.revoke().unwrap();
            assert_eq!(server.state(), SurfaceLeaseState::RevokedAwaitingExactReap);
            server.confirm_exact_reap(&owner()).unwrap();
            assert_eq!(server.state(), SurfaceLeaseState::Retired);
        }
    }

    #[test]
    fn wheel_launch_hint_leaves_legacy_surface_frame_exchange_unchanged() {
        for value in [
            None,
            Some(std::ffi::OsStr::new("0")),
            Some(std::ffi::OsStr::new("01")),
        ] {
            let (desktop_stream, app_stream) = UnixStream::pair().unwrap();
            let config = route_config();
            let mut server =
                SurfaceServer::new(desktop_stream, owner(), config, assignment()).unwrap();
            let mut client = SurfaceClient::new(app_stream, config);
            server.initialize().unwrap();
            client.initialize().unwrap();
            client.negotiate_pointer_wheel(value).unwrap();
            client.present_frame(2, 2, &[0; 16]).unwrap();
            for expected in [false, false, true] {
                assert_eq!(server.receive_frame().unwrap(), Some(expected));
            }
        }
    }

    #[test]
    fn surface_wheel_opt_in_is_read_before_the_first_frame() {
        let (desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let config = route_config();
        let mut server = SurfaceServer::new(desktop_stream, owner(), config, assignment()).unwrap();
        let mut client = SurfaceClient::new(app_stream, config);
        server.initialize().unwrap();
        client.initialize().unwrap();
        server.focus(1).unwrap();
        let wheel = SurfaceInputKind::PointerWheel {
            x: 0,
            y: 0,
            horizontal: 0,
            vertical: 120,
        };
        assert!(!server
            .dispatch_input(InputSecurityMode::Ordinary, wheel)
            .unwrap());
        client
            .negotiate_pointer_wheel(Some(std::ffi::OsStr::new("1")))
            .unwrap();
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert!(client.advertise_pointer_wheel_support().is_err());
        client.present_frame(2, 2, &[0; 16]).unwrap();
        for expected in [false, false, true] {
            assert_eq!(server.receive_frame().unwrap(), Some(expected));
        }
        assert!(server
            .dispatch_input(InputSecurityMode::Ordinary, wheel)
            .unwrap());
        assert_eq!(client.receive_input_event().unwrap().unwrap().kind, wheel);
    }

    #[test]
    fn input_context_is_bound_to_focus_event_and_last_committed_display_frame() {
        let (desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let config = route_config();
        let ready = assignment();
        let mut server = SurfaceServer::new(desktop_stream, owner(), config, ready).unwrap();
        let mut client = SurfaceClient::new(app_stream, config);
        server.initialize().unwrap();
        server.focus(7).unwrap();
        client.initialize().unwrap();
        client.advertise_input_context_support().unwrap();
        let (mut writer, mut input, _cancel) = client.into_split().unwrap();

        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(writer.present_frame(2, 2, &[0x5a; 16]).unwrap(), 1);
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(true));
        assert!(server
            .dispatch_input_with_context(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: 28,
                    pressed: true,
                },
                Some(900),
                Some((1, Some(800))),
            )
            .unwrap());

        let context = input.receive_input_context().unwrap().unwrap();
        assert_eq!(context.event.focus_generation, 7);
        assert_eq!(context.input_monotonic_ns, Some(900));
        assert_eq!(context.displayed_frame_id, Some(1));
        assert_eq!(context.displayed_monotonic_ns, Some(800));

        assert!(server
            .dispatch_input_with_context(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: 28,
                    pressed: true,
                },
                None,
                Some((2, None)),
            )
            .unwrap());
        let context = input.receive_input_context().unwrap().unwrap();
        assert_eq!(context.input_monotonic_ns, None);
        assert_eq!(context.displayed_frame_id, None);
        assert_eq!(context.displayed_monotonic_ns, None);
    }

    #[test]
    fn input_before_context_capability_is_consumed_is_dropped() {
        let (desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let config = route_config();
        let ready = assignment();
        let mut server = SurfaceServer::new(desktop_stream, owner(), config, ready).unwrap();
        let mut client = SurfaceClient::new(app_stream, config);
        server.initialize().unwrap();
        server.focus(7).unwrap();
        client.initialize().unwrap();
        client.advertise_input_context_support().unwrap();
        let (mut writer, mut input, _cancel) = client.into_split().unwrap();

        // Model the desktop input queue becoming ready before its surface
        // worker has consumed the opt-in already written by the app.
        assert!(!server
            .dispatch_input_with_context(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: 28,
                    pressed: true,
                },
                Some(900),
                None,
            )
            .unwrap());

        assert_eq!(server.receive_frame().unwrap(), Some(false));
        writer.present_frame(2, 2, &[0x5a; 16]).unwrap();
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(true));

        assert!(server
            .dispatch_input_with_context(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: 28,
                    pressed: true,
                },
                Some(901),
                Some((1, Some(800))),
            )
            .unwrap());
        let context = input.receive_input_context().unwrap().unwrap();
        assert_eq!(context.event.sequence, 1);
        assert_eq!(context.input_monotonic_ns, Some(901));
    }

    #[test]
    fn first_legacy_frame_enables_legacy_input_after_startup() {
        let (desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let config = route_config();
        let ready = assignment();
        let mut server = SurfaceServer::new(desktop_stream, owner(), config, ready).unwrap();
        let mut client = SurfaceClient::new(app_stream, config);
        server.initialize().unwrap();
        server.focus(7).unwrap();
        client.initialize().unwrap();
        let (mut writer, mut input, _cancel) = client.into_split().unwrap();

        // Do not send legacy input until the first frame proves this client
        // did not opt into input-context messages.
        assert!(!server
            .dispatch_input_with_context(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: 28,
                    pressed: true,
                },
                Some(900),
                None,
            )
            .unwrap());

        writer.present_frame(2, 2, &[0x5a; 16]).unwrap();
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(true));

        assert!(server
            .dispatch_input_with_context(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: 28,
                    pressed: true,
                },
                Some(901),
                Some((1, Some(800))),
            )
            .unwrap());
        assert_eq!(
            input.receive_input_event().unwrap(),
            Some(SurfaceInputEvent {
                surface_id: 3,
                surface_generation: 5,
                focus_generation: 7,
                sequence: 1,
                kind: SurfaceInputKind::Key {
                    code: 28,
                    pressed: true,
                },
            })
        );
    }

    #[test]
    fn input_context_rejects_a_partial_display_clock_pair() {
        let context = SurfaceInputContext {
            event: SurfaceInputEvent {
                surface_id: 3,
                surface_generation: 5,
                focus_generation: 7,
                sequence: 1,
                kind: SurfaceInputKind::Key {
                    code: 28,
                    pressed: true,
                },
            },
            input_monotonic_ns: Some(900),
            displayed_frame_id: Some(1),
            displayed_monotonic_ns: None,
        };
        assert_eq!(
            context.encode_payload(),
            Err(SurfaceError::InvalidInputEvent)
        );
    }

    #[test]
    fn wheel_advertisement_transport_failure_makes_the_channel_unusable() {
        let (desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let config = route_config();
        let mut server = SurfaceServer::new(desktop_stream, owner(), config, assignment()).unwrap();
        let mut client = SurfaceClient::new(app_stream, config);
        server.initialize().unwrap();
        client.initialize().unwrap();
        drop(server);

        assert!(matches!(
            client.advertise_pointer_wheel_support(),
            Err(SurfaceClientError::Transport(_))
        ));
        assert!(matches!(
            client.present_frame(1, 1, &[0; 4]),
            Err(SurfaceClientError::ChannelPoisoned)
        ));
    }

    #[test]
    fn inherited_stream_rejects_wrong_destination_correlation_or_initial_sequence() {
        let config = route_config();
        let ready = assignment();
        let payload = ready.encode_payload().unwrap();
        let mut valid = routed_event(
            DESKTOP_SURFACE_APP_ID,
            config.app_id,
            SURFACE_READY_PAYLOAD_TYPE,
            &payload,
            1,
        );
        valid.correlation_id = ready.correlation_id();

        for event in [
            IpcEnvelope {
                destination: Some(AppId::from_identifier(b"org.nagi.files")),
                ..valid
            },
            IpcEnvelope {
                correlation_id: CorrelationId([0; 16]),
                ..valid
            },
            IpcEnvelope {
                ordering: OrderingMetadata {
                    sequence: Some(2),
                    ..valid.ordering
                },
                ..valid
            },
        ] {
            let (mut desktop, app) = UnixStream::pair().unwrap();
            write_frame(&mut desktop, &event).unwrap();
            assert!(matches!(
                SurfaceClient::from_inherited_stream(app, b"org.nagi.notes"),
                Err(SurfaceClientError::Contract(SurfaceError::InvalidEnvelope))
            ));
        }
    }

    #[test]
    fn desktop_server_routes_only_focused_ordinary_input_and_closes_on_revoke() {
        let (desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let config = route_config();
        let ready = assignment();
        let owner = owner();
        let mut server = SurfaceServer::new(desktop_stream, owner.clone(), config, ready).unwrap();
        let mut client = SurfaceClient::new(app_stream, config);

        server.initialize().unwrap();
        client.initialize().unwrap();
        server.focus(1).unwrap();
        assert!(!server
            .dispatch_input(
                InputSecurityMode::Secure,
                SurfaceInputKind::Key {
                    code: 30,
                    pressed: true
                }
            )
            .unwrap());
        assert!(server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::PointerMotion { x: 4, y: 7 }
            )
            .unwrap());
        assert_eq!(
            client.receive_input_event().unwrap().unwrap().kind,
            SurfaceInputKind::PointerMotion { x: 4, y: 7 }
        );
        server.blur(2).unwrap();
        assert!(!server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: 30,
                    pressed: true
                }
            )
            .unwrap());
        server.focus(3).unwrap();
        assert!(server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: 30,
                    pressed: true
                }
            )
            .unwrap());
        assert_eq!(
            client.receive_input_event().unwrap().unwrap().kind,
            SurfaceInputKind::Key {
                code: 30,
                pressed: true
            }
        );

        server.revoke().unwrap();
        assert_eq!(server.state(), SurfaceLeaseState::RevokedAwaitingExactReap);
        assert_eq!(client.receive_input_event().unwrap(), None);
        server.confirm_exact_reap(&owner).unwrap();
        assert_eq!(server.state(), SurfaceLeaseState::Retired);
    }

    #[test]
    fn owner_cancel_interrupts_blocking_frame_read_before_exact_reap() {
        let (desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let config = route_config();
        let ready = assignment();
        let owner = owner();
        let mut server = SurfaceServer::new(desktop_stream, owner.clone(), config, ready).unwrap();
        let mut client = SurfaceClient::new(app_stream, config);

        server.initialize().unwrap();
        client.initialize().unwrap();
        client.present_frame(1, 1, &[0x5a; 4]).unwrap();
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(true));
        assert_eq!(server.presented_frame().unwrap().pixels, [0x5a; 4]);
        let cancel = server.io_cancel_handle().unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            started_tx.send(()).unwrap();
            let result = server.receive_frame();
            result_tx.send((server, result)).unwrap();
        });

        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(matches!(
            result_rx.recv_timeout(Duration::from_millis(40)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        cancel.cancel_pending_io().unwrap();
        let (mut server, result) = result_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        worker.join().unwrap();

        assert!(matches!(result, Err(SurfaceServerError::ChannelPoisoned)));
        assert_eq!(server.state(), SurfaceLeaseState::RevokedAwaitingExactReap);
        assert!(server.presented_frame().is_none());
        // The cancel handle only interrupts I/O. The owner still performs the
        // explicit revoke before exact-reap retirement.
        server.revoke().unwrap();
        server.confirm_exact_reap(&owner).unwrap();
        assert_eq!(server.state(), SurfaceLeaseState::Retired);
    }

    #[test]
    fn owner_cancel_hides_committed_frame_before_lease_revocation() {
        let (desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let config = route_config();
        let ready = assignment();
        let owner = owner();
        let mut server = SurfaceServer::new(desktop_stream, owner.clone(), config, ready).unwrap();
        let mut client = SurfaceClient::new(app_stream, config);

        server.initialize().unwrap();
        client.initialize().unwrap();
        client.present_frame(1, 1, &[0x5a; 4]).unwrap();
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(true));
        assert_eq!(server.presented_frame().unwrap().pixels, [0x5a; 4]);

        let cancel = server.io_cancel_handle().unwrap();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (resume_tx, resume_rx) = mpsc::sync_channel(1);
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            ready_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
            let frame_hidden = server.presented_frame().is_none();
            let lease_state_before_revoke = server.state();
            let result = server.receive_frame();
            result_tx
                .send((server, frame_hidden, lease_state_before_revoke, result))
                .unwrap();
        });

        ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        cancel.cancel_pending_io().unwrap();
        resume_tx.send(()).unwrap();
        let (mut server, frame_hidden, lease_state_before_revoke, result) =
            result_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        worker.join().unwrap();

        assert!(frame_hidden);
        // Cancellation hides the server view immediately but does not fake a
        // lifecycle transition or weaken the exact-reap retirement gate.
        assert_eq!(lease_state_before_revoke, SurfaceLeaseState::Active);
        assert!(matches!(result, Err(SurfaceServerError::ChannelPoisoned)));
        assert_eq!(server.state(), SurfaceLeaseState::RevokedAwaitingExactReap);
        assert!(server.presented_frame().is_none());
        server.revoke().unwrap();
        server.confirm_exact_reap(&owner).unwrap();
        assert_eq!(server.state(), SurfaceLeaseState::Retired);
    }

    #[test]
    fn owner_cancel_interrupts_stalled_input_write_before_exact_reap() {
        let (desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let config = route_config();
        let ready = assignment();
        let owner = owner();
        let mut server = SurfaceServer::new(desktop_stream, owner.clone(), config, ready).unwrap();
        let mut client = SurfaceClient::new(app_stream, config);

        server.initialize().unwrap();
        client.initialize().unwrap();
        server.focus(1).unwrap();
        let cancel = server.io_cancel_handle().unwrap();
        let progress = Arc::new(AtomicU64::new(0));
        let worker_progress = Arc::clone(&progress);
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || loop {
            match server.dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::PointerMotion { x: 4, y: 7 },
            ) {
                Ok(true) => {
                    worker_progress.fetch_add(1, Ordering::Release);
                }
                Ok(false) => break,
                Err(error) => {
                    let _ = result_tx.send((server, error));
                    return;
                }
            }
        });

        // The app keeps the stream open without reading. Wait for writes to
        // fill the socket buffer and stop making progress, proving there is a
        // pending blocking write before cancellation is requested.
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut stable_samples = 0;
        let mut previous = 0;
        while Instant::now() < deadline && stable_samples < 3 {
            thread::sleep(Duration::from_millis(20));
            let current = progress.load(Ordering::Acquire);
            if current > 0 && current == previous {
                stable_samples += 1;
            } else {
                stable_samples = 0;
                previous = current;
            }
        }
        assert!(progress.load(Ordering::Acquire) > 0);
        assert_eq!(stable_samples, 3, "server output did not stall");
        assert!(matches!(
            result_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));

        cancel.cancel_pending_io().unwrap();
        let (mut server, error) = result_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        worker.join().unwrap();
        assert!(matches!(error, SurfaceServerError::ChannelPoisoned));
        assert_eq!(server.state(), SurfaceLeaseState::RevokedAwaitingExactReap);
        server.revoke().unwrap();
        server.confirm_exact_reap(&owner).unwrap();
        assert_eq!(server.state(), SurfaceLeaseState::Retired);
    }

    #[test]
    fn desktop_server_rejects_owner_assignment_mismatch_before_channel_use() {
        let (desktop_stream, _app_stream) = UnixStream::pair().unwrap();
        let mut ready = assignment();
        ready.surface_generation += 1;
        assert!(matches!(
            SurfaceServer::new(desktop_stream, owner(), route_config(), ready),
            Err(SurfaceError::InvalidOwnerBinding)
        ));
    }

    #[test]
    fn desktop_server_rejects_a_foreign_route_and_closes_the_child_channel() {
        let (desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let config = route_config();
        let ready = assignment();
        let owner = owner();
        let mut server = SurfaceServer::new(desktop_stream, owner.clone(), config, ready).unwrap();
        server.initialize().unwrap();
        let mut client = SurfaceClient::new(app_stream, config);
        client.initialize().unwrap();
        client.present_frame(1, 1, &[0x5a; 4]).unwrap();
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(true));
        assert!(server.presented_frame().is_some());

        let mut app_stream = client.into_inner();
        let begin_payload = begin(2, 1, 1).encode_payload().unwrap();
        let foreign_app = AppId::from_identifier(b"org.nagi.files");
        let event = routed_event(
            foreign_app,
            config.desktop_id,
            FRAME_BEGIN_PAYLOAD_TYPE,
            &begin_payload,
            4,
        );
        write_frame(&mut app_stream, &event).unwrap();

        assert!(matches!(
            server.receive_frame(),
            Err(SurfaceServerError::Contract(SurfaceError::InvalidEnvelope))
        ));
        assert!(matches!(
            server.receive_frame(),
            Err(SurfaceServerError::ChannelPoisoned)
        ));
        assert_eq!(server.state(), SurfaceLeaseState::RevokedAwaitingExactReap);
        assert!(server.presented_frame().is_none());
        server.confirm_exact_reap(&owner).unwrap();
        assert_eq!(server.state(), SurfaceLeaseState::Retired);
        assert!(read_frame(&mut app_stream).unwrap().is_none());
    }

    #[test]
    fn copied_frame_is_not_visible_until_complete_commit() {
        let owner = owner();
        let mut lease =
            SurfaceLease::new(owner.clone(), MAX_SURFACE_WIDTH, MAX_SURFACE_HEIGHT).unwrap();
        let pixels = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        assert!(!lease
            .receive_frame(&owner, SurfaceFrameMessage::Begin(begin(1, 2, 2)))
            .unwrap());
        assert!(!lease
            .receive_frame(
                &owner,
                SurfaceFrameMessage::Chunk(FrameChunk {
                    surface_id: 3,
                    surface_generation: 5,
                    frame_id: 1,
                    offset: 0,
                    pixels: &pixels[..8],
                }),
            )
            .unwrap());
        assert!(lease.presented_frame().is_none());
        assert!(!lease
            .receive_frame(
                &owner,
                SurfaceFrameMessage::Chunk(FrameChunk {
                    surface_id: 3,
                    surface_generation: 5,
                    frame_id: 1,
                    offset: 8,
                    pixels: &pixels[8..],
                }),
            )
            .unwrap());
        assert!(lease
            .receive_frame(
                &owner,
                SurfaceFrameMessage::Commit(FrameCommit {
                    surface_id: 3,
                    surface_generation: 5,
                    frame_id: 1,
                }),
            )
            .unwrap());
        let frame = lease.presented_frame().unwrap();
        assert_eq!((frame.width, frame.height, frame.frame_id), (2, 2, 1));
        assert_eq!(frame.pixels, pixels);
    }

    #[test]
    fn overlapping_frame_and_bad_offset_are_rejected_and_bad_generation_is_rejected() {
        let owner = owner();
        let mut lease =
            SurfaceLease::new(owner.clone(), MAX_SURFACE_WIDTH, MAX_SURFACE_HEIGHT).unwrap();
        lease
            .receive_frame(&owner, SurfaceFrameMessage::Begin(begin(1, 1, 1)))
            .unwrap();
        assert_eq!(
            lease.receive_frame(&owner, SurfaceFrameMessage::Begin(begin(2, 1, 1))),
            Err(SurfaceError::FrameInProgressMismatch)
        );
        assert_eq!(
            lease.receive_frame(
                &owner,
                SurfaceFrameMessage::Chunk(FrameChunk {
                    surface_id: 3,
                    surface_generation: 5,
                    frame_id: 1,
                    offset: 1,
                    pixels: &[0; 4],
                }),
            ),
            Err(SurfaceError::InvalidChunkOffset)
        );
        assert_eq!(
            lease.receive_frame(
                &owner,
                SurfaceFrameMessage::Begin(FrameBegin {
                    surface_generation: 4,
                    ..begin(2, 1, 1)
                }),
            ),
            Err(SurfaceError::FrameInProgressMismatch)
        );
    }

    #[test]
    fn lease_rejects_frames_over_assigned_and_protocol_limits_before_allocation() {
        let owner = owner();
        let mut assigned = SurfaceLease::new(owner.clone(), 320, 200).unwrap();
        assert_eq!(
            assigned.receive_frame(&owner, SurfaceFrameMessage::Begin(begin(1, 321, 200)),),
            Err(SurfaceError::InvalidFrameSize)
        );
        assert!(assigned.assembler.pending.is_none());

        assert!(!assigned
            .receive_frame(&owner, SurfaceFrameMessage::Begin(begin(1, 320, 200)))
            .unwrap());
        assert_eq!(
            assigned.assembler.pending.as_ref().unwrap().expected_bytes,
            320 * 200 * BYTES_PER_PIXEL
        );
        assigned.assembler.abort();

        let mut protocol_limited =
            SurfaceLease::new(owner.clone(), MAX_SURFACE_WIDTH, MAX_SURFACE_HEIGHT).unwrap();
        assert_eq!(
            protocol_limited.receive_frame(
                &owner,
                SurfaceFrameMessage::Begin(FrameBegin {
                    width: MAX_SURFACE_WIDTH,
                    height: MAX_SURFACE_HEIGHT + 1,
                    ..begin(1, 1, 1)
                }),
            ),
            Err(SurfaceError::InvalidFrameSize)
        );
        assert!(protocol_limited.assembler.pending.is_none());
    }

    #[test]
    fn lease_rejects_invalid_assigned_dimensions() {
        let owner = owner();
        assert!(matches!(
            SurfaceLease::new(owner.clone(), 0, 200),
            Err(SurfaceError::InvalidFrameSize)
        ));
        assert!(matches!(
            SurfaceLease::new(owner.clone(), MAX_SURFACE_WIDTH + 1, 200),
            Err(SurfaceError::InvalidFrameSize)
        ));
    }

    #[test]
    fn input_requires_focus_suppresses_secure_mode_and_has_a_focus_epoch() {
        let owner = owner();
        let mut lease =
            SurfaceLease::new(owner.clone(), MAX_SURFACE_WIDTH, MAX_SURFACE_HEIGHT).unwrap();
        let key = SurfaceInputKind::Key {
            code: 30,
            pressed: true,
        };
        assert_eq!(
            lease
                .dispatch_input(&owner, InputSecurityMode::Ordinary, key)
                .unwrap(),
            None
        );
        lease.focus(1).unwrap();
        assert_eq!(
            lease
                .dispatch_input(&owner, InputSecurityMode::Secure, key)
                .unwrap(),
            None
        );
        let event = lease
            .dispatch_input(&owner, InputSecurityMode::Ordinary, key)
            .unwrap()
            .unwrap();
        assert_eq!(event.focus_generation, 1);
        assert_eq!(event.sequence, 1);
        let encoded_event = event.encode_payload().unwrap();
        let envelope = event_envelope(INPUT_EVENT_PAYLOAD_TYPE, &encoded_event);
        assert_eq!(SurfaceInputEvent::decode(&envelope), Ok(event));
        lease.blur(2).unwrap();
        assert_eq!(
            lease
                .dispatch_input(&owner, InputSecurityMode::Ordinary, key)
                .unwrap(),
            None
        );
    }

    #[test]
    fn wheel_round_trips_and_rejects_invalid_shape() {
        let event = SurfaceInputEvent {
            surface_id: 3,
            surface_generation: 5,
            focus_generation: 1,
            sequence: 1,
            kind: SurfaceInputKind::PointerWheel {
                x: 12,
                y: 34,
                horizontal: -120,
                vertical: 240,
            },
        };
        let bytes = event.encode_payload().unwrap();
        assert_eq!(&bytes[32..], &[4, 12, 0, 34, 0, 136, 255, 240, 0]);
        assert_eq!(
            SurfaceInputEvent::decode(&event_envelope(INPUT_EVENT_PAYLOAD_TYPE, &bytes)),
            Ok(event)
        );
        for invalid in [
            SurfaceInputKind::PointerWheel {
                x: 0,
                y: 0,
                horizontal: 0,
                vertical: 0,
            },
            SurfaceInputKind::PointerWheel {
                x: MAX_SURFACE_WIDTH,
                y: 0,
                horizontal: 0,
                vertical: 120,
            },
            SurfaceInputKind::PointerWheel {
                x: 0,
                y: MAX_SURFACE_HEIGHT,
                horizontal: 120,
                vertical: 0,
            },
        ] {
            assert_eq!(
                SurfaceInputEvent {
                    kind: invalid,
                    ..event
                }
                .encode_payload(),
                Err(SurfaceError::InvalidInputEvent)
            );
        }
        for size in [bytes.len() - 1, bytes.len() + 1] {
            let mut malformed = bytes.clone();
            malformed.resize(size, 0);
            assert_eq!(
                SurfaceInputEvent::decode(&event_envelope(INPUT_EVENT_PAYLOAD_TYPE, &malformed)),
                Err(SurfaceError::InvalidInputEvent)
            );
        }
    }

    #[test]
    fn wheel_is_opt_in_and_cannot_bypass_focus_or_secure_input() {
        let binding = owner();
        let wheel = SurfaceInputKind::PointerWheel {
            x: 10,
            y: 20,
            horizontal: 0,
            vertical: 120,
        };
        let key = SurfaceInputKind::Key {
            code: 30,
            pressed: true,
        };
        let mut legacy = SurfaceLease::new(binding.clone(), 80, 60).unwrap();
        legacy.focus(1).unwrap();
        assert_eq!(
            legacy.dispatch_input(&binding, InputSecurityMode::Ordinary, wheel),
            Ok(None)
        );
        assert_eq!(
            legacy
                .dispatch_input(&binding, InputSecurityMode::Ordinary, key)
                .unwrap()
                .unwrap()
                .sequence,
            1
        );

        let mut capable = SurfaceLease::with_input_support(
            binding.clone(),
            80,
            60,
            SurfaceInputSupport::PointerWheel,
        )
        .unwrap();
        assert_eq!(
            capable.dispatch_input(&binding, InputSecurityMode::Ordinary, wheel),
            Ok(None)
        );
        capable.focus(1).unwrap();
        assert_eq!(
            capable.dispatch_input(&binding, InputSecurityMode::Secure, wheel),
            Ok(None)
        );
        assert_eq!(
            capable
                .dispatch_input(&binding, InputSecurityMode::Ordinary, wheel)
                .unwrap()
                .unwrap()
                .sequence,
            1
        );
        capable.blur(2).unwrap();
        assert_eq!(
            capable.dispatch_input(&binding, InputSecurityMode::Ordinary, wheel),
            Ok(None)
        );
        capable.revoke().unwrap();
        assert_eq!(
            capable.dispatch_input(&binding, InputSecurityMode::Ordinary, wheel),
            Err(SurfaceError::Revoked)
        );
    }

    #[test]
    fn revocation_hides_and_blocks_surface_until_exact_reap() {
        let owner = owner();
        let wrong_reap = SurfaceOwnerBinding::new("session_epoch.41_foreign", 41, 9, 3, 5).unwrap();
        let mut lease =
            SurfaceLease::new(owner.clone(), MAX_SURFACE_WIDTH, MAX_SURFACE_HEIGHT).unwrap();
        lease
            .receive_frame(&owner, SurfaceFrameMessage::Begin(begin(1, 1, 1)))
            .unwrap();
        lease
            .receive_frame(
                &owner,
                SurfaceFrameMessage::Chunk(FrameChunk {
                    surface_id: 3,
                    surface_generation: 5,
                    frame_id: 1,
                    offset: 0,
                    pixels: &[1, 2, 3, 4],
                }),
            )
            .unwrap();
        lease
            .receive_frame(
                &owner,
                SurfaceFrameMessage::Commit(FrameCommit {
                    surface_id: 3,
                    surface_generation: 5,
                    frame_id: 1,
                }),
            )
            .unwrap();
        lease.revoke().unwrap();
        assert_eq!(lease.state(), SurfaceLeaseState::RevokedAwaitingExactReap);
        assert!(lease.presented_frame().is_none());
        assert_eq!(lease.quarantined.as_ref().unwrap().pixels, [1, 2, 3, 4]);
        assert_eq!(
            lease.receive_frame(&owner, SurfaceFrameMessage::Begin(begin(2, 1, 1))),
            Err(SurfaceError::Revoked)
        );
        assert_eq!(
            lease.confirm_exact_reap(&wrong_reap),
            Err(SurfaceError::ReapDoesNotMatchOwner)
        );
        assert!(lease.quarantined.is_some());
        lease.confirm_exact_reap(&owner).unwrap();
        assert_eq!(lease.state(), SurfaceLeaseState::Retired);
        assert!(lease.quarantined.is_none());
    }

    #[test]
    fn app_client_uses_server_assigned_surface_and_sends_bounded_nipc_chunks() {
        let app = AppId::from_identifier(b"org.nagi.notes");
        let desktop = AppId::from_identifier(b"org.nagi.desktop");
        let ready = SurfaceReady {
            surface_id: 71,
            surface_generation: 12,
            max_width: MAX_SURFACE_WIDTH,
            max_height: MAX_SURFACE_HEIGHT,
        };
        let ready_payload = ready.encode_payload().unwrap();
        let mut pipe = Vec::new();
        append_envelope(
            &mut pipe,
            &routed_event(desktop, app, SURFACE_READY_PAYLOAD_TYPE, &ready_payload, 1),
        );

        let config = SurfaceClientConfig {
            app_id: app,
            desktop_id: desktop,
            correlation_id: CorrelationId([4; 16]),
        };
        let mut client = SurfaceClient::new(Cursor::new(pipe), config);
        assert_eq!(client.initialize().unwrap(), ready);
        assert_eq!(client.present_frame(2, 2, &[0x5a; 16]).unwrap(), 1);
        let encoded = client.into_inner().into_inner();

        let mut cursor = Cursor::new(encoded);
        let _ready = read_frame(&mut cursor).unwrap().unwrap();
        let begin_wire = read_frame(&mut cursor).unwrap().unwrap();
        let chunk_wire = read_frame(&mut cursor).unwrap().unwrap();
        let commit_wire = read_frame(&mut cursor).unwrap().unwrap();
        assert!(read_frame(&mut cursor).unwrap().is_none());

        let begin_envelope = IpcEnvelope::decode(&begin_wire).unwrap();
        assert_eq!(begin_envelope.source, app);
        assert_eq!(begin_envelope.destination, Some(desktop));
        assert_eq!(begin_envelope.ordering.sequence, Some(1));
        assert_eq!(
            decode_frame_message(&begin_envelope),
            Ok(SurfaceFrameMessage::Begin(FrameBegin {
                surface_id: 71,
                surface_generation: 12,
                frame_id: 1,
                width: 2,
                height: 2,
            }))
        );

        let chunk_envelope = IpcEnvelope::decode(&chunk_wire).unwrap();
        assert_eq!(chunk_envelope.ordering.sequence, Some(2));
        let SurfaceFrameMessage::Chunk(chunk) = decode_frame_message(&chunk_envelope).unwrap()
        else {
            panic!("expected frame chunk");
        };
        assert_eq!(chunk.pixels, &[0x5a; 16]);
        assert_eq!(chunk.offset, 0);

        let commit_envelope = IpcEnvelope::decode(&commit_wire).unwrap();
        assert_eq!(commit_envelope.ordering.sequence, Some(3));
        assert!(matches!(
            decode_frame_message(&commit_envelope),
            Ok(SurfaceFrameMessage::Commit(FrameCommit { frame_id: 1, .. }))
        ));
    }

    #[test]
    fn split_client_keeps_frame_writes_available_while_input_reader_waits() {
        use std::sync::mpsc;
        use std::time::Duration;

        let app = AppId::from_identifier(b"org.nagi.calendar");
        let desktop = AppId::from_identifier(b"org.nagi.desktop");
        let ready = SurfaceReady {
            surface_id: 32,
            surface_generation: 7,
            max_width: 16,
            max_height: 16,
        };
        let (mut desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let ready_payload = ready.encode_payload().unwrap();
        write_frame(
            &mut desktop_stream,
            &routed_event(desktop, app, SURFACE_READY_PAYLOAD_TYPE, &ready_payload, 1),
        )
        .unwrap();

        let config = SurfaceClientConfig {
            app_id: app,
            desktop_id: desktop,
            correlation_id: route_config().correlation_id,
        };
        let mut client = SurfaceClient::new(app_stream, config);
        assert_eq!(client.initialize().unwrap(), ready);
        let (mut frames, mut input, _cancel) = client.into_split().unwrap();

        let (input_tx, input_rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            input_tx.send(input.receive_input_event()).unwrap();
        });

        assert_eq!(frames.present_frame(2, 2, &[0x44; 16]).unwrap(), 1);
        for expected_type in [
            FRAME_BEGIN_PAYLOAD_TYPE,
            FRAME_CHUNK_PAYLOAD_TYPE,
            FRAME_COMMIT_PAYLOAD_TYPE,
        ] {
            let wire = read_frame(&mut desktop_stream).unwrap().unwrap();
            let envelope = IpcEnvelope::decode(&wire).unwrap();
            assert_eq!(envelope.payload_type, expected_type);
        }

        let input_event = SurfaceInputEvent {
            surface_id: ready.surface_id,
            surface_generation: ready.surface_generation,
            focus_generation: 1,
            sequence: 1,
            kind: SurfaceInputKind::Key {
                code: 28,
                pressed: true,
            },
        };
        let input_payload = input_event.encode_payload().unwrap();
        write_frame(
            &mut desktop_stream,
            &routed_event(desktop, app, INPUT_EVENT_PAYLOAD_TYPE, &input_payload, 2),
        )
        .unwrap();
        assert_eq!(
            input_rx
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .unwrap(),
            Some(input_event)
        );
        reader.join().unwrap();
    }

    #[test]
    fn split_client_cancel_unblocks_a_waiting_input_reader() {
        use std::sync::{mpsc, Arc, Barrier};
        use std::time::Duration;

        let app = AppId::from_identifier(b"org.nagi.calendar");
        let desktop = AppId::from_identifier(b"org.nagi.desktop");
        let ready = SurfaceReady {
            surface_id: 45,
            surface_generation: 2,
            max_width: 16,
            max_height: 16,
        };
        let (mut desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let ready_payload = ready.encode_payload().unwrap();
        write_frame(
            &mut desktop_stream,
            &routed_event(desktop, app, SURFACE_READY_PAYLOAD_TYPE, &ready_payload, 1),
        )
        .unwrap();
        let config = SurfaceClientConfig {
            app_id: app,
            desktop_id: desktop,
            correlation_id: route_config().correlation_id,
        };
        let mut client = SurfaceClient::new(app_stream, config);
        client.initialize().unwrap();
        let (mut frames, mut input, cancel) = client.into_split().unwrap();

        let barrier = Arc::new(Barrier::new(2));
        let reader_barrier = Arc::clone(&barrier);
        let (input_tx, input_rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            reader_barrier.wait();
            input_tx.send(input.receive_input_event()).unwrap();
        });
        barrier.wait();
        cancel.cancel().unwrap();
        let result = input_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(matches!(
            result,
            Ok(None)
                | Err(SurfaceClientError::Transport(_))
                | Err(SurfaceClientError::ChannelPoisoned)
        ));
        assert!(matches!(
            frames.present_frame(1, 1, &[0; 4]),
            Err(SurfaceClientError::ChannelPoisoned)
        ));
        reader.join().unwrap();
    }

    #[test]
    fn initialized_clients_reject_input_from_a_different_correlation() {
        let config = route_config();
        let ready = assignment();
        let event = SurfaceInputEvent {
            surface_id: ready.surface_id,
            surface_generation: ready.surface_generation,
            focus_generation: 1,
            sequence: 1,
            kind: SurfaceInputKind::PointerMotion { x: 1, y: 2 },
        };
        let payload = event.encode_payload().unwrap();

        for split in [false, true] {
            let (mut desktop, app) = UnixStream::pair().unwrap();
            let ready_payload = ready.encode_payload().unwrap();
            write_frame(
                &mut desktop,
                &routed_event(
                    config.desktop_id,
                    config.app_id,
                    SURFACE_READY_PAYLOAD_TYPE,
                    &ready_payload,
                    1,
                ),
            )
            .unwrap();
            let mut client = SurfaceClient::new(app, config);
            assert_eq!(client.initialize().unwrap(), ready);

            let mut routed = routed_event(
                config.desktop_id,
                config.app_id,
                INPUT_EVENT_PAYLOAD_TYPE,
                &payload,
                2,
            );
            routed.correlation_id = CorrelationId([5; 16]);
            write_frame(&mut desktop, &routed).unwrap();

            if split {
                let (mut writer, mut reader, _cancel) = client.into_split().unwrap();
                assert!(matches!(
                    reader.receive_input_event(),
                    Err(SurfaceClientError::Contract(SurfaceError::InvalidEnvelope))
                ));
                assert!(matches!(
                    reader.receive_input_event(),
                    Err(SurfaceClientError::ChannelPoisoned)
                ));
                assert!(matches!(
                    writer.present_frame(1, 1, &[0; 4]),
                    Err(SurfaceClientError::ChannelPoisoned)
                ));
            } else {
                assert!(matches!(
                    client.receive_input_event(),
                    Err(SurfaceClientError::Contract(SurfaceError::InvalidEnvelope))
                ));
                assert!(matches!(
                    client.receive_input_event(),
                    Err(SurfaceClientError::ChannelPoisoned)
                ));
            }
        }
    }

    #[test]
    fn split_input_protocol_error_poisons_frame_writer() {
        let app = AppId::from_identifier(b"org.nagi.calendar");
        let desktop = AppId::from_identifier(b"org.nagi.desktop");
        let ready = SurfaceReady {
            surface_id: 53,
            surface_generation: 4,
            max_width: 16,
            max_height: 16,
        };
        let (mut desktop_stream, app_stream) = UnixStream::pair().unwrap();
        let ready_payload = ready.encode_payload().unwrap();
        write_frame(
            &mut desktop_stream,
            &routed_event(desktop, app, SURFACE_READY_PAYLOAD_TYPE, &ready_payload, 1),
        )
        .unwrap();
        let config = SurfaceClientConfig {
            app_id: app,
            desktop_id: desktop,
            correlation_id: route_config().correlation_id,
        };
        let mut client = SurfaceClient::new(app_stream, config);
        client.initialize().unwrap();
        let (mut frames, mut input, _cancel) = client.into_split().unwrap();

        write_frame(
            &mut desktop_stream,
            &routed_event(desktop, app, "nagi.desktop.unknown@1", &[], 2),
        )
        .unwrap();
        assert!(matches!(
            input.receive_input_event(),
            Err(SurfaceClientError::Contract(SurfaceError::InvalidEnvelope))
        ));
        assert!(matches!(
            frames.present_frame(1, 1, &[0; 4]),
            Err(SurfaceClientError::ChannelPoisoned)
        ));
    }

    #[test]
    fn split_frame_writer_error_shuts_down_blocked_input_reader() {
        use std::sync::{mpsc, Arc, Barrier};
        use std::time::Duration;

        let app = AppId::from_identifier(b"org.nagi.calendar");
        let desktop = AppId::from_identifier(b"org.nagi.desktop");
        let ready = SurfaceReady {
            surface_id: 64,
            surface_generation: 3,
            max_width: MAX_SURFACE_WIDTH,
            max_height: MAX_SURFACE_HEIGHT,
        };
        let (mut desktop_stream, app_stream) = UnixStream::pair().unwrap();
        app_stream
            .set_write_timeout(Some(Duration::from_millis(25)))
            .unwrap();
        let ready_payload = ready.encode_payload().unwrap();
        write_frame(
            &mut desktop_stream,
            &routed_event(desktop, app, SURFACE_READY_PAYLOAD_TYPE, &ready_payload, 1),
        )
        .unwrap();
        let config = SurfaceClientConfig {
            app_id: app,
            desktop_id: desktop,
            correlation_id: route_config().correlation_id,
        };
        let mut client = SurfaceClient::new(app_stream, config);
        client.initialize().unwrap();
        let (mut frames, mut input, cancel) = client.into_split().unwrap();

        let barrier = Arc::new(Barrier::new(2));
        let reader_barrier = Arc::clone(&barrier);
        let (input_tx, input_rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            reader_barrier.wait();
            input_tx.send(input.receive_input_event()).unwrap();
        });
        barrier.wait();

        let pixels = vec![0; MAX_FRAME_BYTES];
        let write_result = frames.present_frame(MAX_SURFACE_WIDTH, MAX_SURFACE_HEIGHT, &pixels);
        assert!(matches!(
            write_result,
            Err(SurfaceClientError::Transport(_))
        ));
        let input_result = input_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(matches!(
            input_result,
            Ok(None)
                | Err(SurfaceClientError::Transport(_))
                | Err(SurfaceClientError::ChannelPoisoned)
        ));
        assert!(matches!(
            frames.present_frame(1, 1, &[0; 4]),
            Err(SurfaceClientError::ChannelPoisoned)
        ));
        let _ = cancel.cancel();
        reader.join().unwrap();
    }

    #[test]
    fn app_client_accepts_only_current_focus_input_from_desktop_route() {
        let app = AppId::from_identifier(b"org.nagi.files");
        let desktop = AppId::from_identifier(b"org.nagi.desktop");
        let ready = SurfaceReady {
            surface_id: 9,
            surface_generation: 4,
            max_width: 800,
            max_height: 600,
        };
        let ready_payload = ready.encode_payload().unwrap();
        let input = SurfaceInputEvent {
            surface_id: ready.surface_id,
            surface_generation: ready.surface_generation,
            focus_generation: 2,
            sequence: 1,
            kind: SurfaceInputKind::PointerButton {
                button: 1,
                pressed: true,
                x: 17,
                y: 23,
            },
        };
        let input_payload = input.encode_payload().unwrap();
        assert_eq!(input_payload.len(), 40);
        let mut pipe = Vec::new();
        append_envelope(
            &mut pipe,
            &routed_event(desktop, app, SURFACE_READY_PAYLOAD_TYPE, &ready_payload, 1),
        );
        append_envelope(
            &mut pipe,
            &routed_event(desktop, app, INPUT_EVENT_PAYLOAD_TYPE, &input_payload, 2),
        );
        append_envelope(
            &mut pipe,
            &routed_event(desktop, app, INPUT_EVENT_PAYLOAD_TYPE, &input_payload, 3),
        );

        let config = SurfaceClientConfig {
            app_id: app,
            desktop_id: desktop,
            correlation_id: CorrelationId([4; 16]),
        };
        let mut client = SurfaceClient::new(Cursor::new(pipe), config);
        client.initialize().unwrap();
        assert_eq!(client.receive_input_event().unwrap(), Some(input));
        assert!(matches!(
            client.receive_input_event(),
            Err(SurfaceClientError::Contract(SurfaceError::StaleInputEvent))
        ));
        assert!(matches!(
            client.receive_input_event(),
            Err(SurfaceClientError::ChannelPoisoned)
        ));
    }
}
