use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use libnagi::launch::LaunchRecord;
use nagi_home_owner_channel::{
    cut_text, FoundItem, FoundKind, HomeResult, SearchTarget, MAX_ITEMS_PER_TARGET,
};
use nagi_identity_session::SessionLeaseRevalidationHandle;
use nagi_model::ObjectId;

use super::super::notes_owner::HomeNotesSearch;
use super::{consent::SearchConsent, grants, ResourceResult};

pub(super) struct NotesSearch {
    notes: HomeNotesSearch,
    launch: LaunchRecord,
    session: Arc<SessionLeaseRevalidationHandle>,
    consent: Arc<SearchConsent>,
}

impl NotesSearch {
    pub(super) fn new(
        notes: HomeNotesSearch,
        launch: LaunchRecord,
        session: Arc<SessionLeaseRevalidationHandle>,
        consent: Arc<SearchConsent>,
    ) -> Self {
        Self {
            notes,
            launch,
            session,
            consent,
        }
    }

    fn allowed(&self) -> bool {
        self.consent.allows(SearchTarget::Notes)
            && grants::may_request_resource_search(
                self.launch.app_id,
                crate::supervisor::check_grant(
                    self.launch.app_id,
                    self.launch.app_session_id,
                    grants::RESOURCE_SEARCH,
                ),
            )
            && self.session.check_live().is_ok()
    }

    pub(super) fn lookup(
        &self,
        text: &str,
        targets: &[SearchTarget],
        cancelled: &AtomicBool,
    ) -> ResourceResult {
        let mut unavailable = targets.to_vec();
        let mut items = Vec::new();
        if targets.contains(&SearchTarget::Notes) {
            let permitted = || !cancelled.load(Ordering::Acquire) && self.allowed();
            if let Ok(rows) = self.notes.search(text, MAX_ITEMS_PER_TARGET, permitted) {
                items = rows.into_iter().map(project_title).collect();
                unavailable.retain(|target| *target != SearchTarget::Notes);
            }
        }
        ResourceResult { items, unavailable }
    }

    pub(super) fn check_reply(&self, result: HomeResult, targets: &[SearchTarget]) -> HomeResult {
        if targets.contains(&SearchTarget::Notes) && !self.allowed() {
            return hide_notes(result);
        }
        result
    }

    pub(super) fn open(&self, id: &str) -> Option<ObjectId> {
        self.notes.open(decode_id(id)?, || self.allowed())
    }
}

fn hide_notes(mut result: HomeResult) -> HomeResult {
    if let HomeResult::Found { items, unavailable } = &mut result {
        items.retain(|item| item.kind.target() != SearchTarget::Notes);
        if !unavailable.contains(&SearchTarget::Notes) {
            unavailable.push(SearchTarget::Notes);
        }
    }
    result
}

fn project_title(row: nagi_notes::HomeNoteTitle) -> FoundItem {
    let (title, title_cut) = cut_text(&row.title);
    FoundItem {
        object_id: format!("{:016x}", row.object_id.0),
        kind: FoundKind::Note,
        title,
        title_cut,
        location: String::new(),
        location_cut: false,
        modified_unix_seconds: None,
        app_id: SearchTarget::Notes.owner_app_id().to_owned(),
    }
}

fn decode_id(id: &str) -> Option<ObjectId> {
    let value = u64::from_str_radix(id, 16).ok()?;
    (format!("{value:016x}") == id).then_some(ObjectId(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_revoked_notes_provider_leaves_no_rows_and_preserves_files() {
        let note = project_title(nagi_notes::HomeNoteTitle {
            object_id: ObjectId(68),
            title: "Notes only".into(),
        });
        let file = FoundItem {
            kind: FoundKind::File,
            app_id: SearchTarget::Files.owner_app_id().into(),
            title: "Files only".into(),
            ..note.clone()
        };
        let denied = hide_notes(HomeResult::Found {
            items: vec![note, file.clone()],
            unavailable: Vec::new(),
        });
        assert_eq!(
            denied,
            HomeResult::Found {
                items: vec![file],
                unavailable: vec![SearchTarget::Notes],
            }
        );
        assert_eq!(hide_notes(denied.clone()), denied);
    }

    #[test]
    fn only_the_notes_title_and_opaque_id_are_projected() {
        let result = project_title(nagi_notes::HomeNoteTitle {
            object_id: ObjectId(68),
            title: "旅行".repeat(200),
        });
        assert_eq!(decode_id(&result.object_id), Some(ObjectId(68)));
        assert_eq!(result.kind, FoundKind::Note);
        assert_eq!(result.app_id, SearchTarget::Notes.owner_app_id());
        assert!(result.title_cut);
        assert!("旅行".repeat(200).starts_with(&result.title));
        assert!(result.location.is_empty());
        assert_eq!(result.modified_unix_seconds, None);
        assert_eq!(decode_id("44"), None);
        assert_eq!(decode_id("+000000000000044"), None);
    }
}
