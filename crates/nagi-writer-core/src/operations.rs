use crate::model::{block_bytes, table_bytes, valid_id, valid_revision};
use crate::*;
use std::ops::Range;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Operation {
    InsertSection {
        id: ObjectId,
        index: usize,
        title: String,
    },
    InsertBlock {
        section: ObjectId,
        index: usize,
        block: Block,
    },
    /// Offsets are UTF-8 bytes, must be scalar boundaries; not grapheme indices.
    ReplaceText {
        object: ObjectId,
        range: Range<usize>,
        text: String,
    },
    ReplaceTable {
        object: ObjectId,
        table: Table,
    },
    MoveObject {
        object: ObjectId,
        section: Option<ObjectId>,
        index: usize,
    },
    DeleteObject {
        object: ObjectId,
    },
    ApplyStyle {
        object: ObjectId,
        style: String,
    },
    DefineStyle {
        name: String,
        style: Style,
    },
    SetMetadata(Metadata),
    SetSettings(Settings),
    AddComment {
        id: ObjectId,
        object: ObjectId,
        message: Message,
    },
    Reply {
        comment: ObjectId,
        message: Message,
    },
    Resolve {
        comment: ObjectId,
        resolved: bool,
    },
    Suggest {
        id: ObjectId,
        operations: Vec<Operation>,
    },
    Accept {
        change: ObjectId,
    },
    Reject {
        change: ObjectId,
    },
}
impl Operation {
    pub fn is_content(&self) -> bool {
        matches!(
            self,
            Self::InsertSection { .. }
                | Self::InsertBlock { .. }
                | Self::ReplaceText { .. }
                | Self::ReplaceTable { .. }
                | Self::MoveObject { .. }
                | Self::DeleteObject { .. }
                | Self::ApplyStyle { .. }
                | Self::DefineStyle { .. }
                | Self::SetMetadata(_)
                | Self::SetSettings(_)
        )
    }

