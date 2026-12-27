use crate::{Actor, ObjectId, RevisionId};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Temporary document-role adapter over canonical ObjectId, matching Notes'
/// logical identity. A future platform DocumentId migration preserves the u64.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DocumentId(pub ObjectId);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidId,
    DuplicateId(ObjectId),
    MissingObject(ObjectId),
    InvalidParent,
    InvalidIndex,
    InvalidTextRange,
    InvalidStructure,
    InvalidStyle,
    StyleCycle,
    Conflict {
        expected: RevisionId,
        actual: RevisionId,
    },
    LimitExceeded,
    InvalidReview,
    Unsupported,
    Unavailable,
    PermissionDenied,
}

/// Bounds include snapshots, issued IDs and revision count; there is no
/// automatic eviction of history or tombstones that could silently lose data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_objects: usize,
    pub max_revisions: usize,
    pub max_operations: usize,
    pub max_table_cells: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 1_048_576,
            max_objects: 4096,
            max_revisions: 256,
            max_operations: 1024,
            max_table_cells: 16384,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Metadata {
    pub title: String,
    pub language: String,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settings {
    pub columns: u16,
    pub landscape: bool,
}
impl Settings {
    fn validate(&self) -> Result<(), Error> {
        if self.columns == 0 {
            return Err(Error::LimitExceeded);
        }
        Ok(())
    }
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            columns: 1,
            landscape: false,
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reference {
    /// Existing platform resource identity; never a path or URL as identity.
    pub resource: ObjectId,
    pub revision: Option<RevisionId>,
    pub object: Option<ObjectId>,
    pub label: String,
    /// Untrusted locator; never fetched or executed by the core.
    pub locator: Option<String>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BlockKind {
    Paragraph(String),
    Heading {
        level: u8,
        text: String,
    },
    List {
        ordered: bool,
        items: Vec<String>,
    },
    Table(Table),
    Quote(String),
    Code {
        language: String,
        text: String,
    },
    Citation(Reference),
    LinkedReference(Reference),
    Figure {
        alt: String,
        source: Option<Reference>,
    },
}
impl BlockKind {
    fn validate_content(&self, limits: Limits) -> Result<(), Error> {
        match self {
            Self::Heading { level, .. } if !(1..=6).contains(level) => Err(Error::InvalidStructure),
            Self::Table(table) => table.validate(limits.max_table_cells),
            Self::List { items, .. } if items.len() > limits.max_objects => {
                Err(Error::LimitExceeded)
            }
            Self::Citation(r)
            | Self::LinkedReference(r)
            | Self::Figure {
                source: Some(r), ..
            } => validate_reference(r),
            _ => Ok(()),
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Paragraph(t)
            | Self::Heading { text: t, .. }
            | Self::Quote(t)
            | Self::Code { text: t, .. } => Some(t),
            _ => None,
        }
    }
    pub(crate) fn text_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::Paragraph(t)
            | Self::Heading { text: t, .. }
            | Self::Quote(t)
            | Self::Code { text: t, .. } => Some(t),
            _ => None,
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Table {
    pub rows: Vec<Vec<String>>,
}
impl Table {
    pub fn new(rows: Vec<Vec<String>>) -> Result<Self, Error> {
        let table = Self { rows };
        table.validate(usize::MAX)?;
        Ok(table)
    }
    pub fn validate(&self, max: usize) -> Result<(), Error> {
        let width = self.rows.first().map_or(0, Vec::len);
        if width == 0 || self.rows.iter().any(|r| r.len() != width) {
            return Err(Error::InvalidStructure);
        }
        if self
            .rows
            .len()
            .checked_mul(width)
            .ok_or(Error::LimitExceeded)?
            > max
        {
            return Err(Error::LimitExceeded);
        }
        Ok(())
    }
    pub fn insert_row(&mut self, index: usize, cells: Vec<String>) -> Result<(), Error> {
        self.validate(usize::MAX)?;
        if index > self.rows.len() || cells.len() != self.rows[0].len() {
            return Err(Error::InvalidIndex);
        }
        self.rows.insert(index, cells);
        Ok(())
    }
    pub fn delete_row(&mut self, index: usize) -> Result<(), Error> {
        self.validate(usize::MAX)?;
        if self.rows.len() <= 1 || index >= self.rows.len() {
            return Err(Error::InvalidIndex);
        }
        self.rows.remove(index);
        Ok(())
    }
    pub fn insert_column(&mut self, index: usize) -> Result<(), Error> {
        self.validate(usize::MAX)?;
        if index > self.rows[0].len() {
            return Err(Error::InvalidIndex);
        }
        for row in &mut self.rows {
            row.insert(index, String::new());
        }
        Ok(())
    }
    pub fn delete_column(&mut self, index: usize) -> Result<(), Error> {
        self.validate(usize::MAX)?;
        if self.rows[0].len() <= 1 || index >= self.rows[0].len() {
            return Err(Error::InvalidIndex);
        }
        for row in &mut self.rows {
            row.remove(index);
        }
        Ok(())
    }
    pub fn set_cell(&mut self, row: usize, column: usize, text: String) -> Result<(), Error> {
        self.validate(usize::MAX)?;
        *self
            .rows
            .get_mut(row)
            .and_then(|r| r.get_mut(column))
            .ok_or(Error::InvalidIndex)? = text;
        Ok(())
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Block {
    pub id: ObjectId,
    pub style: String,
    pub kind: BlockKind,
}
impl Block {
    pub fn new(id: ObjectId, kind: BlockKind) -> Self {
        let style = match &kind {
            BlockKind::Heading { level, .. } => format!("Heading{}", (*level).min(3)),
            BlockKind::Quote(_) => "Quote".into(),
            BlockKind::Code { .. } => "Code".into(),
            _ => "Body".into(),
        };
        Self { id, style, kind }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Section {
    pub id: ObjectId,
    pub title: String,
    pub blocks: Vec<Block>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Formatting {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub size_points: Option<u16>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Style {
    pub parent: Option<String>,
    pub formatting: Formatting,
}
impl Style {
    fn has_valid_fields(&self, name: &str) -> bool {
        !name.is_empty() && self.formatting.size_points != Some(0)
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Message {
    pub author: Actor,
    pub time: u64,
    pub text: String,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Comment {
    pub id: ObjectId,
    pub object: ObjectId,
    pub messages: Vec<Message>,
    pub resolved: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReviewStatus {
    Pending,
    Accepted,
    Rejected,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackedChange {
    pub id: ObjectId,
    pub base: RevisionId,
    pub operations: Vec<crate::Operation>,
    pub provenance: Provenance,
    pub status: ReviewStatus,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Provenance {
    pub actor: Actor,
    pub source: String,
    pub time: u64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Document {
    pub id: DocumentId,
    pub revision: RevisionId,
    pub metadata: Metadata,
    pub settings: Settings,
    pub sections: Vec<Section>,
    pub styles: BTreeMap<String, Style>,
    pub comments: Vec<Comment>,
    pub tracked_changes: Vec<TrackedChange>,
    /// Includes deleted identities. Save/open adapters must preserve this set.
    pub issued_ids: BTreeSet<u64>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutlineItem {
    pub id: ObjectId,
    pub section: ObjectId,
    pub level: u8,
    pub text: String,
}
impl Document {
    pub fn new(id: DocumentId, revision: RevisionId, title: String) -> Result<Self, Error> {
        valid_id(id.0)?;
        valid_revision(revision)?;
        let mut styles = BTreeMap::new();
        styles.insert(
            "Body".into(),
            Style {
                parent: None,
                formatting: Formatting::default(),
            },
        );
        for name in [
            "Title", "Subtitle", "Heading1", "Heading2", "Heading3", "Quote", "Caption", "Code",
        ] {
            styles.insert(
                name.into(),
                Style {
                    parent: Some("Body".into()),
                    formatting: Formatting {
                        bold: matches!(name, "Title" | "Heading1" | "Heading2" | "Heading3")
                            .then_some(true),
                        italic: (name == "Quote").then_some(true),
                        size_points: match name {
                            "Title" => Some(28),
                            "Subtitle" => Some(18),
                            "Heading1" => Some(22),
                            "Heading2" => Some(18),
                            "Heading3" => Some(14),
                            "Caption" => Some(10),
                            _ => None,
                        },
                    },
                },
            );
        }
        Ok(Self {
            id,
            revision,
            metadata: Metadata {
                title,
                language: "en-US".into(),
            },
            settings: Settings::default(),
            sections: vec![],
            styles,
            comments: vec![],
            tracked_changes: vec![],
            issued_ids: BTreeSet::from([id.0 .0]),
        })
    }
    pub fn block(&self, id: ObjectId) -> Option<&Block> {
        self.sections
            .iter()
            .flat_map(|s| &s.blocks)
            .find(|b| b.id == id)
    }
    pub(crate) fn block_mut(&mut self, id: ObjectId) -> Result<&mut Block, Error> {
        self.sections
            .iter_mut()
            .flat_map(|s| &mut s.blocks)
            .find(|b| b.id == id)
            .ok_or(Error::MissingObject(id))
    }
    pub fn outline(&self) -> Vec<OutlineItem> {
        self.sections
            .iter()
            .flat_map(|s| {
                s.blocks.iter().filter_map(|b| {
                    if let BlockKind::Heading { level, text } = &b.kind {
                        Some(OutlineItem {
                            id: b.id,
                            section: s.id,
                            level: *level,
                            text: text.clone(),
                        })
                    } else {
                        None
                    }
                })
            })
            .collect()
    }
    pub fn effective_style(&self, name: &str) -> Result<Formatting, Error> {
        let mut style = self.styles.get(name).ok_or(Error::InvalidStyle)?;
        let mut result = style.formatting.clone();
        let mut checkpoint = name;
        let mut depth = 0usize;
        // Check the entire ancestry even when every field is already set.
        while let Some(parent) = style.parent.as_deref() {
            // Brent's cycle detection: compare with one fixed ancestor for
            // progressively longer spans (1, 1, 2, 4, ...), without a set.
            if parent == checkpoint {
                return Err(Error::StyleCycle);
            }
            depth += 1;
            if depth.is_power_of_two() {
                checkpoint = parent;
            }
            style = self.styles.get(parent).ok_or(Error::InvalidStyle)?;
            // The closest explicit setting wins, including Some(false).
            result.bold = result.bold.or(style.formatting.bold);
            result.italic = result.italic.or(style.formatting.italic);
            result.size_points = result.size_points.or(style.formatting.size_points);
        }
        Ok(result)
    }
    pub(crate) fn issue(&mut self, id: ObjectId) -> Result<(), Error> {
        valid_id(id)?;
        if !self.issued_ids.insert(id.0) {
            return Err(Error::DuplicateId(id));
        }
        Ok(())
    }
    pub fn validate(&self, limits: Limits) -> Result<(), Error> {
        self.validated_bytes(limits).map(|_| ())
    }
    pub(crate) fn validated_bytes(&self, limits: Limits) -> Result<usize, Error> {
        valid_id(self.id.0)?;
        valid_revision(self.revision)?;
        self.settings.validate()?;
        if self.styles.len() > limits.max_objects || self.issued_ids.len() > limits.max_objects {
            return Err(Error::LimitExceeded);
        }
        for id in &self.issued_ids {
            valid_id(ObjectId(*id))?;
        }
        // Reserve for live IDs, not for deleted objects in issued_ids.
        let live = 1
            + self.sections.len()
            + self.sections.iter().map(|s| s.blocks.len()).sum::<usize>()
            + self.comments.len()
            + self.tracked_changes.len();
        let mut ids = HashSet::with_capacity(live.min(self.issued_ids.len()));
        let mut bytes = self
            .metadata
            .title
            .len()
            .saturating_add(self.metadata.language.len());
        let mut check = |id| -> Result<(), Error> {
            valid_id(id)?;
            if !ids.insert(id.0) {
                return Err(Error::DuplicateId(id));
            }
            if !self.issued_ids.contains(&id.0) {
                return Err(Error::InvalidId);
            }
            Ok(())
        };
        check(self.id.0)?;
        let mut visited_from = BTreeMap::new();
        for (name, style) in &self.styles {
            if !style.has_valid_fields(name) {
                return Err(Error::InvalidStyle);
            }
            // A parent seen on this walk forms a cycle. A previous walk
            // already checked the entire chain from that parent onward.
            let mut parent = style.parent.as_deref();
            while let Some(key) = parent {
                if let Some(start) = visited_from.insert(key, name) {
                    if start == name {
                        return Err(Error::StyleCycle);
                    }
                    break;
                }
                let ancestor = self.styles.get(key).ok_or(Error::InvalidStyle)?;
                parent = ancestor.parent.as_deref();
            }
            bytes = bytes
                .saturating_add(name.len())
                .saturating_add(style.parent.as_ref().map_or(0, String::len));
        }
        for s in &self.sections {
            check(s.id)?;
            bytes = bytes.saturating_add(s.title.len());
            for b in &s.blocks {
                check(b.id)?;
                // Every definition and its parent chain were checked above.
                // Blocks only need to reference a known style.
                if !self.styles.contains_key(&b.style) {
                    return Err(Error::InvalidStyle);
                }
                bytes = bytes.saturating_add(b.style.len());
                b.kind.validate_content(limits)?;
                bytes = bytes.saturating_add(block_bytes(&b.kind));
            }
        }
        let mut anchors = BTreeSet::new();
        for c in &self.comments {
            check(c.id)?;
            if c.messages.len() > limits.max_objects {
                return Err(Error::LimitExceeded);
            }
            // Deletion keeps an anchored, inspectable orphan thread, never reanchors it.
            if !self.issued_ids.contains(&c.object.0)
                || c.object == self.id.0
                || c.messages.is_empty()
            {
                return Err(Error::InvalidStructure);
            }
            anchors.insert(c.object);
            for m in &c.messages {
                bytes = bytes.saturating_add(m.text.len()).saturating_add(32);
            }
        }
        for t in &self.tracked_changes {
            check(t.id)?;
            valid_revision(t.base)?;
            if t.base > self.revision
                || t.operations.is_empty()
                || t.operations.len() > limits.max_operations
                || t.operations.iter().any(|o| !o.is_content())
            {
                return Err(Error::InvalidReview);
            }
            bytes = bytes.saturating_add(t.provenance.source.len());
            for op in &t.operations {
                // Validate the stored table itself. The original target may
                // have been deleted since the review was recorded.
                if let crate::Operation::ReplaceTable { table, .. } = op {
                    table.validate(limits.max_table_cells)?;
                }
                if let crate::Operation::InsertBlock { block, .. } = op {
                    // The stored content is independent of whether its
                    // destination still exists in the current document.
                    block.kind.validate_content(limits)?;
                }
                bytes = bytes.saturating_add(op.payload_bytes());
                op.validate_stored_ids()?;
                // These fields do not depend on the original revision. A
                // historical target or parent style need not exist today.
                match op {
                    crate::Operation::SetSettings(settings) => settings.validate()?,
                    crate::Operation::DefineStyle { name, style }
                        if !style.has_valid_fields(name) =>
                    {
                        return Err(Error::InvalidStyle);
                    }
                    crate::Operation::ReplaceText { range, .. } if range.start > range.end => {
                        return Err(Error::InvalidTextRange);
                    }
                    _ => (),
                }
            }
        }
        // A deleted block or section can still be an anchor. IDs belonging
        // to a comment or review could never have named either.
        if !anchors.is_empty()
            && self
                .comments
                .iter()
                .map(|c| c.id)
                .chain(self.tracked_changes.iter().map(|t| t.id))
                .any(|id| anchors.contains(&id))
        {
            return Err(Error::InvalidStructure);
        }
        if bytes > limits.max_bytes {
            return Err(Error::LimitExceeded);
        }
        Ok(bytes)
    }
}
pub(crate) fn valid_id(id: ObjectId) -> Result<(), Error> {
    if id.0 == 0 || id.0 == u64::MAX {
        Err(Error::InvalidId)
    } else {
        Ok(())
    }
}
pub(crate) fn valid_revision(id: RevisionId) -> Result<(), Error> {
    RevisionId::new(id.0)
        .map(|_| ())
        .map_err(|_| Error::InvalidId)
}
pub(crate) fn block_bytes(kind: &BlockKind) -> usize {
    match kind {
        BlockKind::Paragraph(t) | BlockKind::Heading { text: t, .. } | BlockKind::Quote(t) => {
            t.len()
        }
        BlockKind::Code { language, text } => language.len().saturating_add(text.len()),
        BlockKind::List { items, .. } => items
            .iter()
            .fold(0usize, |n, s| n.saturating_add(s.len()).saturating_add(24)),
        BlockKind::Table(t) => table_bytes(t),
        BlockKind::Citation(r) | BlockKind::LinkedReference(r) => r
            .label
            .len()
            .saturating_add(r.locator.as_ref().map_or(0, String::len)),
        BlockKind::Figure { alt, source } => {
            alt.len().saturating_add(source.as_ref().map_or(0, |r| {
                r.label
                    .len()
                    .saturating_add(r.locator.as_ref().map_or(0, String::len))
            }))
        }
    }
}

fn validate_reference(r: &Reference) -> Result<(), Error> {
    valid_id(r.resource)?;
    if let Some(object) = r.object {
        valid_id(object)?;
    }
    if let Some(revision) = r.revision {
        valid_revision(revision)?;
    }
    Ok(())
}

pub(crate) fn table_bytes(table: &Table) -> usize {
    table.rows.iter().flatten().fold(0usize, |n, cell| {
        n.saturating_add(cell.len()).saturating_add(24)
    })
}
