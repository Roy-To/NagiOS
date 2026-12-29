use std::{borrow::Cow, cmp::Ordering};

use crate::{
    CapabilityAuthorizer, DurableResourceId, EntryKind, FileEntry, FilesError, FilesErrorKind,
    FilesService, FilesystemProvider, Location, ResourceId,
};

pub const MAX_SEARCH_QUERY_BYTES: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchRecord {
    pub resource_id: ResourceId,
    pub title: String,
    pub location: Location,
    pub kind: EntryKind,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<i64>,
    pub tags: Vec<String>,
}

/// A current, authorized Files search hit suitable for an owner consumer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DurableSearchRecord {
    pub resource_id: DurableResourceId,
    pub title: String,
    pub location: Location,
    pub kind: EntryKind,
    pub modified_at: Option<i64>,
}

pub struct FilesSearchProvider {
    pub max_depth: usize,
}

impl Default for FilesSearchProvider {
    fn default() -> Self {
        Self { max_depth: 64 }
    }
}

impl FilesSearchProvider {
    pub fn search<P, A>(
        &self,
        service: &mut FilesService<P, A>,
        start: &Location,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchRecord>, FilesError>
    where
        P: FilesystemProvider,
        A: CapabilityAuthorizer,
    {
        self.search_inner(service, start, query, limit, None)
    }

    /// Uses the owner's streaming list path and returns no partial results if
    /// the caller's deadline, session, or authorization stops the search.
    pub(crate) fn search_cancellable<P, A>(
        &self,
        service: &mut FilesService<P, A>,
        start: &Location,
        query: &str,
        limit: usize,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<Vec<SearchRecord>, FilesError>
    where
        P: FilesystemProvider,
        A: CapabilityAuthorizer,
    {
        self.search_inner(service, start, query, limit, Some(check_active))
    }

    /// Search through the existing bounded traversal, then observe each
    /// returned entry again under Read. Dispatchers must pass their existing
    /// live grant and cancellation check. No result survives a failed check.
    pub fn search_durable<P, A>(
        &self,
        service: &mut FilesService<P, A>,
        start: &Location,
        query: &str,
        limit: usize,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<Vec<DurableSearchRecord>, FilesError>
    where
        P: FilesystemProvider,
        A: CapabilityAuthorizer,
    {
        check_active()?;
        let limit = limit.min(crate::backend::DIRECTORY_PAGE_SIZE);
        let ranked = self.search_cancellable(service, start, query, limit, check_active)?;
        let query = normalize_search_text(query);
        let mut records = Vec::with_capacity(ranked.len());
        for candidate in ranked {
            check_active()?;
            if !matches!(candidate.kind, EntryKind::File | EntryKind::Folder) {
                continue;
            }
            match service.observe_current_durable_resource(
                start,
                &candidate.location,
                candidate.resource_id,
            ) {
                Ok((entry, resource_id))
                    if entry.id == candidate.resource_id
                        && entry.child_location() == candidate.location
                        && matches!(entry.kind, EntryKind::File | EntryKind::Folder)
                        && matches_query(&entry, &candidate.location, &query) =>
                {
                    records.push(DurableSearchRecord {
                        resource_id,
                        title: entry.name.to_string(),
                        location: candidate.location,
                        kind: entry.kind,
                        modified_at: entry.modified_at,
                    });
                }
                Ok(_) => {}
                Err(error)
                    if inaccessible(error.kind)
                        || vanished(error.kind)
                        || error.kind == FilesErrorKind::Conflict => {}
                Err(error) => return Err(error),
            }
        }
        check_active()?;
        Ok(records)
    }

    fn search_inner<P, A>(
        &self,
        service: &mut FilesService<P, A>,
        start: &Location,
        query: &str,
        limit: usize,
        mut check_active: Option<&mut dyn FnMut() -> Result<(), FilesError>>,
    ) -> Result<Vec<SearchRecord>, FilesError>
    where
        P: FilesystemProvider,
        A: CapabilityAuthorizer,
    {
        if query.len() > MAX_SEARCH_QUERY_BYTES {
            return Err(FilesError::new(FilesErrorKind::InvalidName));
        }
        let query = normalize_search_text(query);
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let mut pending = vec![(start.clone(), 0usize)];
        let mut records = Vec::new();
        while let Some((location, depth)) = pending.pop() {
            if let Some(check) = check_active.as_deref_mut() {
                check()?;
            }
            let mut matches = Vec::new();
            let parent_count = pending.len();
            let mut halted = None;
            let scan = service.visit_search_entries(&location, |entry, metadata| {
                if let Some(check) = check_active.as_deref_mut() {
                    if let Err(error) = check() {
                        halted = Some(error.clone());
                        return Err(error);
                    }
                }

                let child = entry.child_location();
                if entry.kind != EntryKind::Symlink && matches_query(&entry, &child, &query) {
                    match metadata(&child) {
                        Ok(authorized_entry)
                            if authorized_entry.id == entry.id
                                && authorized_entry.child_location() == child
                                && authorized_entry.kind != EntryKind::Symlink
                                && matches_query(&authorized_entry, &child, &query) =>
                        {
                            matches.push(SearchRecord {
                                resource_id: authorized_entry.id,
                                title: authorized_entry.name.to_string(),
                                location: child.clone(),
                                kind: authorized_entry.kind,
                                size_bytes: authorized_entry.size_bytes,
                                modified_at: authorized_entry.modified_at,
                                tags: authorized_entry.tags,
                            });
                            if matches.len() > limit.saturating_mul(2) {
                                retain_highest_ranked(&mut matches, &query, limit);
                            }
                        }
                        Ok(_) => {}
                        Err(error) if inaccessible(error.kind) || vanished(error.kind) => {}
                        Err(error) => return Err(error),
                    }
                }
                if entry.kind == EntryKind::Folder && depth < self.max_depth {
                    pending.push((child, depth + 1));
                }
                Ok(())
            });
            if let Some(error) = halted {
                return Err(error);
            }
            match scan {
                Ok(()) => {
                    records.append(&mut matches);
                    if records.len() > limit.saturating_mul(2) {
                        retain_highest_ranked(&mut records, &query, limit);
                    }
                }
                Err(error) if inaccessible(error.kind) || (depth > 0 && vanished(error.kind)) => {
                    pending.truncate(parent_count);
                }
                Err(error) => return Err(error),
            }
        }
        retain_highest_ranked(&mut records, &query, limit);
        if let Some(check) = check_active {
            check()?;
        }
        Ok(records)
    }
}

fn inaccessible(kind: FilesErrorKind) -> bool {
    matches!(
        kind,
        FilesErrorKind::PermissionDenied
            | FilesErrorKind::PermissionRequired
            | FilesErrorKind::CapabilityUnavailable
    )
}

fn vanished(kind: FilesErrorKind) -> bool {
    matches!(
        kind,
        FilesErrorKind::NotFound | FilesErrorKind::NotDirectory | FilesErrorKind::SymlinkNotAllowed
    )
}

fn retain_highest_ranked(records: &mut Vec<SearchRecord>, query: &str, limit: usize) {
    records.sort_by(|left, right| compare_rank(left, right, query));
    records.truncate(limit);
}

fn compare_rank(left: &SearchRecord, right: &SearchRecord, query: &str) -> Ordering {
    let left_title = normalize_search_text(&left.title);
    let right_title = normalize_search_text(&right.title);
    (right_title == query)
        .cmp(&(left_title == query))
        .then_with(|| left_title.cmp(&right_title))
        .then_with(|| left.location.cmp(&right.location))
}

fn matches_query(entry: &FileEntry, location: &Location, query: &str) -> bool {
    normalize_search_text(entry.name.as_str()).contains(query)
        || normalize_search_text(location.as_str()).contains(query)
        || entry
            .tags
            .iter()
            .any(|tag| normalize_search_text(tag).contains(query))
}

/// Match the shared Search query canonical form without retaining normalized
/// user text. Japanese and all other non-ASCII-width scripts remain intact.
fn normalize_search_text(value: &str) -> Cow<'_, str> {
    if value
        .bytes()
        .all(|byte| byte.is_ascii_graphic() && !byte.is_ascii_uppercase())
    {
        return Cow::Borrowed(value);
    }

    let mut normalized = String::with_capacity(value.len());
    let mut prior_space = true;
    for character in value.chars() {
        let character = if character == '\u{3000}' {
            ' '
        } else if ('\u{ff01}'..='\u{ff5e}').contains(&character) {
            char::from_u32(character as u32 - 0xfee0).unwrap_or(character)
        } else {
            character
        };
        if character.is_whitespace() {
            if !prior_space {
                normalized.push(' ');
            }
            prior_space = true;
        } else {
            for folded in character.to_lowercase() {
                normalized.push(folded);
            }
            prior_space = false;
        }
    }
    if normalized.ends_with(' ') {
        normalized.pop();
    }
    Cow::Owned(normalized)
}

#[cfg(test)]
mod tests {
    use super::{
        normalize_search_text, FilesError, FilesErrorKind, FilesSearchProvider, FilesService,
        Location,
    };

    #[test]
    fn durable_search_checks_the_dispatchers_live_grant_even_for_an_empty_query() {
        let mut service = FilesService::new(
            crate::InMemoryProvider::new(),
            crate::CapabilitySet::from_grants([]),
        );
        let error = FilesSearchProvider::default()
            .search_durable(&mut service, &Location::root(), "", 1, &mut || {
                Err(FilesError::new(FilesErrorKind::PermissionDenied))
            })
            .unwrap_err();
        assert_eq!(error.kind, FilesErrorKind::PermissionDenied);
    }

    #[test]
    fn durable_search_rechecks_cancellation_and_parent_enumeration_after_ranking() {
        use crate::{
            CapabilityAuthorizer, CapabilityRequest, CapabilityRight, InMemoryProvider,
            PermissionDecision,
        };
        use std::cell::Cell;

        struct SearchPolicy<'a> {
            start: &'a Location,
            enumerate: &'a Cell<bool>,
        }
        impl CapabilityAuthorizer for SearchPolicy<'_> {
            fn decide(&self, request: &CapabilityRequest) -> PermissionDecision {
                if request.right == CapabilityRight::Read
                    || (request.right == CapabilityRight::Enumerate
                        && request.location == *self.start
                        && self.enumerate.get())
                {
                    PermissionDecision::Allow
                } else {
                    PermissionDecision::Deny
                }
            }
        }

        let start = Location::parse("records").unwrap();
        let entry = Location::parse("records/budget.txt").unwrap();
        let mut provider = InMemoryProvider::new();
        provider.insert_folder(&start).unwrap();
        provider.insert_file(&entry, b"budget").unwrap();
        let enumerate = Cell::new(true);
        let mut files = FilesService::new(
            provider,
            SearchPolicy {
                start: &start,
                enumerate: &enumerate,
            },
        );
        let search = FilesSearchProvider::default();
        let mut ranking_checks = 0;
        let ranked = search
            .search_cancellable(&mut files, &start, "budget", 1, &mut || {
                ranking_checks += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(ranked[0].location, entry);
        assert_eq!(
            search
                .search_durable(&mut files, &start, "budget", 1, &mut || Ok(()))
                .unwrap_err()
                .kind,
            FilesErrorKind::ProviderUnavailable,
        );

        let mut cancelled_checks = 0;
        assert_eq!(
            search
                .search_durable(&mut files, &start, "budget", 1, &mut || {
                    cancelled_checks += 1;
                    if cancelled_checks == ranking_checks + 2 {
                        return Err(FilesError::new(FilesErrorKind::Cancelled));
                    }
                    Ok(())
                })
                .unwrap_err()
                .kind,
            FilesErrorKind::Cancelled,
        );

        let mut checks = 0;
        let results = search
            .search_durable(&mut files, &start, "budget", 1, &mut || {
                checks += 1;
                if checks == ranking_checks + 2 {
                    enumerate.set(false);
                }
                Ok(())
            })
            .unwrap();
        assert!(!enumerate.get());
        assert!(results.is_empty());
    }

    #[test]
    fn search_normalization_reuses_simple_ascii_and_preserves_unicode_rules() {
        let simple = String::from("archive/plan.txt");
        let normalized = normalize_search_text(&simple);
        assert_eq!(normalized, simple);
        assert_eq!(normalized.as_bytes().as_ptr(), simple.as_bytes().as_ptr());
        assert_eq!(
            normalize_search_text("　ＰＬＡＮ\tメモ / ÉTÉ  "),
            "plan メモ / été"
        );
        assert_eq!(normalize_search_text("a\u{000b}b"), "a b");
    }
}
