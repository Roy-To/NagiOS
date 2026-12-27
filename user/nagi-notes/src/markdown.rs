use std::collections::{HashMap, HashSet};
use std::fmt;

use nagi_model::{ObjectId, WorkspaceId};
use sha2::{Digest, Sha256};

use crate::domain::{AlbertReference, Block, BlockKind, NoteDocument, Timestamp};
use crate::identity::ObjectIdSource;
use crate::references::{object_id_from_uri, valid_image_target, valid_web_url};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MarkdownError {
    MissingFrontMatter,
    InvalidFrontMatter,
    MissingField(&'static str),
    InvalidField(&'static str),
    BodyIntegrityMismatch,
    UnsupportedVersion,
}

impl fmt::Display for MarkdownError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingFrontMatter => f.write_str("missing Nagi Notes front matter"),
            Self::InvalidFrontMatter => f.write_str("invalid Nagi Notes front matter"),
            Self::MissingField(field) => write!(f, "missing front matter field: {field}"),
            Self::InvalidField(field) => write!(f, "invalid front matter field: {field}"),
            Self::BodyIntegrityMismatch => f.write_str("stored Notes integrity check failed"),
            Self::UnsupportedVersion => f.write_str("unsupported Nagi Notes file version"),
        }
    }
}

impl std::error::Error for MarkdownError {}

pub type StoredNoteError = MarkdownError;

/// Import portable Markdown. The first level-one heading becomes the note
/// title; other Markdown constructs remain represented as blocks.
pub fn import_markdown(
    id: ObjectId,
    markdown: &str,
    ids: &dyn ObjectIdSource,
    now: Timestamp,
) -> NoteDocument {
    let mut title = None;
    let mut body = Vec::new();
    for line in markdown.lines() {
        if title.is_none() {
            if let Some((_, text)) = heading(line).filter(|(level, _)| *level == 1) {
                title = Some(text.trim().to_owned());
                continue;
            }
        }
        body.push(line);
    }
    NoteDocument {
        id,
        title: title.unwrap_or_else(|| "Untitled".to_owned()),
        blocks: parse_blocks(&body.join("\n"), ids),
        created_at: now,
        updated_at: now,
        revision: 0,
        workspace_id: None,
        workspace_ids: Vec::new(),
        tags: Vec::new(),
        deleted: false,
    }
}

/// Export ordinary Markdown without Nagi's persistence metadata or block IDs.
pub fn export_markdown(note: &NoteDocument) -> String {
    let title = note.title.lines().collect::<Vec<_>>().join(" ");
    let body = render_blocks(&note.blocks, false);
    if body.is_empty() {
        format!("# {title}\n")
    } else {
        format!("# {title}\n\n{body}\n")
    }
}

const VERSION_1: &str = "nagi-notes-version: 1";
const VERSION_2: &str = "nagi-notes-version: 2";
const VERSION_3: &str = "nagi-notes-version: 3";
const BODY_LENGTH: &str = "body-byte-length";
const BODY_DIGEST: &str = "body-sha256";
const DOCUMENT_DIGEST: &str = "document-sha256";

/// Encode the C1 reserved Notes object format. Version 3 protects the full
/// document metadata and body; v1/v2 remain readable for existing profile data.
pub(crate) fn encode_stored(note: &NoteDocument) -> String {
    let retained = encode_stored_v1(note);
    let (metadata, body) = split_front_matter(&retained)
        .expect("retained Notes encoder always emits valid front matter");
    let metadata = metadata.replacen(VERSION_1, VERSION_2, 1);
    let body_hash = hex(&Sha256::digest(body.as_bytes()));
    let metadata = format!(
        "{metadata}\n{BODY_LENGTH}: {}\n{BODY_DIGEST}: {body_hash}",
        body.len()
    );
    let metadata = metadata.replacen(VERSION_2, VERSION_3, 1);
    let checksum_input = format!("---\n{metadata}\n---\n{body}");
    let document_hash = hex(&Sha256::digest(checksum_input.as_bytes()));
    format!("---\n{metadata}\n{DOCUMENT_DIGEST}: {document_hash}\n---\n{body}")
}

/// Refuse to persist a value that the canonical stored representation cannot
/// reproduce exactly. The digest detects accidental corruption, not forgery.
pub(crate) fn encode_stored_checked(note: &NoteDocument) -> Result<String, &'static str> {
    let encoded = encode_stored(note);
    let decoded = decode_stored(&encoded, &crate::identity::HostObjectIdSource::new())
        .map_err(|_| "stored Markdown cannot reproduce this Notes document")?;
    if decoded != *note {
        return Err("stored Markdown would change this Notes document");
    }
    Ok(encoded)
}

