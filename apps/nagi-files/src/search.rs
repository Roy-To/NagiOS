use std::{borrow::Cow, cmp::Ordering};

use crate::{
    CapabilityAuthorizer, EntryKind, FileEntry, FilesError, FilesErrorKind, FilesService,
    FilesystemProvider, ListingCursor, ListingDirection, ListingPage, Location, ResourceId,
};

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
        let query = normalize_search_text(query);
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let mut pending = vec![(start.clone(), 0usize, None)];
        let mut records = Vec::new();
        while let Some((location, depth, cursor)) = pending.pop() {
            let listing = match check_active.as_deref_mut() {
                Some(check) => {
                    check()?;
                    service.list_page_cancellable(
                        &location,
                        cursor.as_ref(),
                        if cursor.is_some() {
                            ListingDirection::After
                        } else {
                            ListingDirection::First
                        },
                        check,
                    )
                }
                None => service.list(&location).map(|entries| ListingPage {
                    entries,
                    has_previous: false,
                    has_next: false,
                }),
            };
            let page = match listing {
                Ok(page) => page,
                Err(error)
                    if matches!(
                        error.kind,
                        FilesErrorKind::PermissionDenied
                            | FilesErrorKind::PermissionRequired
                            | FilesErrorKind::CapabilityUnavailable
                    ) =>
                {
                    // Omit inaccessible subtrees completely. Search does not
                    // reveal that their names or children exist.
                    continue;
                }
                Err(error)
                    if depth > 0
                        && matches!(
                            error.kind,
                            FilesErrorKind::NotFound
                                | FilesErrorKind::NotDirectory
                                | FilesErrorKind::SymlinkNotAllowed
                        ) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            };
            if page.has_next {
                if let Some(last) = page.entries.last() {
                    pending.push((location, depth, Some(ListingCursor::from_entry(last))));
                }
            }
            for entry in page.entries {
                if let Some(check) = check_active.as_deref_mut() {
                    check()?;
                }
                let child = entry.child_location();
                if entry.kind != EntryKind::Symlink && matches_query(&entry, &child, &query) {
                    match service.metadata(&child) {
                        Ok(authorized_entry)
                            if authorized_entry.id == entry.id
                                && authorized_entry.child_location() == child
                                && authorized_entry.kind != EntryKind::Symlink
                                && matches_query(&authorized_entry, &child, &query) =>
                        {
                            records.push(SearchRecord {
                                resource_id: authorized_entry.id,
                                title: authorized_entry.name.to_string(),
                                location: child.clone(),
                                kind: authorized_entry.kind,
                                size_bytes: authorized_entry.size_bytes,
                                modified_at: authorized_entry.modified_at,
                                tags: authorized_entry.tags,
                            });
                        }
                        Ok(_) => {}
                        Err(error)
                            if matches!(
                                error.kind,
                                FilesErrorKind::PermissionDenied
                                    | FilesErrorKind::PermissionRequired
                                    | FilesErrorKind::CapabilityUnavailable
                                    | FilesErrorKind::NotFound
                                    | FilesErrorKind::NotDirectory
                                    | FilesErrorKind::SymlinkNotAllowed
                            ) => {}
                        Err(error) => return Err(error),
                    }
                }
                if records.len() > limit.saturating_mul(2) {
                    retain_highest_ranked(&mut records, &query, limit);
                }
                if entry.kind == EntryKind::Folder && depth < self.max_depth {
                    pending.push((child, depth + 1, None));
                }
            }
        }
        retain_highest_ranked(&mut records, &query, limit);
        if let Some(check) = check_active {
            check()?;
        }
        Ok(records)
    }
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
    use super::normalize_search_text;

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
