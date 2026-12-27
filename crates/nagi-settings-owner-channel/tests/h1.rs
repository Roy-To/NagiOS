use nagi_settings_owner_channel::{
    read_reply, read_request, write_reply, write_request, SettingsOwnerReply, SettingsOwnerRequest,
    SettingsOwnerWriteOutcome, WireSnapshot, MAX_SNAPSHOT_BYTES,
};
use std::io::{self, Cursor};

fn frame(json: &[u8]) -> Vec<u8> {
    let mut bytes = (json.len() as u32).to_be_bytes().to_vec();
    bytes.extend_from_slice(json);
    bytes
}

fn request(value: &SettingsOwnerRequest) -> Result<SettingsOwnerRequest, io::Error> {
    let mut bytes = Vec::new();
    write_request(&mut bytes, value)?;
    read_request(&mut Cursor::new(bytes))
}

fn reply(value: &SettingsOwnerReply) -> Result<SettingsOwnerReply, io::Error> {
    let mut bytes = Vec::new();
    write_reply(&mut bytes, value)?;
    read_reply(&mut Cursor::new(bytes))
}

#[test]
fn h1_round_trips_every_request_and_reply_without_a_storage_selector() {
    let requests = [
        SettingsOwnerRequest::Read,
        SettingsOwnerRequest::Replace {
            expected_revision: None,
            bytes: (0..=255).collect(),
        },
        SettingsOwnerRequest::Replace {
            expected_revision: Some(7),
            bytes: vec![3; MAX_SNAPSHOT_BYTES],
        },
        SettingsOwnerRequest::MirrorStoredLocale,
    ];
    for request_value in requests {
        let encoded = request(&request_value).unwrap();
        assert_eq!(encoded, request_value);

        let mut bytes = Vec::new();
        write_request(&mut bytes, &request_value).unwrap();
        let json = std::str::from_utf8(&bytes[4..]).unwrap();
        for selector in ["object_id", "profile", "path", "session"] {
            assert!(!json.contains(selector), "{selector} in {json}");
        }

        for end in 0..bytes.len() {
            assert_eq!(
                read_request(&mut &bytes[..end]).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof,
                "request prefix {end}"
            );
        }
    }

    let replies = [
        SettingsOwnerReply::Snapshot { snapshot: None },
        SettingsOwnerReply::Snapshot {
            snapshot: Some(WireSnapshot {
                revision: 1,
                bytes: (0..=255).collect(),
            }),
        },
        SettingsOwnerReply::ReadUnavailable,
        SettingsOwnerReply::WriteOutcome {
            outcome: SettingsOwnerWriteOutcome::Applied { revision: 2 },
        },
        SettingsOwnerReply::WriteOutcome {
            outcome: SettingsOwnerWriteOutcome::Conflict {
                current_revision: None,
            },
        },
        SettingsOwnerReply::WriteOutcome {
            outcome: SettingsOwnerWriteOutcome::Conflict {
                current_revision: Some(3),
            },
        },
        SettingsOwnerReply::WriteOutcome {
            outcome: SettingsOwnerWriteOutcome::Rejected,
        },
        SettingsOwnerReply::WriteOutcome {
            outcome: SettingsOwnerWriteOutcome::NotApplied,
        },
        SettingsOwnerReply::WriteOutcome {
            outcome: SettingsOwnerWriteOutcome::OutcomeUnknown,
        },
        SettingsOwnerReply::Mirrored {
            locale: "ja-JP".to_owned(),
        },
        SettingsOwnerReply::MirrorFailed,
    ];
    for reply_value in replies {
        assert_eq!(reply(&reply_value).unwrap(), reply_value);

        let mut bytes = Vec::new();
        write_reply(&mut bytes, &reply_value).unwrap();
        for end in 0..bytes.len() {
            assert_eq!(
                read_reply(&mut &bytes[..end]).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof,
                "reply prefix {end}"
            );
        }
    }
}

#[test]
fn h1_rejects_unknown_operations_results_fields_and_selectors() {
    let bad_requests = [
        br#"{"operation":"delete"}"#.as_slice(),
        br#"{"operation":"read","path":"/secret"}"#.as_slice(),
        br#"{"operation":"mirror_stored_locale","locale":"ja-JP"}"#.as_slice(),
    ];
    for json in bad_requests {
        assert_eq!(
            read_request(&mut Cursor::new(frame(json)))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData,
            "{}",
            String::from_utf8_lossy(json)
        );
    }

    let bad_replies = [
        br#"{"result":"forget"}"#.as_slice(),
        br#"{"result":"read_unavailable","profile":"owner"}"#.as_slice(),
        br#"{"result":"snapshot","snapshot":{"revision":1,"bytes":[],"path":"/secret"}}"#
            .as_slice(),
        br#"{"result":"write_outcome","outcome":{"outcome":"rejected","session":7}}"#.as_slice(),
        br#"{"result":"mirrored","locale":"ja-JP","path":"/secret"}"#.as_slice(),
    ];
    for json in bad_replies {
        assert_eq!(
            read_reply(&mut Cursor::new(frame(json)))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData,
            "{}",
            String::from_utf8_lossy(json)
        );
    }
}

