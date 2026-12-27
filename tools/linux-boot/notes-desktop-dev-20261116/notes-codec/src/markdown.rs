use crate::domain::{Block, BlockKind, NoteDocument};
use crate::identity::ObjectIdSource;
use nagi_model::ObjectId;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub use crate::retained_markdown::{export_markdown, import_markdown};
pub use crate::retained_markdown::{MarkdownError, StoredNoteError};

const VERSION_2: &str = "nagi-notes-version: 2";
const VERSION_3: &str = "nagi-notes-version: 3";
const DOCUMENT_DIGEST: &str = "document-sha256";

/// Write the retained Notes fields/body with a whole-document corruption check.
/// The checksum field itself is omitted from its input; the version, all other
/// front matter, and the body are included byte-for-byte. This is not authentication.
pub(crate) fn encode_stored(note: &NoteDocument) -> String {
    let retained = crate::retained_markdown::encode_stored(note);
    let (metadata, body) = split_front_matter(&retained)
        .expect("retained Notes encoder always emits valid front matter");
    let metadata = metadata.replacen(VERSION_2, VERSION_3, 1);
    let checksum_input = format!("---\n{metadata}\n---\n{body}");
    let digest = hex(&Sha256::digest(checksum_input.as_bytes()));
    format!("---\n{metadata}\n{DOCUMENT_DIGEST}: {digest}\n---\n{body}")
}

/// Encode only when the current stored Markdown representation can reproduce the
/// exact Notes model. The candidate writer still uses the retained format; this
/// guard prevents an ambiguous value from being reported as durably committed.
pub(crate) fn encode_stored_checked(note: &NoteDocument) -> Result<String, &'static str> {
    let encoded = encode_stored(note);
    let decoded = decode_stored(&encoded, &crate::identity::HostObjectIdSource::new())
        .map_err(|_| "stored Markdown cannot reproduce this Notes document")?;
    if decoded != *note {
        return Err("stored Markdown would change this Notes document");
    }
    Ok(encoded)
}

/// Decode stored Notes. V1 and V2 retain their historical import-like marker
/// behavior; V3 requires a complete, unique marker for every persisted block.
/// New V3 files carry a checksum over the complete serialized document.
pub(crate) fn decode_stored(
    input: &str,
    ids: &dyn ObjectIdSource,
) -> Result<NoteDocument, MarkdownError> {
    let (metadata, body) = split_front_matter(input)?;
    let fields = parse_fields(metadata)?;
    let version = fields
        .get("nagi-notes-version")
        .copied()
        .ok_or(MarkdownError::MissingField("nagi-notes-version"))?;

    let decoder_input = match version {
        "1" => {
            if fields.contains_key("body-byte-length")
                || fields.contains_key("body-sha256")
                || fields.contains_key(DOCUMENT_DIGEST)
            {
                return Err(MarkdownError::BodyIntegrityMismatch);
            }
            input.to_owned()
        }
        "2" => {
            if fields.contains_key(DOCUMENT_DIGEST) {
                // A V3 digest under a V2 header is a version downgrade.
                return Err(MarkdownError::BodyIntegrityMismatch);
            }
            input.to_owned()
        }
        "3" => {
            verify_document_digest(metadata, body, fields.get(DOCUMENT_DIGEST).copied())?;
            as_retained_v2(metadata, body)
        }
        _ => return Err(MarkdownError::UnsupportedVersion),
    };

    let mut note = crate::retained_markdown::decode_stored(&decoder_input, ids)?;
    if version == "3" {
        validate_stored_block_ids(body, &mut note)?;
    }
    Ok(note)
}

fn split_front_matter(input: &str) -> Result<(&str, &str), MarkdownError> {
    let rest = input
        .strip_prefix("---\n")
        .ok_or(MarkdownError::MissingFrontMatter)?;
    let end = rest
        .find("\n---\n")
        .ok_or(MarkdownError::InvalidFrontMatter)?;
    let body_start = end + "\n---\n".len();
    Ok((&rest[..end], &rest[body_start..]))
}

fn parse_fields(metadata: &str) -> Result<HashMap<&str, &str>, MarkdownError> {
    let mut fields = HashMap::new();
    for line in metadata.lines() {
        let (key, value) = line
            .split_once(':')
            .ok_or(MarkdownError::InvalidFrontMatter)?;
        if fields.insert(key.trim(), value.trim()).is_some() {
            return Err(MarkdownError::InvalidFrontMatter);
        }
    }
    Ok(fields)
}

