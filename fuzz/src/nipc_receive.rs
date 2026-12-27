//! Malformed NIPC v1 byte streams received over the Desktop surface route.
//!
//! The first input byte chooses how the stream is cut into reads; the rest is
//! the stream. Short and interrupted reads must not change what is received.
//! The stream is then given to a real Desktop `SurfaceServer` over a socket
//! pair, which must accept exactly the frames its route, sequence and lease
//! rules allow and close the channel at the first one they refuse.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;

use nagi_desktop_surface_contract::{
    decode_frame_message, SurfaceClientConfig, SurfaceFrame, SurfaceInputEvent, SurfaceLease,
    SurfaceLeaseState, SurfaceOwnerBinding, SurfaceReady, SurfaceServer, SurfaceServerError,
    BYTES_PER_PIXEL, DESKTOP_SURFACE_APP_ID, SURFACE_READY_PAYLOAD_TYPE,
};
use nagi_nipc_v1_stream::{read_frame, write_frame};
use nagi_sdk::app_contract::{IpcEnvelope, MessageKind};
use nagi_sdk::AppId;

const MAX_FRAMES: usize = 64;
const LEASE_WIDTH: u16 = 64;
const LEASE_HEIGHT: u16 = 48;
/// The app the fuzz input pretends to be. Envelopes from any other source are
/// rejected by the Desktop server.
const APP_ID: AppId = AppId(7);
/// Inputs larger than this skip the socket path, so writing the whole input
/// before the server reads cannot block on a full socket buffer.
const MAX_SOCKET_INPUT: usize = 64 * 1024;

fn owner() -> SurfaceOwnerBinding {
    SurfaceOwnerBinding::new("fuzz-session", 1, 1, 1, 1).expect("owner")
}

fn assignment() -> SurfaceReady {
    SurfaceReady {
        surface_id: 1,
        surface_generation: 1,
        max_width: LEASE_WIDTH,
        max_height: LEASE_HEIGHT,
    }
}

fn config() -> SurfaceClientConfig {
    SurfaceClientConfig {
        app_id: APP_ID,
        desktop_id: DESKTOP_SURFACE_APP_ID,
        correlation_id: assignment().correlation_id(),
    }
}

/// A reader that returns at most `chunk` bytes per call and, when asked,
/// fails every third call with `Interrupted`.
struct ChoppedReader<'a> {
    data: &'a [u8],
    position: usize,
    chunk: usize,
    interrupt: bool,
    calls: usize,
}

impl Read for ChoppedReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.calls += 1;
        if self.interrupt && self.calls.is_multiple_of(3) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let length = buffer
            .len()
            .min(self.chunk)
            .min(self.data.len() - self.position);
        buffer[..length].copy_from_slice(&self.data[self.position..self.position + length]);
        self.position += length;
        Ok(length)
    }
}

/// What a receiver saw: every complete frame, then how the stream ended.
#[derive(Debug, PartialEq)]
struct Received {
    frames: Vec<Vec<u8>>,
    ended_cleanly: bool,
}

fn receive(data: &[u8], chunk: usize, interrupt: bool) -> Received {
    let mut reader = ChoppedReader {
        data,
        position: 0,
        chunk,
        interrupt,
        calls: 0,
    };
    let mut frames = Vec::new();
    loop {
        if frames.len() == MAX_FRAMES {
            return Received {
                frames,
                ended_cleanly: true,
            };
        }
        let start = reader.position;
        match read_frame(&mut reader) {
            Ok(Some(frame)) => {
                assert_eq!(
                    frame,
                    data[start..reader.position],
                    "frame is not the bytes read"
                );
                frames.push(frame);
            }
            Ok(None) => {
                return Received {
                    frames,
                    ended_cleanly: true,
                }
            }
            Err(_) => {
                return Received {
                    frames,
                    ended_cleanly: false,
                }
            }
        }
    }
}

