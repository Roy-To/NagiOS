//! Malformed NIPC v1 byte streams received over the Desktop surface route.
//!
//! The first input byte chooses how the stream is cut into reads; the rest is
//! the stream. Short and interrupted reads must not change what is received.

use std::io::{self, Read};

use nagi_desktop_surface_contract::{
    decode_frame_message, SurfaceInputEvent, SurfaceLease, SurfaceOwnerBinding, BYTES_PER_PIXEL,
};
use nagi_nipc_v1_stream::{read_frame, write_frame};
use nagi_sdk::app_contract::IpcEnvelope;

const MAX_FRAMES: usize = 64;
const LEASE_WIDTH: u16 = 64;
const LEASE_HEIGHT: u16 = 48;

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

    let owner = SurfaceOwnerBinding::new("fuzz-session", 1, 1, 1, 1).expect("owner");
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
            assert!(presented.width <= LEASE_WIDTH && presented.height <= LEASE_HEIGHT);
            let expected = usize::from(presented.width) * usize::from(presented.height);
            assert_eq!(presented.pixels.len(), expected * BYTES_PER_PIXEL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mutate::variations;
    use nagi_desktop_surface_contract::{
        FrameBegin, FrameChunk, FrameCommit, SurfaceInputKind, FRAME_BEGIN_PAYLOAD_TYPE,
        FRAME_CHUNK_PAYLOAD_TYPE, FRAME_COMMIT_PAYLOAD_TYPE, INPUT_EVENT_PAYLOAD_TYPE,
    };
    use nagi_sdk::app_contract::{
        CorrelationId, MessageKind, OrderingMetadata, IPC_PROTOCOL_VERSION,
    };
    use nagi_sdk::AppId;

    fn event(payload_type: &str, payload: &[u8], sequence: u64) -> Vec<u8> {
        let envelope = IpcEnvelope {
            protocol_version: IPC_PROTOCOL_VERSION,
            source: AppId(7),
            destination: None,
            kind: MessageKind::Event,
            correlation_id: CorrelationId([1; 16]),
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