fn verify_document_digest(
    metadata: &str,
    body: &str,
    expected: Option<&str>,
) -> Result<(), MarkdownError> {
    let expected = expected.ok_or(MarkdownError::MissingField(DOCUMENT_DIGEST))?;
    // The stored writer emits LF-only front matter. Preserve the body verbatim,
    // including user text that contains carriage returns.
    if metadata.contains('\r') {
        return Err(MarkdownError::InvalidFrontMatter);
    }
    let without_digest = metadata
        .lines()
        .filter(|line| !line.starts_with("document-sha256:"))
        .collect::<Vec<_>>()
        .join("\n");
    let checksum_input = format!("---\n{without_digest}\n---\n{body}");
    let actual = hex(&Sha256::digest(checksum_input.as_bytes()));
    if expected != actual {
        return Err(MarkdownError::BodyIntegrityMismatch);
    }
    Ok(())
}

fn as_retained_v2(metadata: &str, body: &str) -> String {
    let fields = metadata
        .lines()
        .filter(|line| !line.starts_with("document-sha256:"))
        .map(|line| if line == VERSION_3 { VERSION_2 } else { line })
        .collect::<Vec<_>>()
        .join("\n");
    format!("---\n{fields}\n---\n{body}")
}

fn validate_stored_block_ids(body: &str, note: &mut NoteDocument) -> Result<(), MarkdownError> {
    let mut markers = Vec::new();
    let mut pending: Option<(u64, usize, bool)> = None;
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let content = line.strip_suffix('\n').unwrap_or(line);
        let trimmed = content.trim();
        if trimmed.starts_with("<!--nagi:block-id=") {
            if let Some((id, content_start, crlf_marker_line)) = pending.take() {
                markers.push(StoredBlockMarker {
                    id,
                    has_empty_paragraph_payload: matches!(
                        &body[content_start..offset],
                        "\n\n" | "\r\n\r\n"
                    ),
                    content_start,
                    end: offset,
                    crlf_marker_line,
                });
            }

            let marker = trimmed
                .strip_prefix("<!--nagi:block-id=")
                .and_then(|marker| marker.strip_suffix("-->"))
                .ok_or(MarkdownError::InvalidFrontMatter)?;
            let id = marker
                .split(';')
                .next()
                .ok_or(MarkdownError::InvalidFrontMatter)?;
            if id.len() != 16 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(MarkdownError::InvalidFrontMatter);
            }
            let id = u64::from_str_radix(id, 16).map_err(|_| MarkdownError::InvalidFrontMatter)?;
            pending = Some((id, offset + line.len(), line.ends_with("\r\n")));
        }
        offset += line.len();
    }
    if let Some((id, content_start, crlf_marker_line)) = pending {
        markers.push(StoredBlockMarker {
            id,
            has_empty_paragraph_payload: matches!(&body[content_start..], "\n" | "\r\n"),
            content_start,
            end: body.len(),
            crlf_marker_line,
        });
    }

    let mut seen = HashSet::with_capacity(markers.len());
    let mut parsed_blocks = note.blocks.drain(..).peekable();
    let mut restored = Vec::with_capacity(markers.len());
    let mut restored_paragraph_suffixes = Vec::with_capacity(markers.len());
    let mut previous_raw_segment_ends_in_blank_line = false;
    for marker in markers {
        if !seen.insert(marker.id) {
            return Err(MarkdownError::InvalidFrontMatter);
        }
        match parsed_blocks.peek() {
            Some(block) if block.id.0 == marker.id => {
                let mut block = parsed_blocks.next().expect("peeked block");
                restored_paragraph_suffixes
                    .push(restore_legacy_paragraph_suffix(&mut block, body, &marker));
                restored.push(block);
            }
            // The retained parser skips blank lines. Restore only the exact
            // empty payload emitted for a stored block; other ID mismatches
            // still fail closed.
            _ if marker.has_empty_paragraph_payload => {
                if previous_raw_segment_ends_in_blank_line
                    || matches!(
                        restored.last().map(|block| &block.kind),
                        Some(BlockKind::Paragraph(text))
                            if text.ends_with('\n') || text.ends_with('\r')
                    )
                {
                    // V3 has no escape for a marker-looking user line after a blank-line
                    // boundary. It is byte-identical to this empty-block layout, so reject
                    // rather than silently choosing one interpretation.
                    return Err(MarkdownError::InvalidFrontMatter);
                }
                restored_paragraph_suffixes.push(false);
                restored.push(Block::new(
                    ObjectId(marker.id),
                    BlockKind::Paragraph(String::new()),
                ));
            }
            _ => return Err(MarkdownError::InvalidFrontMatter),
        }
        previous_raw_segment_ends_in_blank_line =
            ends_with_blank_line(&body[marker.content_start..marker.end]);
    }
    if parsed_blocks.next().is_some() {
        return Err(MarkdownError::InvalidFrontMatter);
    }
    drop(parsed_blocks);
    note.blocks = restored;

    let retained = crate::retained_markdown::encode_stored(note);
    let (_, canonical_body) = split_front_matter(&retained)?;
    if !stored_body_matches_reencoded_or_legacy(
        canonical_body,
        body,
        &note.blocks,
        &restored_paragraph_suffixes,
    ) {
        return Err(MarkdownError::InvalidFrontMatter);
    }
    Ok(())
}