/// Receive `data`, then decode and apply every frame as the Desktop would.
pub fn check(data: &[u8]) {
    let Some((&control, stream)) = data.split_first() else {
        return;
    };
    let chunk = usize::from(control & 0x0f) + 1;
    let interrupt = control & 0x10 != 0;

    let whole = receive(stream, usize::MAX, false);
    let chopped = receive(stream, chunk, interrupt);
    // A truncated stream may stop on a different error, but never earlier.
    assert_eq!(chopped.frames, whole.frames, "read size changed the frames");

    let owner = owner();
    let mut lease = SurfaceLease::new(owner.clone(), LEASE_WIDTH, LEASE_HEIGHT).expect("lease");
    for frame in &whole.frames {
        let envelope = IpcEnvelope::decode(frame).expect("read_frame returned an invalid envelope");
        let mut rewritten = Vec::new();
        write_frame(&mut rewritten, &envelope).expect("a received envelope must re-encode");
        assert_eq!(&rewritten, frame, "envelope encoding is not canonical");

        if let Ok(event) = SurfaceInputEvent::decode(&envelope) {
            assert_eq!(event.encode_payload().as_deref(), Ok(envelope.payload));
        }
        if let Ok(message) = decode_frame_message(&envelope) {
            // Rejected messages are expected; only the presented frame matters.
            let _ = lease.receive_frame(&owner, message);
        }
        if let Some(presented) = lease.presented_frame() {
            check_presented(presented);
        }
    }

    if stream.len() <= MAX_SOCKET_INPUT {
        check_server(stream, &whole);
    }
}

fn check_presented(presented: &SurfaceFrame) {
    assert!(presented.width <= LEASE_WIDTH && presented.height <= LEASE_HEIGHT);
    let expected = usize::from(presented.width) * usize::from(presented.height);
    assert_eq!(presented.pixels.len(), expected * BYTES_PER_PIXEL);
}

/// What the Desktop server should do with `frames`, worked out separately:
/// accept frames in order until the first one with the wrong route or
/// sequence, an undecodable frame message, or one the lease refuses. Returns
/// the frame shown after each accepted message.
fn expected_server_frames(frames: &[Vec<u8>]) -> Vec<Option<SurfaceFrame>> {
    let owner = owner();
    let config = config();
    let mut lease = SurfaceLease::new(owner.clone(), LEASE_WIDTH, LEASE_HEIGHT).expect("lease");
    let mut shown = Vec::new();
    for (index, frame) in frames.iter().enumerate() {
        let envelope = IpcEnvelope::decode(frame).expect("read_frame returned an invalid envelope");
        let routed = envelope.kind == MessageKind::Event
            && envelope.source == config.app_id
            && envelope.destination == Some(config.desktop_id)
            && envelope.correlation_id == config.correlation_id
            && envelope.request_id.is_none()
            && envelope.ordering.sequence == Some(index as u64 + 1);
        let Ok(message) = decode_frame_message(&envelope) else {
            break;
        };
        if !routed || lease.receive_frame(&owner, message).is_err() {
            break;
        }
        shown.push(lease.presented_frame().cloned());
    }
    shown
}