#[test]
fn h1_rejects_every_write_selector_on_an_otherwise_valid_replace() {
    let valid = br#"{"operation":"replace","expected_revision":1,"bytes":[1]}"#;
    assert_eq!(
        read_request(&mut Cursor::new(frame(valid))).unwrap(),
        SettingsOwnerRequest::Replace {
            expected_revision: Some(1),
            bytes: vec![1],
        }
    );

    for selector in [
        br#""profile":"other""#.as_slice(),
        br#""session":"other""#.as_slice(),
        br#""path":"/other/profile""#.as_slice(),
        br#""object_id":9"#.as_slice(),
    ] {
        let mut json = br#"{"operation":"replace","expected_revision":1,"bytes":[1],"#.to_vec();
        json.extend_from_slice(selector);
        json.push(b'}');
        assert_eq!(
            read_request(&mut Cursor::new(frame(&json)))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData,
            "{}",
            String::from_utf8_lossy(&json)
        );
    }
}

#[test]
fn h1_enforces_the_header_plus_payload_content_limit() {
    let accepted = SettingsOwnerRequest::Replace {
        expected_revision: None,
        bytes: vec![0; MAX_SNAPSHOT_BYTES],
    };
    assert_eq!(request(&accepted).unwrap(), accepted);

    let oversized_request = SettingsOwnerRequest::Replace {
        expected_revision: Some(1),
        bytes: vec![0; MAX_SNAPSHOT_BYTES + 1],
    };
    let mut request_bytes = b"unchanged".to_vec();
    assert_eq!(
        write_request(&mut request_bytes, &oversized_request)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(request_bytes, b"unchanged");

    let oversized_snapshot = SettingsOwnerReply::Snapshot {
        snapshot: Some(WireSnapshot {
            revision: 1,
            bytes: vec![0; MAX_SNAPSHOT_BYTES + 1],
        }),
    };
    let mut reply_bytes = b"unchanged".to_vec();
    assert_eq!(
        write_reply(&mut reply_bytes, &oversized_snapshot)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(reply_bytes, b"unchanged");

    let json = format!(
        r#"{{"operation":"replace","expected_revision":1,"bytes":[{}]}}"#,
        vec!["0"; MAX_SNAPSHOT_BYTES + 1].join(",")
    );
    assert_eq!(
        read_request(&mut Cursor::new(frame(json.as_bytes())))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn h1_rejects_zero_revisions_where_a_revision_is_present() {
    let bad_request = SettingsOwnerRequest::Replace {
        expected_revision: Some(0),
        bytes: vec![1],
    };
    assert_eq!(
        write_request(&mut Vec::new(), &bad_request)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );

    let json = br#"{"operation":"replace","expected_revision":0,"bytes":[1]}"#;
    assert_eq!(
        read_request(&mut Cursor::new(frame(json)))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );

    let bad_replies = [
        SettingsOwnerReply::Snapshot {
            snapshot: Some(WireSnapshot {
                revision: 0,
                bytes: vec![1],
            }),
        },
        SettingsOwnerReply::WriteOutcome {
            outcome: SettingsOwnerWriteOutcome::Applied { revision: 0 },
        },
        SettingsOwnerReply::WriteOutcome {
            outcome: SettingsOwnerWriteOutcome::Conflict {
                current_revision: Some(0),
            },
        },
    ];
    for bad_reply in bad_replies {
        assert_eq!(
            write_reply(&mut Vec::new(), &bad_reply).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    let bad_snapshot = br#"{"result":"snapshot","snapshot":{"revision":0,"bytes":[1]}}"#;
    let bad_applied = br#"{"result":"write_outcome","outcome":{"outcome":"applied","revision":0}}"#;
    for json in [bad_snapshot.as_slice(), bad_applied.as_slice()] {
        assert_eq!(
            read_reply(&mut Cursor::new(frame(json)))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[test]
fn h1_rejects_length_mismatches_and_malformed_frames() {
    let json = br#"{"operation":"read"}"#;
    for bytes in [vec![0, 0, 0, 0], u32::MAX.to_be_bytes().to_vec()] {
        let result = read_request(&mut Cursor::new(bytes));
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    let short = (json.len() as u32 - 1).to_be_bytes();
    let mut bytes = short.to_vec();
    bytes.extend_from_slice(json);
    assert_eq!(
        read_request(&mut Cursor::new(bytes)).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    let long = (json.len() as u32 + 1).to_be_bytes();
    let mut bytes = long.to_vec();
    bytes.extend_from_slice(json);
    assert_eq!(
        read_request(&mut Cursor::new(bytes)).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );

    let mut trailing = json.to_vec();
    trailing.push(b'x');
    assert_eq!(
        read_request(&mut Cursor::new(frame(&trailing)))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn h1_rejects_a_frame_above_32_kib_before_reading_its_payload() {
    const MAX_FRAME_BYTES: usize = 32 * 1024;
    const INVALID_FRAME_BYTES: usize = MAX_FRAME_BYTES + 1;

    struct HeaderOnly {
        header: [u8; 4],
        offset: usize,
    }

    impl io::Read for HeaderOnly {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.offset == self.header.len() {
                return Err(io::Error::other("payload was read"));
            }
            let count = buffer.len().min(self.header.len() - self.offset);
            buffer[..count].copy_from_slice(&self.header[self.offset..self.offset + count]);
            self.offset += count;
            Ok(count)
        }
    }

    let payload_length = (INVALID_FRAME_BYTES - size_of::<u32>()) as u32;
    let mut reader = HeaderOnly {
        header: payload_length.to_be_bytes(),
        offset: 0,
    };

    assert_eq!(
        read_request(&mut reader).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(reader.offset, size_of::<u32>());
}