fn restore_legacy_paragraph_suffix(
    block: &mut Block,
    body: &str,
    marker: &StoredBlockMarker,
) -> bool {
    let BlockKind::Paragraph(text) = &mut block.kind else {
        return false;
    };
    // `parse_blocks` already treats CRLF as LF. When the marker itself uses
    // CRLF, normalize this segment before recognizing separators; LF marker
    // lines preserve an intentional trailing CR in paragraph text.
    let original_payload = &body[marker.content_start..marker.end];
    let normalized_payload = marker
        .crlf_marker_line
        .then(|| original_payload.replace("\r\n", "\n"));
    let mut payload = normalized_payload.as_deref().unwrap_or(original_payload);
    if marker.end < body.len() {
        let Some(without_separator) = payload.strip_suffix("\n\n") else {
            return false;
        };
        payload = without_separator;
    } else {
        let Some(without_final_newline) = payload.strip_suffix('\n') else {
            return false;
        };
        payload = without_final_newline;
    }
    let content_end = payload.trim_end_matches(['\r', '\n']).len();
    let content = &payload[..content_end];
    if content.replace("\r\n", "\n") == *text {
        let suffix = &payload[content_end..];
        if !suffix.is_empty() {
            text.push_str(suffix);
            return true;
        }
    }
    false
}

fn ends_with_blank_line(value: &str) -> bool {
    fn strip_line_ending(value: &str) -> Option<&str> {
        value
            .strip_suffix("\r\n")
            .or_else(|| value.strip_suffix('\n'))
    }

    strip_line_ending(value).is_some_and(|value| strip_line_ending(value).is_some())
}

fn stored_body_matches_reencoded_or_legacy(
    canonical_body: &str,
    body: &str,
    blocks: &[Block],
    restored_paragraph_suffixes: &[bool],
) -> bool {
    // Preserve only paragraph line endings this decoder restores when the
    // segment matches the checked V3 form. This does not promise compatibility
    // with every byte sequence accepted by the earlier permissive V3 reader.
    // `parse_blocks` drops trailing breaks and normalizes CRLF, so restore a
    // segment only when it differs by extra LF bytes. A missing LF is not
    // accepted: that could mistake a marker-like paragraph line for a block.
    let normalize_crlf = |value: &str| value.replace("\r\n", "\n");
    let canonical_body = normalize_crlf(canonical_body);
    let body = normalize_crlf(body);
    if blocks.is_empty() {
        // A note with no blocks still has the retained writer's final newline,
        // but it has no marker-delimited block segments to align with blocks.
        return body == canonical_body;
    }
    let canonical_segments = stored_body_segments(&canonical_body);
    let segments = stored_body_segments(&body);
    canonical_segments.len() == segments.len()
        && canonical_segments.len() == blocks.len()
        && blocks.len() == restored_paragraph_suffixes.len()
        && canonical_segments
            .iter()
            .zip(segments.iter())
            .enumerate()
            .all(|(index, (canonical, stored))| {
                stored == canonical
                    || (restored_paragraph_suffixes[index]
                        && matches!(&blocks[index].kind, BlockKind::Paragraph(_))
                        && stored.strip_prefix(canonical).is_some_and(|extra| {
                            !extra.is_empty() && extra.bytes().all(|b| b == b'\n')
                        }))
            })
}

fn stored_body_segments(body: &str) -> Vec<&str> {
    let mut starts = Vec::new();
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let content = line.strip_suffix('\n').unwrap_or(line);
        if content.trim().starts_with("<!--nagi:block-id=") {
            starts.push(offset);
        }
        offset += line.len();
    }
    if starts.first().copied() != Some(0) {
        starts.insert(0, 0);
    }
    starts
        .iter()
        .copied()
        .zip(
            starts
                .iter()
                .copied()
                .skip(1)
                .chain(std::iter::once(body.len())),
        )
        .map(|(start, end)| &body[start..end])
        .collect()
}

struct StoredBlockMarker {
    id: u64,
    has_empty_paragraph_payload: bool,
    content_start: usize,
    end: usize,
    crlf_marker_line: bool,
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}
