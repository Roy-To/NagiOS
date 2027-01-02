//! The Files owner projects only names, kinds, and opaque IDs for Home.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use libnagi::launch::LaunchRecord;
use nagi_files::{
    DurableSearchRecord, EntryKind, FilesError, FilesErrorKind, FilesSearchProvider, FilesService,
    Location, OwnerScopedSandboxProvider,
};
use nagi_home_owner_channel::{
    cut_text, FoundItem, FoundKind, HomeResult, SearchTarget, MAX_ITEMS_PER_TARGET,
};
use nagi_identity_session::SessionLeaseRevalidationHandle;

use super::super::super::files_app::LinuxUserFilesAuthorizer;
use super::super::files_owner::HomeSelection;
use super::{consent::SearchConsent, denials::SavedDenials, grants, ResourceResult};
use crate::profile_volume_notes_owner::AuthorizedFilesRoot;

pub(super) struct FilesSearch {
    root: AuthorizedFilesRoot,
    launch: LaunchRecord,
    session: Arc<SessionLeaseRevalidationHandle>,
    consent: Arc<SearchConsent>,
    denials: Arc<SavedDenials>,
}

impl FilesSearch {
    pub(super) fn new(
        root: AuthorizedFilesRoot,
        launch: LaunchRecord,
        session: Arc<SessionLeaseRevalidationHandle>,
        consent: Arc<SearchConsent>,
        denials: Arc<SavedDenials>,
    ) -> Self {
        Self {
            root,
            launch,
            session,
            consent,
            denials,
        }
    }

    fn allowed(&self) -> bool {
        self.consent.allows(SearchTarget::Files)
            && grants::launch_may_request_resource_search(&self.launch)
            && self.session.check_live().is_ok()
            && self.denials.permits(SearchTarget::Files)
    }

    pub(super) fn lookup(&self, text: &str, cancelled: &AtomicBool, result: &mut ResourceResult) {
        let mut check = || {
            // The provider enters the C1 effect for each operation. When it
            // calls back during traversal, do not try to enter that effect again.
            // The saved refusals need it too; they are read before and after.
            if cancelled.load(Ordering::Acquire)
                || !self.consent.allows(SearchTarget::Files)
                || !grants::launch_may_request_resource_search(&self.launch)
            {
                return Err(FilesError::new(FilesErrorKind::ProviderUnavailable));
            }
            Ok(())
        };
        if !self.allowed() {
            return;
        }
        let mut service = FilesService::new(
            OwnerScopedSandboxProvider::new(self.root.owner_only_scope()),
            LinuxUserFilesAuthorizer,
        );
        if let Ok(rows) = FilesSearchProvider::default().search_existing_ids(
            &mut service,
            &Location::root(),
            text,
            MAX_ITEMS_PER_TARGET,
            &mut check,
        ) {
            if self.allowed() {
                result.files = rows;
                result
                    .unavailable
                    .retain(|target| *target != SearchTarget::Files);
            }
        }
    }

    pub(super) fn open(&self, row: DurableSearchRecord) -> Option<HomeSelection> {
        if !self.allowed() {
            return None;
        }
        let mut service = FilesService::new(
            OwnerScopedSandboxProvider::new(self.root.owner_only_scope()),
            LinuxUserFilesAuthorizer,
        );
        let entry = service
            .resolve_durable_search_hit(&row.location, row.resource_id)
            .ok()?;
        if !matches!(entry.kind, EntryKind::File | EntryKind::Folder) || !self.allowed() {
            return None;
        }
        Some(HomeSelection {
            location: row.location,
            id: row.resource_id,
        })
    }

    pub(super) fn check_reply(&self, result: &mut ResourceResult) {
        if !self.allowed() {
            result.files.clear();
            if !result.unavailable.contains(&SearchTarget::Files) {
                result.unavailable.push(SearchTarget::Files);
            }
        }
    }
}

// A different live Home launch must never interpret an old channel's token.
static NEXT_REPLY: AtomicU64 = AtomicU64::new(1);

/// Only the current reply owns any mapping from these per-query tokens to the
/// Files owner's durable IDs and current locations.
#[derive(Default)]
pub(super) struct Selection {
    generation: u64,
    rows: Vec<DurableSearchRecord>,
}

impl Selection {
    pub(super) fn forget(&mut self) {
        self.rows.clear();
    }

    pub(super) fn reply(&mut self, result: ResourceResult) -> HomeResult {
        self.rows = result.files;
        let mut items = result.items;
        items.extend(self.rows.iter().enumerate().map(|(index, row)| {
            let (title, title_cut) = cut_text(&row.title);
            FoundItem {
                object_id: self.token(index),
                kind: if row.kind == EntryKind::Folder {
                    FoundKind::Folder
                } else {
                    FoundKind::File
                },
                title,
                title_cut,
                location: String::new(),
                location_cut: false,
                modified_unix_seconds: None,
                app_id: SearchTarget::Files.owner_app_id().to_owned(),
            }
        }));
        HomeResult::Found {
            items,
            unavailable: result.unavailable,
        }
    }

    pub(super) fn start(&mut self) -> std::io::Result<()> {
        self.forget();
        self.generation = NEXT_REPLY
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| std::io::Error::other("Home Files reply generation exhausted"))?;
        Ok(())
    }

    pub(super) fn take(&mut self, token: &str) -> Option<DurableSearchRecord> {
        let index = (0..self.rows.len()).find(|&index| self.token(index) == token)?;
        let row = self.rows.swap_remove(index);
        self.forget();
        Some(row)
    }

    fn token(&self, index: usize) -> String {
        format!("f{:016x}-{index}", self.generation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_files::DurableResourceId;

    #[test]
    fn files_projection_uses_a_new_opaque_token_for_each_reply() {
        let row = DurableSearchRecord {
            resource_id: DurableResourceId::from_owner_id("00000000000000000000000000000042")
                .unwrap(),
            title: "report.txt".into(),
            location: Location::parse("private/report.txt").unwrap(),
            kind: EntryKind::File,
            modified_at: Some(1),
        };
        let mut selection = Selection::default();
        let mut reply = || {
            selection.start().unwrap();
            let HomeResult::Found { mut items, .. } = selection.reply(ResourceResult {
                items: Vec::new(),
                files: vec![row.clone()],
                unavailable: Vec::new(),
            }) else {
                panic!("expected a Files result")
            };
            items.remove(0)
        };
        let first = reply();
        let second = reply();
        assert_ne!(first.object_id, second.object_id);
        assert!(selection.take(&first.object_id).is_none());
        assert_eq!(
            selection.take(&second.object_id).unwrap().resource_id,
            row.resource_id
        );
        assert!(selection.take(&second.object_id).is_none());
        assert_ne!(first.object_id, row.resource_id.to_string());
        assert_eq!(first.title, row.title);
        assert_eq!(first.kind, FoundKind::File);
        assert_eq!(first.app_id, SearchTarget::Files.owner_app_id());
        assert!(first.location.is_empty());
        assert_eq!(first.modified_unix_seconds, None);

        let mut other_session = Selection::default();
        other_session.start().unwrap();
        let later = other_session.reply(ResourceResult {
            items: Vec::new(),
            files: vec![row],
            unavailable: Vec::new(),
        });
        assert!(other_session.take(&second.object_id).is_none());
        let HomeResult::Found { items, .. } = later else {
            panic!("expected a Files result")
        };
        assert!(other_session.take(&items[0].object_id).is_some());
    }
}
