use crate::{
    CapabilityAuthorizer, EntryKind, FilesError, FilesErrorKind, FilesService, FilesystemProvider,
    Location, ResourceId,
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
        let query = normalize_search_text(query);
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let mut pending = vec![(start.clone(), 0usize)];
        let mut records = Vec::new();
        while let Some((location, depth)) = pending.pop() {
            let entries = match service.list(&location) {
                Ok(entries) => entries,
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
            for entry in entries {
                let child = entry.child_location();
                if (normalize_search_text(entry.name.as_str()).contains(&query)
                    || normalize_search_text(child.as_str()).contains(&query)
                    || entry
                        .tags
                        .iter()
                        .any(|tag| normalize_search_text(tag).contains(&query)))
                    && entry.kind != EntryKind::Symlink
                {
                    match service.metadata(&child) {
                        Ok(authorized_entry) => records.push(SearchRecord {
                            resource_id: authorized_entry.id,
                            title: authorized_entry.name.to_string(),
                            location: child.clone(),
                            kind: authorized_entry.kind,
                            size_bytes: authorized_entry.size_bytes,
                            modified_at: authorized_entry.modified_at,
                            tags: authorized_entry.tags,
                        }),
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
                if entry.kind == EntryKind::Folder && depth < self.max_depth {
                    pending.push((child, depth + 1));
                }
            }
        }
        records.sort_by(|left, right| {
            let left_exact = normalize_search_text(&left.title) == query;
            let right_exact = normalize_search_text(&right.title) == query;
            right_exact
                .cmp(&left_exact)
                .then_with(|| {
                    normalize_search_text(&left.title).cmp(&normalize_search_text(&right.title))
                })
                .then_with(|| left.location.cmp(&right.location))
        });
        records.truncate(limit);
        Ok(records)
    }
}

/// Match the shared Search query canonical form without retaining normalized
/// user text. Japanese and all other non-ASCII-width scripts remain intact.
fn normalize_search_text(value: &str) -> String {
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
    normalized
}
