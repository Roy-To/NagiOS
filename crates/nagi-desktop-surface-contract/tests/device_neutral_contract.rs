//! M20.05: the desktop surface works through contracts that do not hard-code
//! future device classes. Sizes are bounded only by the frame budget, and the
//! public contract sources name no device class.

use std::fs;
use std::path::Path;

use nagi_desktop_surface_contract::{
    decode_frame_message, FrameBegin, SurfaceError, SurfaceFrameMessage, SurfaceReady,
    FRAME_BEGIN_PAYLOAD_TYPE, MAX_SURFACE_HEIGHT, MAX_SURFACE_WIDTH,
};
use nagi_sdk::app_contract::{
    CorrelationId, IpcEnvelope, MessageKind, OrderingMetadata, IPC_PROTOCOL_VERSION,
};
use nagi_sdk::AppId;

/// Words that would tie a public contract to a kind of device rather than to
/// a size, an input capability or a surface.
const DEVICE_CLASS_WORDS: &[&str] = &[
    "phone",
    "smartphone",
    "tablet",
    "watch",
    "smartwatch",
    "wearable",
    "tv",
    "television",
    "laptop",
    "handheld",
    "headset",
    "vr",
    "xr",
    "automotive",
    "car",
    "kiosk",
    "console",
    "mobile",
];

/// Public contract sources that apps and the desktop share.
const PUBLIC_CONTRACTS: &[&str] = &[
    "crates/nagi-desktop-surface-contract/src/lib.rs",
    "crates/nagi-model/src/lib.rs",
    "crates/nagi-app-context-contract/src/lib.rs",
    "idl/application.nidl",
];

fn begin(width: u16, height: u16) -> FrameBegin {
    FrameBegin {
        surface_id: 3,
        surface_generation: 5,
        frame_id: 7,
        width,
        height,
    }
}

fn decode_begin(payload: &[u8]) -> Result<FrameBegin, SurfaceError> {
    let envelope = IpcEnvelope {
        protocol_version: IPC_PROTOCOL_VERSION,
        source: AppId(41),
        destination: Some(AppId(42)),
        kind: MessageKind::Event,
        correlation_id: CorrelationId([9; 16]),
        request_id: None,
        ordering: OrderingMetadata {
            timestamp_micros: None,
            sequence: Some(1),
        },
        payload_type: FRAME_BEGIN_PAYLOAD_TYPE,
        payload,
    };
    match decode_frame_message(&envelope)? {
        SurfaceFrameMessage::Begin(begin) => Ok(begin),
        other => panic!("unexpected message {other:?}"),
    }
}

#[test]
fn surfaces_of_any_shape_use_one_wire_layout() {
    // Tiny, portrait, square and landscape surfaces are all just sizes.
    let shapes = [
        (1, 1),
        (24, 32),
        (32, 24),
        (480, MAX_SURFACE_HEIGHT),
        (MAX_SURFACE_HEIGHT, MAX_SURFACE_HEIGHT),
        (MAX_SURFACE_WIDTH, 240),
        (MAX_SURFACE_WIDTH, MAX_SURFACE_HEIGHT),
    ];
    let mut lengths = Vec::new();
    for (width, height) in shapes {
        let frame = begin(width, height);
        let payload = frame.encode_payload().unwrap();
        lengths.push(payload.len());
        assert_eq!(decode_begin(&payload), Ok(frame), "{width}x{height}");

        let ready = SurfaceReady {
            surface_id: 3,
            surface_generation: 5,
            max_width: width,
            max_height: height,
        };
        let ready_payload = ready.encode_payload().unwrap();
        // The readiness message carries only the route and the size bound.
        assert_eq!(ready_payload.len(), 8 + 8 + 2 + 2);
    }
    lengths.dedup();
    assert_eq!(
        lengths.len(),
        1,
        "layout changed with the shape: {lengths:?}"
    );
}

#[test]
fn only_the_frame_budget_limits_a_surface() {
    assert_eq!(
        begin(MAX_SURFACE_WIDTH + 1, 1).encode_payload(),
        Err(SurfaceError::InvalidFrameSize)
    );
    assert_eq!(
        begin(1, MAX_SURFACE_HEIGHT + 1).encode_payload(),
        Err(SurfaceError::InvalidFrameSize)
    );
    assert_eq!(
        begin(0, 1).encode_payload(),
        Err(SurfaceError::InvalidFrameSize)
    );
    assert_eq!(
        begin(1, 0).encode_payload(),
        Err(SurfaceError::InvalidFrameSize)
    );
}

/// Lower-case words of the source with comments removed. Identifiers are
/// split at underscores and at lower-to-upper case changes.
fn code_words(source: &str) -> Vec<String> {
    let mut words = Vec::new();
    for line in source.lines() {
        let code = line.split("//").next().unwrap_or_default();
        let mut word = String::new();
        let mut previous_lower = false;
        for character in code.chars() {
            let boundary = !character.is_ascii_alphanumeric()
                || (character.is_ascii_uppercase() && previous_lower);
            if boundary && !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            if character.is_ascii_alphanumeric() {
                word.push(character.to_ascii_lowercase());
            }
            previous_lower = character.is_ascii_lowercase() || character.is_ascii_digit();
        }
        if !word.is_empty() {
            words.push(word);
        }
    }
    words
}

#[test]
fn public_contract_sources_name_no_device_class() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for contract in PUBLIC_CONTRACTS {
        let source = fs::read_to_string(root.join(contract)).expect("read a public contract");
        // Unit tests inside a source file are not part of the contract.
        let public = source.split("#[cfg(test)]").next().unwrap_or_default();
        let words = code_words(public);
        assert!(words.len() > 20, "{contract} looks empty");
        let found: Vec<_> = words
            .iter()
            .filter(|word| DEVICE_CLASS_WORDS.contains(&word.as_str()))
            .collect();
        assert!(
            found.is_empty(),
            "{contract} names device classes: {found:?}"
        );
    }
}

#[test]
fn the_word_check_splits_identifiers_and_skips_comments() {
    assert_eq!(
        code_words("pub enum PhoneLayout { TabletWide, max_tv_width } // watch"),
        ["pub", "enum", "phone", "layout", "tablet", "wide", "max", "tv", "width"]
    );
    assert!(code_words("// a phone in a comment").is_empty());
}
