//! Bounded persistence for successful Notes edits owned by a single profile.
//! Each record carries typed identity and time only.

use crate::activity::{
    ActionKind, ActivityDraft, ActivityEvent, Actor, ActorId, ActorKind, EventId, EventResult,
    Timestamp, MAX_ACTIVITY_EVENTS,
};
use crate::{ActivityContext, AppId, AppSessionId, NodeId, ObjectId};
use alloc::vec::Vec;

const VERSION: &[u8; 8] = b"NAGNOTE1";
const RECORD_SIZE: usize = 44;

#[derive(Debug, PartialEq, Eq)]
pub enum NotesActivitySnapshotError {
    Invalid,
    Full,
}

#[derive(Clone, Copy)]
pub struct NotesEdit {
    pub actor: ActorId,
    pub app_session: AppSessionId,
    pub node: NodeId,
    pub note: ObjectId,
    pub time: Timestamp,
}

#[derive(Default)]
pub struct NotesActivitySnapshot {
    edits: Vec<NotesEdit>,
}

impl NotesActivitySnapshot {
    pub fn append(&mut self, edit: NotesEdit) -> Result<EventId, NotesActivitySnapshotError> {
        if self.edits.len() == MAX_ACTIVITY_EVENTS {
            return Err(NotesActivitySnapshotError::Full);
        }
        let id = EventId::new(self.edits.len() as u64 + 1)
            .map_err(|_| NotesActivitySnapshotError::Invalid)?;
        self.edits.push(edit);
        Ok(id)
    }

    /// The most recently appended edit, in journal order.
    pub fn latest(&self) -> Option<ActivityEvent> {
        self.get(EventId::new(self.edits.len() as u64).ok()?)
    }

    pub fn get(&self, id: EventId) -> Option<ActivityEvent> {
        let index = usize::try_from(id.get().checked_sub(1)?).ok()?;
        let edit = self.edits.get(index)?;
        ActivityDraft::new(
            edit.time,
            Actor::new(edit.actor, ActorKind::App),
            ActivityContext {
                app_id: AppId::from_identifier(b"org.nagi.notes"),
                app_session_id: edit.app_session,
                node_id: edit.node,
                surface_id: None,
                workspace_id: None,
            },
            ActionKind::ObjectChanged,
        )
        .with_result(EventResult::Succeeded)
        .with_target(edit.note)
        .and_then(|draft| draft.into_event(id))
        .ok()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(VERSION.len() + RECORD_SIZE * self.edits.len());
        bytes.extend_from_slice(VERSION);
        for edit in &self.edits {
            for value in [edit.actor.0, edit.app_session.0, edit.node.0, edit.note.0] {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            bytes.extend_from_slice(&edit.time.seconds().to_le_bytes());
            bytes.extend_from_slice(&edit.time.nanos().to_le_bytes());
        }
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, NotesActivitySnapshotError> {
        let payload = bytes
            .strip_prefix(VERSION)
            .ok_or(NotesActivitySnapshotError::Invalid)?;
        let records = payload.chunks_exact(RECORD_SIZE);
        if !records.remainder().is_empty() || records.len() > MAX_ACTIVITY_EVENTS {
            return Err(NotesActivitySnapshotError::Invalid);
        }
        let mut snapshot = Self::default();
        for record in records {
            let number = |offset| {
                let mut bytes = [0; 8];
                bytes.copy_from_slice(&record[offset..offset + 8]);
                u64::from_le_bytes(bytes)
            };
            let mut nanos = [0; 4];
            nanos.copy_from_slice(&record[40..44]);
            let time = Timestamp::new(number(32) as i64, u32::from_le_bytes(nanos))
                .map_err(|_| NotesActivitySnapshotError::Invalid)?;
            snapshot.append(NotesEdit {
                actor: ActorId(number(0)),
                app_session: AppSessionId(number(8)),
                node: NodeId(number(16)),
                note: ObjectId(number(24)),
                time,
            })?;
        }
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_immutable_notes_references_and_rejects_invalid_snapshots() {
        let mut snapshot = NotesActivitySnapshot::default();
        let first = NotesEdit {
            actor: ActorId(2),
            app_session: AppSessionId(3),
            node: NodeId(4),
            note: ObjectId(5),
            time: Timestamp::new(-1, 42).unwrap(),
        };
        assert!(snapshot.latest().is_none());
        let id = snapshot.append(first).unwrap();
        let saved = snapshot.encode();
        let mut restored = NotesActivitySnapshot::decode(&saved).unwrap();
        assert_eq!(restored.get(id), snapshot.get(id));
        assert_eq!(
            restored.get(id).unwrap().targets().collect::<Vec<_>>(),
            [first.note]
        );
        assert_eq!(restored.latest().unwrap().id(), id);
        let next = restored
            .append(NotesEdit {
                time: Timestamp::new(-2, 0).unwrap(),
                ..first
            })
            .unwrap();
        assert_eq!(next.get(), 2);
        assert_eq!(restored.latest().unwrap().id(), next);
        assert!(NotesActivitySnapshot::decode(&saved[..saved.len() - 1]).is_err());
        let mut corrupt = saved;
        corrupt[0] = 0;
        assert!(NotesActivitySnapshot::decode(&corrupt).is_err());
    }
}