#[cfg(test)]
thread_local! {
    /// How many stored notes this thread has decoded, so a test can bound the
    /// work of one storage operation without measuring time.
    pub(crate) static STORED_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn decode_stored(
    input: &str,
    ids: &dyn ObjectIdSource,
) -> Result<NoteDocument, MarkdownError> {
    #[cfg(test)]
    STORED_DECODES.set(STORED_DECODES.get() + 1);
    let (metadata, body) = split_front_matter(input)?;
    let fields = parse_fields(metadata)?;
    let version = fields
        .get("nagi-notes-version")
        .copied()
        .ok_or(MarkdownError::MissingField("nagi-notes-version"))?;

    match version {
        "1" => {
            if fields.contains_key(BODY_LENGTH)
                || fields.contains_key(BODY_DIGEST)
                || fields.contains_key(DOCUMENT_DIGEST)
            {
                return Err(MarkdownError::BodyIntegrityMismatch);
            }
            decode_stored_v1(input, ids)
        }
        "2" => {
            if fields.contains_key(DOCUMENT_DIGEST) {
                return Err(MarkdownError::BodyIntegrityMismatch);
            }
            verify_body_integrity(body, &fields)?;
            decode_stored_v1(&as_v1(metadata, body), ids)
        }
        "3" => {
            verify_document_digest(metadata, body, fields.get(DOCUMENT_DIGEST).copied())?;
            verify_body_integrity(body, &fields)?;
            let mut note = decode_stored_v1(&as_v1(metadata, body), ids)?;
            validate_stored_block_ids(body, &mut note)?;
            Ok(note)
        }
        _ => Err(MarkdownError::UnsupportedVersion),
    }
}

pub(crate) fn encode_stored_v1(note: &NoteDocument) -> String {
    let workspace = note
        .workspace_id
        .map(|id| format!("{:016x}", id.0))
        .unwrap_or_else(|| "-".to_owned());
    format!(
        "---\n\
         nagi-notes-version: 1\n\
         object-id: {:016x}\n\
         title: \"{}\"\n\
         created-at-ms: {}\n\
         updated-at-ms: {}\n\
         revision: {}\n\
         workspace-id: {}\n\
         workspace-ids: {}\n\
         tags: {}\n\
         deleted: {}\n\
         ---\n\
         {}\n",
        note.id.0,
        escape_yaml(&note.title),
        note.created_at.0,
        note.updated_at.0,
        note.revision,
        workspace,
        encode_string_list(
            &note
                .workspace_ids
                .iter()
                .map(|id| format!("{:016x}", id.0))
                .collect::<Vec<_>>()
        ),
        encode_string_list(&note.tags),
        note.deleted,
        render_blocks(&note.blocks, true)
    )
}

pub(crate) fn decode_stored_v1(
    input: &str,
    ids: &dyn ObjectIdSource,
) -> Result<NoteDocument, MarkdownError> {
    let (metadata, body) = split_front_matter(input)?;
    let mut fields = HashMap::<&str, &str>::new();
    for line in metadata.lines() {
        let (key, value) = line
            .split_once(':')
            .ok_or(MarkdownError::InvalidFrontMatter)?;
        if fields.insert(key.trim(), value.trim()).is_some() {
            return Err(MarkdownError::InvalidFrontMatter);
        }
    }
    let field = |name: &'static str| {
        fields
            .get(name)
            .copied()
            .ok_or(MarkdownError::MissingField(name))
    };
    if field("nagi-notes-version")? != "1" {
        return Err(MarkdownError::UnsupportedVersion);
    }
    let id = parse_id(field("object-id")?).ok_or(MarkdownError::InvalidField("object-id"))?;
    let title = unescape_yaml(field("title")?).ok_or(MarkdownError::InvalidField("title"))?;
    let created_at = parse_u64(field("created-at-ms")?, "created-at-ms")?;
    let updated_at = parse_u64(field("updated-at-ms")?, "updated-at-ms")?;
    let revision = parse_u64(field("revision")?, "revision")?;
    if revision == 0 {
        return Err(MarkdownError::InvalidField("revision"));
    }
    let workspace_value = field("workspace-id")?;
    let workspace_id = if workspace_value == "-" {
        None
    } else {
        Some(WorkspaceId(
            parse_id(workspace_value)
                .ok_or(MarkdownError::InvalidField("workspace-id"))?
                .0,
        ))
    };
    let workspace_ids = decode_string_list(field("workspace-ids")?)
        .ok_or(MarkdownError::InvalidField("workspace-ids"))?
        .into_iter()
        .map(|value| {
            parse_id(&value)
                .map(|id| WorkspaceId(id.0))
                .ok_or(MarkdownError::InvalidField("workspace-ids"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let tags = decode_string_list(field("tags")?).ok_or(MarkdownError::InvalidField("tags"))?;
    let deleted = match field("deleted")? {
        "true" => true,
        "false" => false,
        _ => return Err(MarkdownError::InvalidField("deleted")),
    };
    Ok(NoteDocument {
        id,
        title,
        blocks: parse_blocks(body, ids),
        created_at: Timestamp(created_at),
        updated_at: Timestamp(updated_at),
        revision,
        workspace_id,
        workspace_ids,
        tags,
        deleted,
    })
}

fn split_front_matter(input: &str) -> Result<(&str, &str), MarkdownError> {
    let input = input
        .strip_prefix("---\n")
        .ok_or(MarkdownError::MissingFrontMatter)?;
    let end = input
        .find("\n---\n")
        .ok_or(MarkdownError::InvalidFrontMatter)?;
    let body_start = end + "\n---\n".len();
    Ok((&input[..end], &input[body_start..]))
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

fn verify_body_integrity(body: &str, fields: &HashMap<&str, &str>) -> Result<(), MarkdownError> {
    let expected_length = fields
        .get(BODY_LENGTH)
        .copied()
        .ok_or(MarkdownError::MissingField(BODY_LENGTH))?
        .parse::<usize>()
        .map_err(|_| MarkdownError::InvalidField(BODY_LENGTH))?;
    let expected_hash = fields
        .get(BODY_DIGEST)
        .copied()
        .ok_or(MarkdownError::MissingField(BODY_DIGEST))?;
    let actual_hash = hex(&Sha256::digest(body.as_bytes()));
    if expected_length != body.len() || expected_hash != actual_hash {
        return Err(MarkdownError::BodyIntegrityMismatch);
    }
    Ok(())
}

fn verify_document_digest(
    metadata: &str,
    body: &str,
    expected: Option<&str>,
) -> Result<(), MarkdownError> {
    let expected = expected.ok_or(MarkdownError::MissingField(DOCUMENT_DIGEST))?;
    if metadata.contains('\r') {
        return Err(MarkdownError::InvalidFrontMatter);
    }
    let without_digest = metadata
        .lines()
        .filter(|line| !line.starts_with("document-sha256:"))
        .collect::<Vec<_>>()
        .join("\n");
    let checksum_input = format!("---\n{without_digest}\n---\n{body}");
    if expected != hex(&Sha256::digest(checksum_input.as_bytes())) {
        return Err(MarkdownError::BodyIntegrityMismatch);
    }
    Ok(())
}

fn as_v1(metadata: &str, body: &str) -> String {
    let fields = metadata
        .lines()
        .filter(|line| {
            !line.starts_with("body-byte-length:")
                && !line.starts_with("body-sha256:")
                && !line.starts_with("document-sha256:")
        })
        .map(|line| {
            if line == VERSION_2 || line == VERSION_3 {
                VERSION_1
            } else {
                line
            }
        })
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

    let canonical = encode_stored_v1(note);
    let (_, canonical_body) = split_front_matter(&canonical)?;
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

fn parse_u64(value: &str, field: &'static str) -> Result<u64, MarkdownError> {
    value
        .parse()
        .map_err(|_| MarkdownError::InvalidField(field))
}

fn parse_id(value: &str) -> Option<ObjectId> {
    if value.len() != 16 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(value, 16).ok().map(ObjectId)
}

fn escape_yaml(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn encode_string_list(values: &[String]) -> String {
    if values.is_empty() {
        return "[]".to_owned();
    }
    let encoded = values
        .iter()
        .map(|value| format!("\"{}\"", escape_yaml(value)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{encoded}]")
}

fn decode_string_list(input: &str) -> Option<Vec<String>> {
    let mut input = input.strip_prefix('[')?.strip_suffix(']')?.trim();
    let mut values = Vec::new();
    while !input.is_empty() {
        let end = quoted_string_end(input)?;
        values.push(unescape_yaml(&input[..end])?);
        input = input[end..].trim_start();
        if input.is_empty() {
            break;
        }
        input = input.strip_prefix(',')?.trim_start();
    }
    Some(values)
}

fn quoted_string_end(input: &str) -> Option<usize> {
    if !input.starts_with('"') {
        return None;
    }
    let mut escaped = false;
    for (index, character) in input.char_indices().skip(1) {
        if escaped {
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == '"' {
            return Some(index + character.len_utf8());
        }
    }
    None
}

fn unescape_yaml(value: &str) -> Option<String> {
    let value = value.strip_prefix('"')?.strip_suffix('"')?;
    let mut output = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        output.push(match characters.next()? {
            '\\' => '\\',
            '"' => '"',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            _ => return None,
        });
    }
    Some(output)
}

fn render_blocks(blocks: &[Block], include_ids: bool) -> String {
    let mut output = String::new();
    for (index, block) in blocks.iter().enumerate() {
        if index > 0 {
            output.push_str("\n\n");
        }
        if include_ids {
            if let BlockKind::AlbertReference(reference) = &block.kind {
                output.push_str(&format!(
                    "<!--nagi:block-id={:016x};albert-page={:016x};albert-title={};albert-url={};albert-selection={}-->\n",
                    block.id.0,
                    reference.page_id.0,
                    hex_encode(reference.title.as_bytes()),
                    hex_encode(reference.url.as_bytes()),
                    reference
                        .selection
                        .as_deref()
                        .map(|selection| hex_encode(selection.as_bytes()))
                        .unwrap_or_else(|| "-".to_owned()),
                ));
            } else {
                output.push_str(&format!("<!--nagi:block-id={:016x}-->\n", block.id.0));
            }
        }
        render_block(&mut output, &block.kind);
    }
    output
}

fn render_block(output: &mut String, block: &BlockKind) {
    match block {
        BlockKind::Heading { level, text } => {
            let level = (*level).clamp(1, 6);
            output.push_str(&"#".repeat(level as usize));
            output.push(' ');
            output.push_str(text);
        }
        BlockKind::Paragraph(text) => output.push_str(text),
        BlockKind::Checklist { text, completed } => {
            output.push_str(if *completed { "- [x] " } else { "- [ ] " });
            output.push_str(text);
        }
        BlockKind::Code { language, text } => {
            let marker = fence_for(text);
            output.push_str(&marker);
            if let Some(language) = language {
                output.push_str(language);
            }
            output.push('\n');
            output.push_str(text);
            // Also after a line break, which is then a blank line of the text.
            output.push('\n');
            output.push_str(&marker);
        }
        BlockKind::Quote(text) => {
            // `split` keeps blank lines at the end, which `lines` drops.
            for (index, line) in text.split('\n').enumerate() {
                if index > 0 {
                    output.push('\n');
                }
                output.push_str("> ");
                output.push_str(line);
            }
        }
        BlockKind::ImageReference { alt, target } => {
            output.push_str("![");
            output.push_str(alt);
            output.push_str("](");
            output.push_str(target);
            output.push(')');
        }
        BlockKind::FileReference { label, object_id } => {
            output.push('[');
            output.push_str(label);
            output.push_str("](nagi-object://");
            output.push_str(&format!("{:016x}", object_id.0));
            output.push(')');
        }
        BlockKind::WebReference { title, url } => {
            output.push('[');
            output.push_str(title);
            output.push_str("](");
            output.push_str(url);
            output.push(')');
        }
        BlockKind::AlbertReference(reference) => {
            output.push('[');
            output.push_str(&reference.title);
            output.push_str("](");
            output.push_str(&reference.url);
            output.push(')');
            if let Some(selection) = &reference.selection {
                for line in selection.lines() {
                    output.push_str("\n> ");
                    output.push_str(line);
                }
                if selection.is_empty() {
                    output.push_str("\n>");
                }
            }
        }
        BlockKind::Table { rows } => {
            let width = rows.iter().map(Vec::len).max().unwrap_or(0);
            for (index, row) in rows.iter().enumerate() {
                if index > 0 {
                    output.push('\n');
                }
                render_table_row(output, row, width);
                if index == 0 {
                    output.push('\n');
                    output.push('|');
                    for _ in 0..width {
                        output.push_str(" --- |");
                    }
                }
            }
        }
        BlockKind::Callout { kind, text } => {
            let mut lines = text.split('\n');
            output.push_str("> [!");
            output.push_str(kind);
            output.push_str("] ");
            output.push_str(lines.next().unwrap_or_default());
            for line in lines {
                output.push_str("\n> ");
                output.push_str(line);
            }
        }
    }
}

fn render_table_row(output: &mut String, row: &[String], width: usize) {
    output.push('|');
    for index in 0..width {
        output.push(' ');
        if let Some(cell) = row.get(index) {
            output.push_str(&cell.replace('|', "\\|"));
        }
        output.push_str(" |");
    }
}

fn fence_for(text: &str) -> String {
    let longest = text
        .split(|character| character != '\x60')
        .map(str::len)
        .max()
        .unwrap_or(0);
    "\x60".repeat(longest.max(2) + 1)
}

fn parse_blocks(markdown: &str, ids: &dyn ObjectIdSource) -> Vec<Block> {
    let lines = markdown.lines().collect::<Vec<_>>();
    let mut output = Vec::new();
    let mut seen = HashSet::new();
    let mut pending_marker = None;
    let mut index = 0;

    while index < lines.len() {
        let line = lines[index].trim_end_matches('\r');
        if line.trim().is_empty() {
            index += 1;
            continue;
        }
        if let Some(marker) = block_marker(line) {
            pending_marker = Some(marker);
            index += 1;
            continue;
        }

        let albert_reference = pending_marker
            .as_ref()
            .and_then(|marker: &BlockMarker| marker.albert_reference.clone());
        let kind = if let Some(reference) = albert_reference {
            index += 1;
            if reference.selection.is_some() {
                while index < lines.len()
                    && lines[index]
                        .trim_end_matches('\r')
                        .trim_start()
                        .starts_with('>')
                {
                    index += 1;
                }
            }
            BlockKind::AlbertReference(reference)
        } else if let Some((level, text)) = heading(line) {
            index += 1;
            BlockKind::Heading { level, text }
        } else if let Some((marker, language)) = opening_fence(line) {
            index += 1;
            let mut code = Vec::new();
            while index < lines.len() && !closes_fence(lines[index], &marker) {
                code.push(lines[index].trim_end_matches('\r'));
                index += 1;
            }
            if index < lines.len() {
                index += 1;
            }
            BlockKind::Code {
                language,
                text: code.join("\n"),
            }
        } else if is_table_start(&lines, index) {
            let mut rows = vec![parse_table_row(lines[index])];
            index += 2;
            while index < lines.len() && lines[index].trim_start().starts_with('|') {
                rows.push(parse_table_row(lines[index]));
                index += 1;
            }
            BlockKind::Table { rows }
        } else if let Some((text, completed)) = checklist(line) {
            index += 1;
            BlockKind::Checklist { text, completed }
        } else if let Some((alt, target)) = image_reference(line) {
            index += 1;
            if valid_image_target(&target) {
                BlockKind::ImageReference { alt, target }
            } else {
                BlockKind::Paragraph(line.to_owned())
            }
        } else if let Some((label, target)) = markdown_link(line) {
            index += 1;
            if let Some(object_id) = object_id_from_uri(&target) {
                BlockKind::FileReference { label, object_id }
            } else if valid_web_url(&target) {
                BlockKind::WebReference {
                    title: label,
                    url: target,
                }
            } else {
                BlockKind::Paragraph(line.to_owned())
            }
        } else if line.trim_start().starts_with('>') {
            let mut quote_lines = Vec::new();
            while index < lines.len() && lines[index].trim_start().starts_with('>') {
                let trimmed = lines[index].trim_end_matches('\r').trim_start();
                let quoted = trimmed
                    .strip_prefix('>')
                    .unwrap_or_default()
                    .strip_prefix(' ')
                    .unwrap_or_else(|| trimmed.strip_prefix('>').unwrap_or_default());
                quote_lines.push(quoted);
                index += 1;
            }
            let text = quote_lines.join("\n");
            if let Some((kind, text)) = parse_callout(&text) {
                BlockKind::Callout { kind, text }
            } else {
                BlockKind::Quote(text)
            }
        } else {
            let mut paragraph = vec![line];
            index += 1;
            while index < lines.len()
                && !lines[index].trim().is_empty()
                && !starts_block(&lines, index)
            {
                paragraph.push(lines[index].trim_end_matches('\r'));
                index += 1;
            }
            BlockKind::Paragraph(paragraph.join("\n"))
        };

        let id = pending_marker
            .take()
            .map(|marker| marker.id)
            .unwrap_or_else(|| ids.next_object_id());
        let id = if seen.insert(id.0) {
            id
        } else {
            let mut replacement = ids.next_object_id();
            while !seen.insert(replacement.0) {
                replacement = ids.next_object_id();
            }
            replacement
        };
        output.push(Block::new(id, kind));
    }
    output
}

fn starts_block(lines: &[&str], index: usize) -> bool {
    let line = lines[index].trim_end_matches('\r');
    heading(line).is_some()
        || opening_fence(line).is_some()
        || checklist(line).is_some()
        || image_reference(line).is_some()
        || markdown_link(line).is_some()
        || line.trim_start().starts_with('>')
        || is_table_start(lines, index)
        || block_marker(line).is_some()
}

fn heading(line: &str) -> Option<(u8, String)> {
    let prefix_len = line.bytes().take_while(|byte| *byte == b'#').count();
    if prefix_len == 0 || prefix_len > 6 || line.as_bytes().get(prefix_len) != Some(&b' ') {
        return None;
    }
    Some((
        prefix_len as u8,
        line[prefix_len + 1..].trim_end().to_owned(),
    ))
}

fn checklist(line: &str) -> Option<(String, bool)> {
    let line = line.trim_start();
    if let Some(text) = line.strip_prefix("- [ ] ") {
        Some((text.to_owned(), false))
    } else {
        line.strip_prefix("- [x] ")
            .or_else(|| line.strip_prefix("- [X] "))
            .map(|text| (text.to_owned(), true))
    }
}

fn opening_fence(line: &str) -> Option<(String, Option<String>)> {
    let trimmed = line.trim_start();
    let marker = trimmed.chars().next()?;
    if marker != '\x60' && marker != '~' {
        return None;
    }
    let count = trimmed
        .chars()
        .take_while(|character| *character == marker)
        .count();
    if count < 3 {
        return None;
    }
    let language = trimmed[count..].trim();
    Some((
        marker.to_string().repeat(count),
        (!language.is_empty()).then(|| language.to_owned()),
    ))
}

fn closes_fence(line: &str, marker: &str) -> bool {
    let trimmed = line.trim_start();
    let expected = marker.chars().next().unwrap_or('\x60');
    let count = trimmed
        .chars()
        .take_while(|character| *character == expected)
        .count();
    count >= marker.len() && trimmed[count..].trim().is_empty()
}

fn is_table_start(lines: &[&str], index: usize) -> bool {
    if index + 1 >= lines.len() || !lines[index].trim_start().starts_with('|') {
        return false;
    }
    let cells = parse_table_row(lines[index + 1]);
    !cells.is_empty()
        && cells.iter().all(|cell| {
            let cell = cell.trim_matches(':').trim();
            !cell.is_empty() && cell.chars().all(|character| character == '-')
        })
}

/// Splits a row at each `|`, except those that `render_table_row` marked as text
/// with a backslash. It marks nothing else, so other backslashes stay.
fn parse_table_row(line: &str) -> Vec<String> {
    let mut cells = vec![String::new()];
    for character in line.trim().trim_start_matches('|').chars() {
        let cell = cells.last_mut().expect("a row has a cell");
        if character != '|' {
            cell.push(character);
        } else if cell.ends_with('\\') {
            cell.pop();
            cell.push('|');
        } else {
            cells.push(String::new());
        }
    }
    // The bars that close the row start no cells.
    while cells.len() > 1 && cells.last().is_some_and(String::is_empty) {
        cells.pop();
    }
    cells.iter().map(|cell| cell.trim().to_owned()).collect()
}

fn image_reference(line: &str) -> Option<(String, String)> {
    let link = line.strip_prefix("![")?;
    let end = link.find("](")?;
    let target = link[end + 2..].strip_suffix(')')?;
    Some((link[..end].to_owned(), target.to_owned()))
}

fn markdown_link(line: &str) -> Option<(String, String)> {
    if line.starts_with("![") {
        return None;
    }
    let link = line.strip_prefix('[')?;
    let end = link.find("](")?;
    let target = link[end + 2..].strip_suffix(')')?;
    Some((link[..end].to_owned(), target.to_owned()))
}

/// The kind and text of a quote whose first line starts with `[!kind]`.
fn parse_callout(text: &str) -> Option<(String, String)> {
    let (first, rest) = match text.split_once('\n') {
        Some((first, rest)) => (first, Some(rest)),
        None => (text, None),
    };
    let (kind, first) = first.strip_prefix("[!")?.split_once(']')?;
    let mut text = first.trim_start().to_owned();
    if let Some(rest) = rest {
        text.push('\n');
        text.push_str(rest);
    }
    Some((kind.to_owned(), text))
}

#[derive(Clone, Debug)]
struct BlockMarker {
    id: ObjectId,
    albert_reference: Option<AlbertReference>,
}

fn block_marker(line: &str) -> Option<BlockMarker> {
    let marker = line
        .trim()
        .strip_prefix("<!--nagi:block-id=")?
        .strip_suffix("-->")?;
    let Some((id, metadata)) = marker.split_once(';') else {
        return Some(BlockMarker {
            id: parse_id(marker)?,
            albert_reference: None,
        });
    };
    let id = parse_id(id)?;
    let mut fields = metadata.split(';');
    let page_id = parse_id(fields.next()?.strip_prefix("albert-page=")?)?;
    let title = hex_decode_utf8(fields.next()?.strip_prefix("albert-title=")?)?;
    let url = hex_decode_utf8(fields.next()?.strip_prefix("albert-url=")?)?;
    let selection_value = fields.next()?.strip_prefix("albert-selection=")?;
    let selection = if selection_value == "-" {
        None
    } else {
        Some(hex_decode_utf8(selection_value)?)
    };
    if fields.next().is_some() {
        return None;
    }
    Some(BlockMarker {
        id,
        albert_reference: Some(AlbertReference {
            page_id,
            title,
            url,
            selection,
        }),
    })
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn hex_decode_utf8(value: &str) -> Option<String> {
    if value.len() % 2 != 0 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let bytes = value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let high = (pair[0] as char).to_digit(16)? as u8;
            let low = (pair[1] as char).to_digit(16)? as u8;
            Some((high << 4) | low)
        })
        .collect::<Option<Vec<_>>>()?;
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod stored_integrity_tests {
    use super::*;
    use crate::identity::HostObjectIdSource;

    fn fixture() -> NoteDocument {
        let mut note =
            NoteDocument::new(ObjectId(0x1234), "integrity title".to_owned(), Timestamp(1));
        note.revision = 1;
        note.blocks.push(Block::new(
            ObjectId(0x1235),
            BlockKind::Paragraph("integrity body".to_owned()),
        ));
        note
    }

    fn legacy_bytes(stored: &str, version: &str) -> String {
        let (metadata, body) = split_front_matter(stored).unwrap();
        let fields = metadata
            .lines()
            .filter(|line| !line.starts_with("document-sha256:"))
            .map(|line| {
                if line.starts_with("nagi-notes-version:") {
                    format!("nagi-notes-version: {version}")
                } else if version == "1"
                    && (line.starts_with("body-byte-length:") || line.starts_with("body-sha256:"))
                {
                    String::new()
                } else {
                    line.to_owned()
                }
            })
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        format!("---\n{fields}\n---\n{body}")
    }

    fn refresh_v3_integrity(stored: &str) -> String {
        let (metadata, body) = split_front_matter(stored).unwrap();
        let body_hash = hex(&Sha256::digest(body.as_bytes()));
        let mut fields = metadata
            .lines()
            .filter(|line| !line.starts_with("document-sha256:"))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        for line in &mut fields {
            if line.starts_with("body-byte-length:") {
                *line = format!("body-byte-length: {}", body.len());
            } else if line.starts_with("body-sha256:") {
                *line = format!("body-sha256: {body_hash}");
            }
        }
        let base_metadata = fields.join("\n");
        let base = format!("---\n{base_metadata}\n---\n{body}");
        let document_hash = hex(&Sha256::digest(base.as_bytes()));
        format!("---\n{base_metadata}\ndocument-sha256: {document_hash}\n---\n{body}")
    }

    fn with_crlf_body(stored: &str) -> String {
        let (metadata, body) = split_front_matter(stored).unwrap();
        refresh_v3_integrity(&format!(
            "---\n{metadata}\n---\n{}",
            body.replace('\n', "\r\n")
        ))
    }

    #[test]
    fn new_stored_notes_use_v3_and_detect_metadata_or_body_corruption() {
        let note = fixture();
        let encoded = encode_stored(&note);
        assert!(encoded.starts_with("---\nnagi-notes-version: 3\n"));
        assert!(encoded.contains("body-sha256: "));
        assert!(encoded.contains("document-sha256: "));
        assert_eq!(
            decode_stored(&encoded, &HostObjectIdSource::new()).unwrap(),
            note
        );

        let changed_title = encoded.replace("integrity title", "integrity titlE");
        assert_eq!(
            decode_stored(&changed_title, &HostObjectIdSource::new()),
            Err(MarkdownError::BodyIntegrityMismatch)
        );
        let changed_body = encoded.replace("integrity body", "integrity bodY");
        assert_eq!(
            decode_stored(&changed_body, &HostObjectIdSource::new()),
            Err(MarkdownError::BodyIntegrityMismatch)
        );
    }

    #[test]
    fn existing_v1_and_v2_profile_documents_remain_readable() {
        let note = fixture();
        let v3 = encode_stored(&note);
        for version in ["1", "2"] {
            let legacy = legacy_bytes(&v3, version);
            assert_eq!(
                decode_stored(&legacy, &HostObjectIdSource::new()).unwrap(),
                note,
                "version {version}"
            );
        }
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
                let decoded =
                    decode_stored(&stored, &HostObjectIdSource::new()).unwrap_or_else(|error| {
                        panic!("legacy v3 body was rejected: {text:?}: {error}")
                    });
                assert_eq!(decoded, note);
                assert!(encode_stored_checked(&note).is_ok());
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

            let crlf_document = with_crlf_body(&encode_stored(&note));
            assert_eq!(
                decode_stored(&crlf_document, &HostObjectIdSource::new()),
                Ok(note),
                "with following block: {with_following_block}"
            );
        }
    }

    #[test]
    fn v3_rejects_marker_like_line_after_blank_line_boundary() {
        let mut literal_marker =
            NoteDocument::new(ObjectId(0x2234), "ambiguous marker", Timestamp(2));
        literal_marker.revision = 1;
        literal_marker.blocks.push(Block::new(
            ObjectId(0x2235),
            BlockKind::Paragraph(
                "paragraph text\n\n<!--nagi:block-id=000000000000beef-->\n".to_owned(),
            ),
        ));

        let mut structural_blocks =
            NoteDocument::new(ObjectId(0x2234), "ambiguous marker", Timestamp(2));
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
        assert!(encode_stored_checked(&literal_marker).is_err());
        assert!(encode_stored_checked(&structural_blocks).is_err());
    }

    #[test]
    fn v3_rejects_ambiguous_marker_text_and_unrestored_heading_suffixes() {
        let mut literal_marker =
            NoteDocument::new(ObjectId(0x2234), "ambiguous marker", Timestamp(2));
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
        assert!(encode_stored_checked(&literal_marker).is_err());
        assert!(encode_stored_checked(&structural_blocks).is_err());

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
        assert!(encode_stored_checked(&heading).is_err());
    }

    #[test]
    fn v3_rejects_missing_duplicate_and_embedded_block_ids_even_with_recomputed_digests() {
        let mut note = fixture();
        note.blocks.push(Block::new(
            ObjectId(0x1236),
            BlockKind::Paragraph("second block".to_owned()),
        ));
        let encoded = encode_stored(&note);
        let first_marker = "<!--nagi:block-id=0000000000001235-->\n";
        let missing = refresh_v3_integrity(&encoded.replacen(first_marker, "", 1));
        assert_eq!(
            decode_stored(&missing, &HostObjectIdSource::new()),
            Err(MarkdownError::InvalidFrontMatter)
        );

        let duplicate = refresh_v3_integrity(&encoded.replacen(
            "<!--nagi:block-id=0000000000001236-->",
            "<!--nagi:block-id=0000000000001235-->",
            1,
        ));
        assert_eq!(
            decode_stored(&duplicate, &HostObjectIdSource::new()),
            Err(MarkdownError::InvalidFrontMatter)
        );

        let mut marker_text = NoteDocument::new(
            ObjectId(0x2234),
            "marker-looking paragraph".to_owned(),
            Timestamp(2),
        );
        marker_text.revision = 1;
        marker_text.blocks.push(Block::new(
            ObjectId(0x2235),
            BlockKind::Paragraph(
                "paragraph text\n<!--nagi:block-id=000000000000beef-->\n".to_owned(),
            ),
        ));
        let marker_line_as_text = encode_stored(&marker_text);
        let marker_line_decode = decode_stored(&marker_line_as_text, &HostObjectIdSource::new());
        assert_eq!(
            marker_line_decode,
            Err(MarkdownError::InvalidFrontMatter),
            "marker-like user text must not become a synthetic empty block"
        );
    }
}
