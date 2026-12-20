//! Markdown and plain-text conversion for the host-only Writer core. Unsupported
//! syntax stays visible and produces warnings. Ordered-list interpretation is
//! isolated in ordered_lists; the public document model remains flat.
mod ordered_lists;
use crate::*;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Markdown,
    PlainText,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WarningKind {
    UnsupportedSyntax,
    UnclosedFence,
    NativeMetadata,
    UnsupportedBlock,
    StructuralLoss,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnsupportedWarning {
    pub kind: WarningKind,
    pub line: Option<usize>,
    pub object: Option<ObjectId>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportResult {
    pub document: Document,
    pub warnings: Vec<UnsupportedWarning>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportResult {
    pub text: String,
    pub warnings: Vec<UnsupportedWarning>,
}
fn warn(kind: WarningKind, line: Option<usize>, object: Option<ObjectId>) -> UnsupportedWarning {
    UnsupportedWarning { kind, line, object }
}
fn fence(line: &str) -> Option<(char, usize, &str)> {
    let c = line.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let count = line.chars().take_while(|ch| *ch == c).count();
    (count >= 3).then(|| (c, count, &line[count..]))
}
fn opening_fence(line: &str) -> Option<(char, usize, &str)> {
    fence(line).filter(|(delimiter, _, info)| *delimiter != '`' || !info.contains('`'))
}
fn unordered_item(line: &str) -> Option<&str> {
    line.strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("+ "))
}
fn heading(line: &str) -> Option<(u8, &str)> {
    let n = line.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&n) {
        line[n..].strip_prefix(' ').map(|t| (n as u8, t))
    } else {
        None
    }
}
fn contains_unescaped(line: &str, markers: &str) -> bool {
    let mut escaped = false;
    for c in line.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
            continue;
        }
        if markers.contains(c) {
            return true;
        }
    }
    false
}
fn unsupported(line: &str) -> bool {
    // Subset is block-only; inline styling/links, HTML, images, tables,
    // indented/nested blocks, setext headings and thematic breaks are literal.
    contains_unescaped(line, "[]<>|*_`")
        || line.starts_with(' ')
        || line.starts_with('\t')
        || matches!(line, "---" | "===" | "***")
        || line.ends_with("  ")
        || line.ends_with('\\')
}
fn unescape(text: &str) -> String {
    let mut result = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(|c| c.is_ascii_punctuation()) {
            result.push(chars.next().expect("peeked character"));
        } else {
            result.push(c);
        }
    }
    result
}
fn escape(text: &str) -> String {
    let mut result = String::new();
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            result.push('\\');
        }
        result.push(c);
    }
    result
}
/// IDs come from an injected platform allocator. Fresh text imports create a
/// fresh document; text formats do not carry stable native identity/history.
pub fn import(
    format: Format,
    text: &str,
    id: DocumentId,
    mut next_id: impl FnMut() -> Result<ObjectId, Error>,
    limits: Limits,
    _provenance: Provenance,
) -> Result<ImportResult, Error> {
    if text.len() > limits.max_bytes {
        return Err(Error::LimitExceeded);
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let section = next_id()?;
    let mut document = Document::new(id, RevisionId(1), String::new())?;
    document.issue(section)?;
    document.sections.push(Section {
        id: section,
        title: String::new(),
        blocks: vec![],
    });
    let mut warnings = vec![];
    let mut i = 0;
    while i < lines.len() {
        if lines[i].is_empty() {
            i += 1;
            continue;
        }
        if document.issued_ids.len() >= limits.max_objects {
            return Err(Error::LimitExceeded);
        }
        let start = i;
        let line = lines[i];
        let kind;
        if format == Format::PlainText {
            while i < lines.len() && !lines[i].is_empty() {
                i += 1;
            }
            kind = BlockKind::Paragraph(lines[start..i].join("\n"));
        } else if let Some((c, n, language)) = opening_fence(line) {
            i += 1;
            let content = i;
            while i < lines.len()
                && !fence(lines[i]).is_some_and(|(end_c, end_n, suffix)| {
                    c == end_c && end_n >= n && suffix.trim().is_empty()
                })
            {
                i += 1;
            }
            if i == lines.len() {
                kind = BlockKind::Paragraph(lines[start..i].join("\n"));
                warnings.push(warn(WarningKind::UnclosedFence, Some(start + 1), None));
            } else {
                kind = BlockKind::Code {
                    language: language.trim().into(),
                    text: lines[content..i].join("\n"),
                };
                i += 1;
            }
        } else if let Some((level, text)) = heading(line) {
            if unsupported(text) {
                warnings.push(warn(WarningKind::UnsupportedSyntax, Some(start + 1), None));
            }
            kind = BlockKind::Heading {
                level,
                text: if unsupported(text) {
                    text.into()
                } else {
                    unescape(text)
                },
            };
            i += 1;
        } else if let Some(run) = ordered_lists::scan(&lines, i, limits.max_objects)? {
            i = run.end;
            if run.preserve_literal {
                for (line_index, source_line) in lines.iter().enumerate().take(i).skip(start) {
                    if !source_line.trim().is_empty() {
                        warnings.push(warn(
                            WarningKind::UnsupportedSyntax,
                            Some(line_index + 1),
                            None,
                        ));
                    }
                }
                kind = BlockKind::Paragraph(lines[start..i].join("\n"));
            } else {
                if run.separated_by_blank_line {
                    warnings.push(warn(WarningKind::StructuralLoss, None, None));
                }
                let mut items = vec![];
                for item in run.items {
                    if unsupported(item.text) {
                        warnings.push(warn(WarningKind::UnsupportedSyntax, Some(item.line), None));
                        items.push(item.text.into());
                    } else {
                        items.push(unescape(item.text));
                    }
                }
                kind = BlockKind::List {
                    ordered: true,
                    items,
                };
            }
        } else if unordered_item(line).is_some() {
            let mut raw = vec![];
            while i < lines.len() {
                if let Some(text) = unordered_item(lines[i]) {
                    raw.push(text);
                    i += 1;
                } else {
                    break;
                }
            }
            let mut items = vec![];
            for (offset, text) in raw.into_iter().enumerate() {
                if unsupported(text) {
                    warnings.push(warn(
                        WarningKind::UnsupportedSyntax,
                        Some(start + offset + 1),
                        None,
                    ));
                    items.push(text.into());
                } else {
                    items.push(unescape(text));
                }
            }
            kind = BlockKind::List {
                ordered: false,
                items,
            };
        } else if line.starts_with("> ") || line == ">" {
            let mut content = vec![];
            while i < lines.len() && (lines[i].starts_with("> ") || lines[i] == ">") {
                let t = lines[i].strip_prefix("> ").unwrap_or_default();
                if unsupported(t) {
                    warnings.push(warn(WarningKind::UnsupportedSyntax, Some(i + 1), None));
                    content.push(t.into());
                } else {
                    content.push(unescape(t));
                }
                i += 1;
            }
            kind = BlockKind::Quote(content.join("\n"));
        } else {
            i += 1;
            while i < lines.len()
                && !lines[i].is_empty()
                && heading(lines[i]).is_none()
                && opening_fence(lines[i]).is_none()
                && unordered_item(lines[i]).is_none()
                && !ordered_lists::starts_marker(lines[i])
                && !lines[i].starts_with("> ")
                && lines[i] != ">"
            {
                i += 1;
            }
            let mut content = vec![];
            for (offset, t) in lines[start..i].iter().enumerate() {
                if unsupported(t) {
                    warnings.push(warn(
                        WarningKind::UnsupportedSyntax,
                        Some(start + offset + 1),
                        None,
                    ));
                }
                // Keep cell escapes visible on literal table lines. An exported
                // paragraph has all of its pipes escaped and still unescapes.
                content.push(if contains_unescaped(t, "|") {
                    (*t).into()
                } else {
                    unescape(t)
                });
            }
            kind = BlockKind::Paragraph(content.join("\n"));
        }
        let object = next_id()?;
        document.issue(object)?;
        document.sections[0].blocks.push(Block::new(object, kind));
    }
    document.validate(limits)?;
    if format == Format::PlainText {
        let canonical = document.sections[0]
            .blocks
            .iter()
            .filter_map(|b| b.kind.text())
            .collect::<Vec<_>>()
            .join("\n\n");
        if canonical != normalized {
            warnings.push(warn(WarningKind::StructuralLoss, None, None));
        }
    }
    Ok(ImportResult { document, warnings })
}
/// Returns warnings with output before any caller writes a file. Native IDs,
/// styles, comments and review metadata require a native provider snapshot.
pub fn export(format: Format, document: &Document, limits: Limits) -> Result<ExportResult, Error> {
    document.validate(limits)?;
    let mut parts = vec![];
    let mut warnings = vec![warn(WarningKind::NativeMetadata, None, None)];
    let mut previous_ordered_markdown_block = false;
    for (index, s) in document.sections.iter().enumerate() {
        // Both text importers build exactly one section. A title becomes
        // body text and every subsequent section loses its boundary.
        if index != 0 || !s.title.is_empty() {
            warnings.push(warn(WarningKind::StructuralLoss, None, Some(s.id)));
        }
        if !s.title.is_empty() {
            parts.push(if format == Format::Markdown {
                escape(&s.title)
            } else {
                s.title.clone()
            });
            previous_ordered_markdown_block = false;
        }
        for b in &s.blocks {
            let current_ordered_markdown_block = format == Format::Markdown
                && matches!(&b.kind, BlockKind::List { ordered: true, .. });
            if current_ordered_markdown_block && previous_ordered_markdown_block {
                warnings.push(warn(WarningKind::StructuralLoss, None, Some(b.id)));
            }
            previous_ordered_markdown_block = current_ordered_markdown_block;
            let warns_for_line_endings = b
                .kind
                .text()
                .is_some_and(|t| t.contains('\r') || t.starts_with('\n') || t.ends_with('\n'));
            if warns_for_line_endings {
                warnings.push(warn(WarningKind::StructuralLoss, None, Some(b.id)));
            }
            let text = match (&b.kind, format) {
                (BlockKind::Paragraph(t), Format::Markdown) => {
                    if t.is_empty()
                        || t.contains("\n\n")
                        || t.lines()
                            .any(|l| l.starts_with(' ') || l.starts_with('\t') || l.ends_with(' '))
                    {
                        warnings.push(warn(WarningKind::StructuralLoss, None, Some(b.id)));
                    }
                    escape(t)
                }
                (BlockKind::Heading { level, text }, Format::Markdown) if !text.contains('\n') => {
                    format!("{} {}", "#".repeat(*level as usize), escape(text))
                }
                (BlockKind::List { ordered, items }, Format::Markdown) => {
                    // The conservative ordered importer preserves noncanonical marker
                    // spacing literally, so leading item whitespace loses list structure.
                    if items.is_empty()
                        || items.iter().any(|s| {
                            s.contains(['\r', '\n']) || (*ordered && s.starts_with([' ', '\t']))
                        })
                    {
                        warnings.push(warn(WarningKind::StructuralLoss, None, Some(b.id)));
                    }
                    items
                        .iter()
                        .enumerate()
                        .map(|(i, s)| {
                            let marker = if *ordered {
                                format!("{}.", i + 1)
                            } else {
                                "-".into()
                            };
                            if *ordered && s.is_empty() {
                                marker
                            } else {
                                format!("{marker} {}", escape(s))
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                }
                (BlockKind::Quote(t), Format::Markdown) => t
                    .split('\n')
                    .map(|l| format!("> {}", escape(l)))
                    .collect::<Vec<_>>()
                    .join("\n"),
                (BlockKind::Code { language, text }, Format::Markdown)
                    if !language.contains(['\n', '\r']) =>
                {
                    if !warns_for_line_endings && language.trim() != language {
                        warnings.push(warn(WarningKind::StructuralLoss, None, Some(b.id)));
                    }
                    // Backtick fences cannot carry a backtick in the info string.
                    // A separator keeps an initial tilde in the tag out of the delimiter.
                    let (delimiter, separator) = if language.contains('`') {
                        ('~', " ")
                    } else {
                        ('`', "")
                    };
                    let max_run = text
                        .split(|c| c != delimiter)
                        .map(str::len)
                        .max()
                        .unwrap_or(0);
                    let fence = delimiter.to_string().repeat(3.max(max_run + 1));
                    format!("{fence}{separator}{language}\n{text}\n{fence}")
                }
                (BlockKind::Table(table), _) => {
                    warnings.push(warn(WarningKind::UnsupportedBlock, None, Some(b.id)));
                    let raw = table
                        .rows
                        .iter()
                        .map(|r| r.join("\t"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    if format == Format::Markdown {
                        escape(&raw)
                    } else {
                        raw
                    }
                }
                (BlockKind::List { items, .. }, _) => {
                    warnings.push(warn(WarningKind::StructuralLoss, None, Some(b.id)));
                    items.join("\n")
                }
                (BlockKind::Citation(r) | BlockKind::LinkedReference(r), _) => {
                    warnings.push(warn(WarningKind::UnsupportedBlock, None, Some(b.id)));
                    let raw = format!(
                        "{} [resource:{} revision:{:?} object:{:?}] {}",
                        r.label,
                        r.resource.0,
                        r.revision.map(|r| r.0),
                        r.object.map(|o| o.0),
                        r.locator.as_deref().unwrap_or_default()
                    );
                    if format == Format::Markdown {
                        escape(&raw)
                    } else {
                        raw
                    }
                }
                (BlockKind::Figure { alt, source }, _) => {
                    warnings.push(warn(WarningKind::UnsupportedBlock, None, Some(b.id)));
                    let raw = format!("{alt} {source:?}");
                    if format == Format::Markdown {
                        escape(&raw)
                    } else {
                        raw
                    }
                }
                (BlockKind::Paragraph(t), Format::PlainText) => {
                    // Import skips empty paragraphs and splits on blank lines.
                    if !warns_for_line_endings && (t.is_empty() || t.contains("\n\n")) {
                        warnings.push(warn(WarningKind::StructuralLoss, None, Some(b.id)));
                    }
                    t.clone()
                }
                (kind, _) => {
                    warnings.push(warn(WarningKind::StructuralLoss, None, Some(b.id)));
                    let t = kind.text().ok_or(Error::Unsupported)?;
                    if format == Format::Markdown {
                        escape(t)
                    } else {
                        t.into()
                    }
                }
            };
            parts.push(text);
        }
    }
    let text = parts.join("\n\n");
    if text.len() > limits.max_bytes {
        return Err(Error::LimitExceeded);
    }
    // All warnings for a block are emitted together. Newline, spacing and
    // block-kind checks can describe the same loss for that object.
    warnings.dedup_by(|a, b| a.kind == WarningKind::StructuralLoss && a == b);
    Ok(ExportResult { text, warnings })
}