/// Feed `stream` to a real Desktop [`SurfaceServer`] over a socket pair and
/// check it accepts exactly the expected frames, then closes the channel.
fn check_server(stream: &[u8], whole: &Received) {
    let (desktop_end, mut app_end) = UnixStream::pair().expect("socket pair");
    app_end
        .write_all(stream)
        .expect("socket buffer holds the input");
    app_end.shutdown(Shutdown::Write).expect("close app writes");

    let mut server = SurfaceServer::new(desktop_end, owner(), config(), assignment())
        .expect("server for the fixed assignment");
    server.initialize().expect("server sends its assignment");

    let expected = expected_server_frames(&whole.frames);
    let mut accepted = 0;
    let error = loop {
        match server.receive_frame() {
            Ok(_) => {
                let shown = expected
                    .get(accepted)
                    .expect("server accepted a frame the route or lease should refuse");
                assert_eq!(server.presented_frame(), shown.as_ref());
                if let Some(presented) = server.presented_frame() {
                    check_presented(presented);
                }
                accepted += 1;
            }
            Err(error) => break error,
        }
    };
    assert_eq!(accepted, expected.len(), "server stopped early: {error:?}");

    // Any stop, an orderly end of input included, closes the channel for good.
    assert_eq!(server.state(), SurfaceLeaseState::RevokedAwaitingExactReap);
    assert!(server.presented_frame().is_none());
    assert!(matches!(
        server.receive_frame(),
        Err(SurfaceServerError::ChannelPoisoned)
    ));

    let ready = read_frame(&mut app_end)
        .expect("app reads the assignment")
        .expect("assignment was sent");
    let ready = IpcEnvelope::decode(&ready).expect("assignment decodes");
    assert_eq!(ready.payload_type, SURFACE_READY_PAYLOAD_TYPE);
    assert_eq!(ready.destination, Some(APP_ID));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mutate::variations;
    use nagi_desktop_surface_contract::{
        FrameBegin, FrameChunk, FrameCommit, SurfaceInputKind, FRAME_BEGIN_PAYLOAD_TYPE,
        FRAME_CHUNK_PAYLOAD_TYPE, FRAME_COMMIT_PAYLOAD_TYPE, INPUT_EVENT_PAYLOAD_TYPE,
    };
    use nagi_sdk::app_contract::{OrderingMetadata, IPC_PROTOCOL_VERSION};

    fn event(payload_type: &str, payload: &[u8], sequence: u64) -> Vec<u8> {
        let envelope = IpcEnvelope {
            protocol_version: IPC_PROTOCOL_VERSION,
            source: APP_ID,
            destination: Some(DESKTOP_SURFACE_APP_ID),
            kind: MessageKind::Event,
            correlation_id: config().correlation_id,
            request_id: None,
            ordering: OrderingMetadata {
                timestamp_micros: None,
                sequence: Some(sequence),
            },
            payload_type,
            payload,
        };
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &envelope).expect("seed envelope encodes");
        bytes
    }

    /// Control byte, then one 2x2 frame and one key event.
    fn session() -> Vec<u8> {
        let (surface_id, surface_generation, frame_id) = (1, 1, 1);
        let begin = FrameBegin {
            surface_id,
            surface_generation,
            frame_id,
            width: 2,
            height: 2,
        };
        let chunk = FrameChunk {
            surface_id,
            surface_generation,
            frame_id,
            offset: 0,
            pixels: &[9; 16],
        };
        let commit = FrameCommit {
            surface_id,
            surface_generation,
            frame_id,
        };
        let key = SurfaceInputEvent {
            surface_id,
            surface_generation,
            focus_generation: 1,
            sequence: 1,
            kind: SurfaceInputKind::Key {
                code: 30,
                pressed: true,
            },
        };
        let mut stream = vec![0x13];
        stream.extend(event(
            FRAME_BEGIN_PAYLOAD_TYPE,
            &begin.encode_payload().unwrap(),
            1,
        ));
        stream.extend(event(
            FRAME_CHUNK_PAYLOAD_TYPE,
            &chunk.encode_payload().unwrap(),
            2,
        ));
        stream.extend(event(
            FRAME_COMMIT_PAYLOAD_TYPE,
            &commit.encode_payload().unwrap(),
            3,
        ));
        stream.extend(event(
            INPUT_EVENT_PAYLOAD_TYPE,
            &key.encode_payload().unwrap(),
            4,
        ));
        stream
    }

    #[test]
    fn valid_session_is_received_the_same_in_any_read_size() {
        let stream = session();
        let whole = receive(&stream[1..], usize::MAX, false);
        assert_eq!(whole.frames.len(), 4);
        assert!(whole.ended_cleanly);
        assert_eq!(receive(&stream[1..], 1, true), whole);
        check(&stream);
    }

    #[test]
    fn server_accepts_the_frame_then_closes_on_an_app_input_event() {
        let stream = session();
        let whole = receive(&stream[1..], usize::MAX, false);
        // Begin, chunk and commit are accepted; an app may not send input
        // events, so the fourth envelope closes the channel.
        let expected = expected_server_frames(&whole.frames);
        assert_eq!(expected.len(), 3);
        let shown = expected[2].as_ref().expect("commit shows the frame");
        assert_eq!((shown.width, shown.height), (2, 2));
        check_server(&stream[1..], &whole);
    }

    #[test]
    fn server_refuses_a_frame_with_the_wrong_route_or_sequence() {
        let begin = FrameBegin {
            surface_id: 1,
            surface_generation: 1,
            frame_id: 1,
            width: 1,
            height: 1,
        }
        .encode_payload()
        .unwrap();
        let skipped = event(FRAME_BEGIN_PAYLOAD_TYPE, &begin, 2);
        let mut wrong_app = event(FRAME_BEGIN_PAYLOAD_TYPE, &begin, 1);
        wrong_app[8] ^= 1; // first byte of the source AppId
        for stream in [skipped, wrong_app] {
            let whole = receive(&stream, usize::MAX, false);
            assert_eq!(whole.frames.len(), 1);
            assert!(expected_server_frames(&whole.frames).is_empty());
            check_server(&stream, &whole);
        }
    }

    #[test]
    fn malformed_streams_never_change_with_read_size() {
        let stream = session();
        let seeds: [&[u8]; 4] = [
            &stream,
            &stream[..stream.len() - 5],
            b"\x00NIPC\x01\x00\x03\x00",
            b"\x1fNIPC\x02\x00",
        ];
        for input in variations(&seeds, 3000) {
            check(&input);
        }
    }
}