    // A proposal can create its own targets or outlive a deleted target.
    // Only the reserved values are invalid independently of the base revision.
    pub(crate) fn validate_stored_ids(&self) -> Result<(), Error> {
        match self {
            Self::InsertSection { id, .. } => valid_id(*id),
            Self::InsertBlock { section, block, .. } => {
                valid_id(*section)?;
                valid_id(block.id)
            }
            Self::ReplaceText { object, .. }
            | Self::ReplaceTable { object, .. }
            | Self::DeleteObject { object }
            | Self::ApplyStyle { object, .. } => valid_id(*object),
            Self::MoveObject {
                object, section, ..
            } => {
                valid_id(*object)?;
                section.map_or(Ok(()), valid_id)
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn payload_bytes(&self) -> usize {
        match self {
            Self::InsertSection { title, .. } => title.len(),
            Self::InsertBlock { block, .. } => {
                block.style.len().saturating_add(block_bytes(&block.kind))
            }
            Self::ReplaceText { text, .. } => text.len(),
            Self::ReplaceTable { table, .. } => table_bytes(table),
            Self::ApplyStyle { style, .. } => style.len(),
            Self::DefineStyle { name, style } => name
                .len()
                .saturating_add(style.parent.as_ref().map_or(0, String::len)),
            Self::SetMetadata(m) => m.title.len().saturating_add(m.language.len()),
            Self::AddComment { message, .. } | Self::Reply { message, .. } => message.text.len(),
            // The validation path rejects nested Suggest before traversing it.
            _ => 0,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChangeKind {
    Add,
    Delete,
    Move,
    Format,
    Text,
    Table,
    Metadata,
    Comment,
    Review,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    pub kind: ChangeKind,
    pub object: Option<ObjectId>,
    pub operation: Operation,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeSet {
    pub document: DocumentId,
    pub from: RevisionId,
    pub to: RevisionId,
    pub provenance: Provenance,
    pub changes: Vec<Change>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Revision {
    pub document: Document,
    pub changes: Option<ChangeSet>,
}
/// Owned in-memory history; returned revisions are immutable borrows. A preview
/// has no effects. Saving/reopening history is the injected provider's duty.
pub struct Engine {
    revisions: Vec<Revision>,
    // Indices of original table transactions in the append-only history.
    // Entries at and after the cursor are available for redo.
    table_edits: Vec<usize>,
    table_cursor: usize,
    limits: Limits,
}
impl Engine {
    pub fn open(document: Document, limits: Limits) -> Result<Self, Error> {
        document.validate(limits)?;
        if limits.max_revisions == 0 {
            return Err(Error::LimitExceeded);
        }
        Ok(Self {
            revisions: vec![Revision {
                document,
                changes: None,
            }],
            table_edits: Vec::new(),
            table_cursor: 0,
            limits,
        })
    }
    pub fn document(&self) -> &Document {
        &self.revisions.last().expect("initial revision").document
    }
    pub fn history(&self) -> &[Revision] {
        &self.revisions
    }
    pub fn preview(
        &self,
        expected: RevisionId,
        operations: &[Operation],
        provenance: &Provenance,
    ) -> Result<Revision, Error> {
        self.preview_inner(expected, operations, provenance, true)
    }
    fn preview_inner(
        &self,
        expected: RevisionId,
        operations: &[Operation],
        provenance: &Provenance,
        record_changes: bool,
    ) -> Result<Revision, Error> {
        let current = self.document();
        if expected != current.revision {
            return Err(Error::Conflict {
                expected,
                actual: current.revision,
            });
        }
        if operations.is_empty()
            || operations.len() > self.limits.max_operations
            || self.revisions.len() >= self.limits.max_revisions
            || provenance.source.len() > self.limits.max_bytes
        {
            return Err(Error::LimitExceeded);
        }
        if operations.len() > 1
            && operations.iter().any(|o| {
                matches!(
                    o,
                    Operation::Suggest { .. } | Operation::Accept { .. } | Operation::Reject { .. }
                )
            })
        {
            return Err(Error::InvalidReview);
        }
        validate_payload_budget(operations, self.limits)?;
        let next = RevisionId(expected.0.checked_add(1).ok_or(Error::LimitExceeded)?);
        valid_revision(next)?;
        // Suggest owns a separate batch. Validate its shape before inspecting
        // payloads so nested reviews never reach the trial or snapshot clone.
        if let [Operation::Suggest { operations, .. }] = operations {
            if operations.is_empty()
                || operations.len() > self.limits.max_operations
                || operations.iter().any(|o| !o.is_content())
            {
                return Err(Error::InvalidReview);
            }
            validate_payload_budget(operations, self.limits)?;
        }

        // A decision is always the only top-level operation. Resolve it on the
        // immutable snapshot before copying the document. Accepted edits can
        // borrow their original operations and provenance from that snapshot.
        let (edits, source, decision) = match operations {
            [op @ (Operation::Accept { change } | Operation::Reject { change })] => {
                let (index, proposal) = self.pending_review(*change)?;
                if matches!(op, Operation::Accept { .. }) {
                    if proposal.base != current.revision {
                        return Err(Error::Conflict {
                            expected: proposal.base,
                            actual: current.revision,
                        });
                    }
                    (
                        proposal.operations.as_slice(),
                        &proposal.provenance,
                        Some((index, ReviewStatus::Accepted, op)),
                    )
                } else {
                    (
                        &[][..],
                        provenance,
                        Some((index, ReviewStatus::Rejected, op)),
                    )
                }
            }
            _ => (operations, provenance, None),
        };
        let mut document = current.clone();
        document.revision = next;
        let mut changes = record_changes.then(Vec::new);
        let mut validated_bytes: Option<usize> = None;
        for op in edits {
            apply(
                &mut document,
                op,
                source,
                next,
                self.limits,
                changes.as_mut(),
            )?;
            // After a full check, a successful ReplaceText can only change
            // the UTF-8 byte count. Check the limit at every intermediate
            // step, even if a later edit would shrink the document again.
            validated_bytes = Some(match (validated_bytes, op) {
                (Some(bytes), Operation::ReplaceText { range, text, .. }) => bytes
                    .checked_sub(range.len())
                    .and_then(|n| n.checked_add(text.len()))
                    .filter(|&n| n <= self.limits.max_bytes)
                    .ok_or(Error::LimitExceeded)?,
                _ => document.validated_bytes(self.limits)?,
            });
        }
        if let Some((index, status, op)) = decision {
            // Content edits cannot reorder proposals. Changing the status
            // alone consumes no document budget and introduces no new IDs.
            let proposal = &mut document.tracked_changes[index];
            proposal.status = status;
            if let Some(changes) = changes.as_mut() {
                changes.push(Change {
                    kind: ChangeKind::Review,
                    object: Some(proposal.id),
                    operation: op.clone(),
                });
            }
        }
        Ok(Revision {
            document,
            changes: changes.map(|changes| ChangeSet {
                document: current.id,
                from: expected,
                to: next,
                provenance: provenance.clone(),
                changes,
            }),
        })
    }
    pub fn apply(
        &mut self,
        expected: RevisionId,
        operations: &[Operation],
        provenance: Provenance,
    ) -> Result<&ChangeSet, Error> {
        let revision = self.preview(expected, operations, &provenance)?;
        if operations
            .iter()
            .all(|op| matches!(op, Operation::ReplaceTable { .. }))
        {
            self.table_edits.truncate(self.table_cursor);
            self.table_edits.push(self.revisions.len());
        } else {
            self.table_edits.clear();
        }
        self.table_cursor = self.table_edits.len();
        Ok(self.commit_revision(revision))
    }

    /// Reverse the last table-only transaction in this session as a new revision.
    /// A committed non-table operation ends the undo window.
    pub fn undo_table_edit(
        &mut self,
        expected: RevisionId,
        provenance: Provenance,
    ) -> Result<&ChangeSet, Error> {
        self.replay_table_edit(expected, provenance, true)
    }

    /// Reapply an undone table transaction. A new edit discards pending redos.
    pub fn redo_table_edit(
        &mut self,
        expected: RevisionId,
        provenance: Provenance,
    ) -> Result<&ChangeSet, Error> {
        self.replay_table_edit(expected, provenance, false)
    }

    fn replay_table_edit(
        &mut self,
        expected: RevisionId,
        provenance: Provenance,
        undo: bool,
    ) -> Result<&ChangeSet, Error> {
        let actual = self.document().revision;
        if expected != actual {
            return Err(Error::Conflict { expected, actual });
        }
        let cursor = if undo {
            self.table_cursor.checked_sub(1).ok_or(Error::Unavailable)?
        } else {
            self.table_cursor
        };
        let &index = self.table_edits.get(cursor).ok_or(Error::Unavailable)?;
        let edit = self.revisions[index].changes.as_ref().expect("table edit");
        let operations: Vec<_> = if undo {
            // Restore each table once. Shrink before growing because preview
            // checks the document byte limit after each operation in a batch.
            let before = &self.revisions[index - 1].document;
            let mut seen = std::collections::BTreeSet::new();
            let mut shrinking = Vec::new();
            let mut growing = Vec::new();
            for change in edit.changes.iter().rev() {
                let Operation::ReplaceTable {
                    object,
                    table: after,
                } = &change.operation
                else {
                    return Err(Error::InvalidStructure);
                };
                if !seen.insert(*object) {
                    continue;
                }
                let block = before.block(*object).ok_or(Error::MissingObject(*object))?;
                let BlockKind::Table(table) = &block.kind else {
                    return Err(Error::InvalidStructure);
                };
                let inverse = Operation::ReplaceTable {
                    object: *object,
                    table: table.clone(),
                };
                if table_bytes(table) <= table_bytes(after) {
                    shrinking.push(inverse);
                } else {
                    growing.push(inverse);
                }
            }
            shrinking.extend(growing);
            shrinking
        } else {
            edit.changes
                .iter()
                .map(|change| change.operation.clone())
                .collect()
        };
        let revision = self.preview(expected, &operations, &provenance)?;
        self.table_cursor = if undo { cursor } else { cursor + 1 };
        Ok(self.commit_revision(revision))
    }

    fn commit_revision(&mut self, revision: Revision) -> &ChangeSet {
        self.revisions.push(revision);
        self.revisions
            .last()
            .expect("committed revision")
            .changes
            .as_ref()
            .expect("edit changes")
    }
    fn pending_review(&self, change: ObjectId) -> Result<(usize, &TrackedChange), Error> {
        let (index, t) = self
            .document()
            .tracked_changes
            .iter()
            .enumerate()
            .find(|(_, t)| t.id == change)
            .ok_or(Error::MissingObject(change))?;
        if t.status != ReviewStatus::Pending {
            return Err(Error::InvalidReview);
        }
        Ok((index, t))
    }
    pub fn preview_suggestion(&self, change: ObjectId) -> Result<Document, Error> {
        let (_, t) = self.pending_review(change)?;
        // Only the candidate document escapes. Avoid cloning the full proposal
        // into a second, immediately discarded change set.
        Ok(self
            .preview_inner(t.base, &t.operations, &t.provenance, false)?
            .document)
    }
}
fn position(document: &Document, id: ObjectId) -> Result<(usize, usize), Error> {
    document
        .sections
        .iter()
        .enumerate()
        .find_map(|(s, section)| {
            section
                .blocks
                .iter()
                .position(|b| b.id == id)
                .map(|b| (s, b))
        })
        .ok_or(Error::MissingObject(id))
}
// The destination is the final index, including when moving forward.
// Only move the affected span, not the whole suffix twice.
fn move_within<T>(items: &mut [T], from: usize, to: usize) -> Result<(), Error> {
    if to >= items.len() {
        return Err(Error::InvalidIndex);
    }
    if from < to {
        items[from..=to].rotate_left(1);
    } else if from > to {
        items[to..=from].rotate_right(1);
    }
    Ok(())
}
fn comment_mut(document: &mut Document, id: ObjectId) -> Result<&mut Comment, Error> {
    document
        .comments
        .iter_mut()
        .find(|c| c.id == id)
        .ok_or(Error::MissingObject(id))
}
fn apply(
    document: &mut Document,
    op: &Operation,
    provenance: &Provenance,
    next: RevisionId,
    limits: Limits,
    changes: Option<&mut Vec<Change>>,
) -> Result<(), Error> {
    if op.payload_bytes() > limits.max_bytes
        || changes
            .as_ref()
            .is_some_and(|c| c.len() >= limits.max_operations)
    {
        return Err(Error::LimitExceeded);
    }
    let (kind, object) = match op {
        Operation::InsertSection { id, index, title } => {
            if *index > document.sections.len() {
                return Err(Error::InvalidIndex);
            }
            document.issue(*id)?;
            document.sections.insert(
                *index,
                Section {
                    id: *id,
                    title: title.clone(),
                    blocks: vec![],
                },
            );
            (ChangeKind::Add, Some(*id))
        }
        Operation::InsertBlock {
            section,
            index,
            block,
        } => {
            let s = document
                .sections
                .iter()
                .position(|s| s.id == *section)
                .ok_or(Error::InvalidParent)?;
            if *index > document.sections[s].blocks.len() {
                return Err(Error::InvalidIndex);
            }
            document.issue(block.id)?;
            document.sections[s].blocks.insert(*index, block.clone());
            (ChangeKind::Add, Some(block.id))
        }
        Operation::ReplaceText {
            object,
            range,
            text,
        } => {
            let original = document
                .block_mut(*object)?
                .kind
                .text_mut()
                .ok_or(Error::InvalidStructure)?;
            if range.start > range.end
                || !original.is_char_boundary(range.start)
                || !original.is_char_boundary(range.end)
            {
                return Err(Error::InvalidTextRange);
            }
            let size = original
                .len()
                .checked_sub(range.len())
                .and_then(|n| n.checked_add(text.len()))
                .ok_or(Error::LimitExceeded)?;
            if size > limits.max_bytes {
                return Err(Error::LimitExceeded);
            }
            original.replace_range(range.clone(), text);
            (ChangeKind::Text, Some(*object))
        }
        Operation::ReplaceTable { object, table } => {
            table.validate(limits.max_table_cells)?;
            let block = document.block_mut(*object)?;
            if !matches!(block.kind, BlockKind::Table(_)) {
                return Err(Error::InvalidStructure);
            }
            block.kind = BlockKind::Table(table.clone());
            (ChangeKind::Table, Some(*object))
        }
        Operation::MoveObject {
            object,
            section,
            index,
        } => {
            if let Some(source) = document.sections.iter().position(|s| s.id == *object) {
                // Sections can only be reordered at the root; blocks are leaves.
                if section.is_some() {
                    return Err(Error::InvalidParent);
                }
                move_within(&mut document.sections, source, *index)?;
            } else {
                let (source, b) = position(document, *object)?;
                let target = section
                    .and_then(|id| document.sections.iter().position(|s| s.id == id))
                    .ok_or(Error::InvalidParent)?;
                if source == target {
                    move_within(&mut document.sections[source].blocks, b, *index)?;
                } else {
                    if *index > document.sections[target].blocks.len() {
                        return Err(Error::InvalidIndex);
                    }
                    let block = document.sections[source].blocks.remove(b);
                    document.sections[target].blocks.insert(*index, block);
                }
            }
            (ChangeKind::Move, Some(*object))
        }
        Operation::DeleteObject { object } => {
            if let Some(s) = document.sections.iter().position(|s| s.id == *object) {
                document.sections.remove(s);
            } else {
                let (s, b) = position(document, *object)?;
                document.sections[s].blocks.remove(b);
            }
            (ChangeKind::Delete, Some(*object))
        }
        Operation::ApplyStyle { object, style } => {
            document.effective_style(style)?;
            document.block_mut(*object)?.style = style.clone();
            (ChangeKind::Format, Some(*object))
        }
        Operation::DefineStyle { name, style } => {
            document.styles.insert(name.clone(), style.clone());
            document.effective_style(name)?;
            (ChangeKind::Format, None)
        }
        Operation::SetMetadata(metadata) => {
            document.metadata = metadata.clone();
            (ChangeKind::Metadata, None)
        }
        Operation::SetSettings(settings) => {
            document.settings = settings.clone();
            (ChangeKind::Format, None)
        }
        Operation::AddComment {
            id,
            object,
            message,
        } => {
            if document.block(*object).is_none()
                && !document.sections.iter().any(|s| s.id == *object)
            {
                return Err(Error::MissingObject(*object));
            }
            document.issue(*id)?;
            document.comments.push(Comment {
                id: *id,
                object: *object,
                messages: vec![message.clone()],
                resolved: false,
            });
            (ChangeKind::Comment, Some(*object))
        }
        Operation::Reply { comment, message } => {
            comment_mut(document, *comment)?
                .messages
                .push(message.clone());
            (ChangeKind::Comment, Some(*comment))
        }
        Operation::Resolve { comment, resolved } => {
            comment_mut(document, *comment)?.resolved = *resolved;
            (ChangeKind::Comment, Some(*comment))
        }
        Operation::Suggest { id, operations } => {
            let mut trial = document.clone();
            trial.issue(*id)?;
            for operation in operations {
                apply(&mut trial, operation, provenance, next, limits, None)?;
                trial.validate(limits)?;
            }
            document.issue(*id)?;
            document.tracked_changes.push(TrackedChange {
                id: *id,
                base: next,
                operations: operations.clone(),
                provenance: provenance.clone(),
                status: ReviewStatus::Pending,
            });
            (ChangeKind::Review, Some(*id))
        }
        Operation::Accept { .. } | Operation::Reject { .. } => return Err(Error::InvalidReview),
    };
    if let Some(changes) = changes {
        changes.push(Change {
            kind,
            object,
            operation: op.clone(),
        });
    }
    Ok(())
}

fn validate_payload_budget(operations: &[Operation], limits: Limits) -> Result<(), Error> {
    let bytes = operations
        .iter()
        .fold(0usize, |n, op| n.saturating_add(op.payload_bytes()));
    if bytes > limits.max_bytes {
        Err(Error::LimitExceeded)
    } else {
        Ok(())
    }
}
