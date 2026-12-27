use crate::domain::{Block, BlockKind, NoteDocument, Timestamp};
use crate::identity::HostObjectIdSource;
use crate::markdown::{decode_stored, encode_stored, MarkdownError};
use nagi_model::ObjectId;

fn fixture() -> NoteDocument {
    let mut note = NoteDocument::new(ObjectId(0x1234), "integrity title".to_owned(), Timestamp(1));
    note.revision = 1;
    note.blocks.push(Block::new(
        ObjectId(0x1235),
        BlockKind::Paragraph("integrity body".to_owned()),
    ));
    note
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn refresh_v3_integrity(stored: &str) -> String {
    use sha2::{Digest, Sha256};

    let rest = stored.strip_prefix("---\n").expect("front matter prefix");
    let (metadata, body) = rest.split_once("\n---\n").expect("front matter end");
    let body_digest = hex(&Sha256::digest(body.as_bytes()));
    let mut fields = metadata
        .lines()
        .filter(|line| !line.starts_with("document-sha256:"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    for line in &mut fields {
        if line.starts_with("body-byte-length:") {
            *line = format!("body-byte-length: {}", body.len());
        } else if line.starts_with("body-sha256:") {
            *line = format!("body-sha256: {body_digest}");
        }
    }
    let base_metadata = fields.join("\n");
    let base = format!("---\n{base_metadata}\n---\n{body}");
    let digest = hex(&Sha256::digest(base.as_bytes()));
    format!("---\n{base_metadata}\ndocument-sha256: {digest}\n---\n{body}")
}

fn with_crlf_body(stored: &str) -> String {
    let rest = stored.strip_prefix("---\n").expect("front matter prefix");
    let (metadata, body) = rest.split_once("\n---\n").expect("front matter end");
    refresh_v3_integrity(&format!(
        "---\n{metadata}\n---\n{}",
        body.replace('\n', "\r\n")
    ))
}

fn legacy_bytes(stored: &str, version: &str, body: &str) -> String {
    use sha2::{Digest, Sha256};

    let rest = stored.strip_prefix("---\n").expect("front matter prefix");
    let (metadata, _) = rest.split_once("\n---\n").expect("front matter end");
    let body_digest = hex(&Sha256::digest(body.as_bytes()));
    let fields = metadata
        .lines()
        .filter_map(|line| {
            if line.starts_with("document-sha256:")
                || (version == "1"
                    && (line.starts_with("body-byte-length:") || line.starts_with("body-sha256:")))
            {
                None
            } else if line.starts_with("nagi-notes-version:") {
                Some(format!("nagi-notes-version: {version}"))
            } else if version == "2" && line.starts_with("body-byte-length:") {
                Some(format!("body-byte-length: {}", body.len()))
            } else if version == "2" && line.starts_with("body-sha256:") {
                Some(format!("body-sha256: {body_digest}"))
            } else {
                Some(line.to_owned())
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("---\n{fields}\n---\n{body}")
}

fn without_block_ids(note: &NoteDocument) -> Vec<BlockKind> {
    note.blocks.iter().map(|block| block.kind.clone()).collect()
}

#[test]
fn new_stored_revisions_protect_all_metadata_and_reject_version_downgrade() {
    let encoded = encode_stored(&fixture());
    assert!(encoded.starts_with("---\nnagi-notes-version: 3\n"));
    assert!(encoded.contains("document-sha256: "));

    let mut changed_title = encoded.clone();
    changed_title = changed_title.replace("integrity title", "integrity titlE");
    assert!(matches!(
        decode_stored(&changed_title, &HostObjectIdSource::new()),
        Err(MarkdownError::BodyIntegrityMismatch)
    ));

    for downgraded_version in ["2", "1"] {
        let downgraded = encoded.replacen(
            "nagi-notes-version: 3",
            &format!("nagi-notes-version: {downgraded_version}"),
            1,
        );
        assert!(matches!(
            decode_stored(&downgraded, &HostObjectIdSource::new()),
            Err(MarkdownError::BodyIntegrityMismatch | MarkdownError::InvalidFrontMatter)
        ));
    }
}

#[test]
fn stored_decode_rejects_missing_or_duplicate_block_ids_even_with_valid_integrity() {
    let mut note = fixture();
    note.blocks.push(Block::new(
        ObjectId(0x1236),
        BlockKind::Paragraph("second block".to_owned()),
    ));
    let encoded = encode_stored(&note);
    let first_marker = "<!--nagi:block-id=0000000000001235-->\n";
    let missing = encoded.replacen(first_marker, "", 1);
    let missing = refresh_v3_integrity(&missing);
    assert!(matches!(
        decode_stored(&missing, &HostObjectIdSource::new()),
        Err(MarkdownError::InvalidFrontMatter)
    ));

    let second_marker = "<!--nagi:block-id=0000000000001236-->";
    let duplicate = encoded.replacen(second_marker, "<!--nagi:block-id=0000000000001235-->", 1);
    let duplicate = refresh_v3_integrity(&duplicate);
    assert!(matches!(
        decode_stored(&duplicate, &HostObjectIdSource::new()),
        Err(MarkdownError::InvalidFrontMatter)
    ));

    let mut marker_text = NoteDocument::new(
        ObjectId(0x2234),
        "marker-looking paragraph".to_owned(),
        Timestamp(2),
    );
    marker_text.revision = 1;
    marker_text.blocks.push(Block::new(
        ObjectId(0x2235),
        BlockKind::Paragraph("paragraph text\n<!--nagi:block-id=000000000000beef-->\n".to_owned()),
    ));
    assert_eq!(
        decode_stored(&encode_stored(&marker_text), &HostObjectIdSource::new()),
        Err(MarkdownError::InvalidFrontMatter),
        "marker-like user text must not be reinterpreted as a stored block"
    );
}

#[test]
fn v3_stored_roundtrips_an_empty_paragraph_with_its_block_id() {
    let mut note = NoteDocument::new(ObjectId(0x1234), "title only".to_owned(), Timestamp(1));
    note.revision = 1;
    note.blocks.push(Block::new(
        ObjectId(0x1235),
        BlockKind::Paragraph(String::new()),
    ));

    let encoded = encode_stored(&note);
    assert!(encoded.contains("<!--nagi:block-id=0000000000001235-->\n"));
    assert_eq!(
        decode_stored(&encoded, &HostObjectIdSource::new()),
        Ok(note.clone())
    );
    assert_eq!(crate::markdown::encode_stored_checked(&note), Ok(encoded));

    let mut followed_by_body = note.clone();
    followed_by_body.blocks.push(Block::new(
        ObjectId(0x1236),
        BlockKind::Paragraph("following body".to_owned()),
    ));
    assert_eq!(
        decode_stored(
            &encode_stored(&followed_by_body),
            &HostObjectIdSource::new()
        ),
        Ok(followed_by_body)
    );
}

#[test]
fn checked_v3_paragraph_line_endings_remain_readable() {
    for text in [
        "paragraph ending in newline\n",
        "paragraph ending in carriage return\r",
    ] {
        for with_following_block in [false, true] {
            let mut note = fixture();
            note.blocks = vec![Block::new(
                ObjectId(0x1235),
                BlockKind::Paragraph(text.to_owned()),
            )];
            if with_following_block {
                note.blocks.push(Block::new(
                    ObjectId(0x1236),
                    BlockKind::Paragraph("following".to_owned()),
                ));
            }
            let stored = encode_stored(&note);
            let decoded = decode_stored(&stored, &HostObjectIdSource::new())
                .unwrap_or_else(|error| panic!("legacy v3 body was rejected: {text:?}: {error}"));
            assert_eq!(decoded, note);
            assert!(crate::markdown::encode_stored_checked(&note).is_ok());
        }
    }
}

#[test]
fn checked_v3_crlf_paragraph_suffixes_remain_readable() {
    for with_following_block in [false, true] {
        let mut note = fixture();
        note.blocks = vec![Block::new(
            ObjectId(0x1235),
            BlockKind::Paragraph("paragraph ending in newline\n".to_owned()),
        )];
        if with_following_block {
            note.blocks.push(Block::new(
                ObjectId(0x1236),
                BlockKind::Paragraph("following".to_owned()),
            ));
        }

        let decoded = decode_stored(
            &with_crlf_body(&encode_stored(&note)),
            &HostObjectIdSource::new(),
        );
        assert_eq!(
            decoded,
            Ok(note),
            "with following block: {with_following_block}"
        );
    }
}

#[test]
fn stored_decode_rejects_marker_like_line_after_blank_line_boundary() {
    let mut literal_marker = NoteDocument::new(
        ObjectId(0x2234),
        "ambiguous marker".to_owned(),
        Timestamp(2),
    );
    literal_marker.revision = 1;
    literal_marker.blocks.push(Block::new(
        ObjectId(0x2235),
        BlockKind::Paragraph(
            "paragraph text\n\n<!--nagi:block-id=000000000000beef-->\n".to_owned(),
        ),
    ));

    let mut structural_blocks = NoteDocument::new(
        ObjectId(0x2234),
        "ambiguous marker".to_owned(),
        Timestamp(2),
    );
    structural_blocks.revision = 1;
    structural_blocks.blocks = vec![
        Block::new(
            ObjectId(0x2235),
            BlockKind::Paragraph("paragraph text".to_owned()),
        ),
        Block::new(ObjectId(0xbeef), BlockKind::Paragraph(String::new())),
    ];

    let literal_lf = encode_stored(&literal_marker);
    let structural_lf = encode_stored(&structural_blocks);
    for (line_ending, stored, structural) in [
        ("LF", literal_lf.clone(), structural_lf.clone()),
        (
            "CRLF",
            with_crlf_body(&literal_lf),
            with_crlf_body(&structural_lf),
        ),
    ] {
        assert_eq!(stored, structural, "line ending: {line_ending}");
        assert_eq!(
            decode_stored(&stored, &HostObjectIdSource::new()),
            Err(MarkdownError::InvalidFrontMatter),
            "V3 cannot distinguish a literal marker after a blank line from an empty block ({line_ending})"
        );
    }
    assert!(crate::markdown::encode_stored_checked(&literal_marker).is_err());
    assert!(crate::markdown::encode_stored_checked(&structural_blocks).is_err());
}

#[test]
fn stored_decode_rejects_ambiguous_marker_text_and_unrestored_heading_suffixes() {
    let mut literal_marker = NoteDocument::new(ObjectId(0x2234), "ambiguous marker", Timestamp(2));
    literal_marker.revision = 1;
    literal_marker.blocks.push(Block::new(
        ObjectId(0x2235),
        BlockKind::Paragraph(
            "paragraph text\n\n\n<!--nagi:block-id=000000000000beef-->\n".to_owned(),
        ),
    ));

    let mut structural_blocks =
        NoteDocument::new(ObjectId(0x2234), "ambiguous marker", Timestamp(2));
    structural_blocks.revision = 1;
    structural_blocks.blocks = vec![
        Block::new(
            ObjectId(0x2235),
            BlockKind::Paragraph("paragraph text\n".to_owned()),
        ),
        Block::new(ObjectId(0xbeef), BlockKind::Paragraph(String::new())),
    ];

    let literal_bytes = encode_stored(&literal_marker);
    assert_eq!(literal_bytes, encode_stored(&structural_blocks));
    assert_eq!(
        decode_stored(&literal_bytes, &HostObjectIdSource::new()),
        Err(MarkdownError::InvalidFrontMatter),
        "v3 cannot distinguish literal marker text from this empty-block layout"
    );
    assert!(crate::markdown::encode_stored_checked(&literal_marker).is_err());
    assert!(crate::markdown::encode_stored_checked(&structural_blocks).is_err());

    let mut heading = NoteDocument::new(ObjectId(0x2236), "heading suffix", Timestamp(3));
    heading.revision = 1;
    heading.blocks.push(Block::new(
        ObjectId(0x2237),
        BlockKind::Heading {
            level: 1,
            text: "Heading\n".to_owned(),
        },
    ));
    let heading_bytes = encode_stored(&heading);
    assert_eq!(
        decode_stored(&heading_bytes, &HostObjectIdSource::new()),
        Err(MarkdownError::InvalidFrontMatter),
        "legacy fallback must not accept suffixes that were not restored"
    );
    assert!(crate::markdown::encode_stored_checked(&heading).is_err());
}

#[test]
fn legacy_v1_v2_markers_keep_the_retained_reader_behavior() {
    let mut note = fixture();
    note.blocks.push(Block::new(
        ObjectId(0x1236),
        BlockKind::Paragraph("second block".to_owned()),
    ));
    let encoded = encode_stored(&note);
    let first_marker = "<!--nagi:block-id=0000000000001235-->\n";
    let second_marker = "<!--nagi:block-id=0000000000001236-->";
    let (metadata, body) = encoded
        .strip_prefix("---\n")
        .expect("front matter prefix")
        .split_once("\n---\n")
        .expect("front matter end");
    let _ = metadata;
    let missing_marker_body = body.replacen(first_marker, "", 1);
    let duplicate_marker_body =
        body.replacen(second_marker, "<!--nagi:block-id=0000000000001235-->", 1);

    for version in ["1", "2"] {
        for legacy_body in [&missing_marker_body, &duplicate_marker_body] {
            let bytes = legacy_bytes(&encoded, version, legacy_body);
            let old_reader =
                crate::retained_markdown::decode_stored(&bytes, &HostObjectIdSource::new())
                    .expect("retained v1/v2 reader accepted its historical marker behavior");
            let candidate_reader = decode_stored(&bytes, &HostObjectIdSource::new())
                .expect("candidate wrapper preserves the retained legacy behavior");

            assert_eq!(old_reader.blocks.len(), 2);
            assert_eq!(candidate_reader.blocks.len(), 2);
            assert_eq!(
                without_block_ids(&old_reader),
                without_block_ids(&candidate_reader)
            );
            let ids = candidate_reader
                .blocks
                .iter()
                .map(|block| block.id.0)
                .collect::<std::collections::HashSet<_>>();
            assert_eq!(
                ids.len(),
                2,
                "legacy duplicate markers are remapped as before"
            );
        }
    }
}
