use std::fmt;
use std::sync::Arc;

use nagi_model::{ObjectId, WorkspaceId};

use crate::app::{AppError, NotesApp};
use crate::domain::{NoteSummary, Timestamp};
use crate::store::{NoteStore, StoreError};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchRecord {
    pub object_id: ObjectId,
    pub title: String,
    pub text: String,
    pub modified_at: Timestamp,
    pub workspace_id: Option<WorkspaceId>,
    pub workspace_ids: Vec<WorkspaceId>,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchHit {
    pub object_id: ObjectId,
    pub block_id: Option<ObjectId>,
    pub title: String,
    pub snippet: String,
    pub modified_at: Timestamp,
    pub workspace_id: Option<WorkspaceId>,
    pub workspace_ids: Vec<WorkspaceId>,
    pub tags: Vec<String>,
}

/// The only note fields the Home owner needs to present a title match.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HomeNoteTitle {
    pub object_id: ObjectId,
    pub title: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SearchError {
    Store(StoreError),
    App(AppError),
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => error.fmt(f),
            Self::App(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SearchError {}

pub trait SearchProvider: Send + Sync {
    fn records(&self) -> Result<Vec<SearchRecord>, SearchError>;
    fn search(&self, query: &str) -> Result<Vec<SearchHit>, SearchError>;
}

/// Search adapter for the shared Nagi Search service. It emits only stable
/// object/block identities, title, text, modification time, and workspace
/// metadata. It does not own or embed a search index.
pub struct NotesSearchProvider {
    store: Option<Arc<dyn NoteStore>>,
    app: Option<Arc<NotesApp>>,
}

impl NotesSearchProvider {
    pub fn new(store: Arc<dyn NoteStore>) -> Self {
        Self {
            store: Some(store),
            app: None,
        }
    }

    /// Include dirty open documents immediately; the shared search service
    /// remains responsible for indexing and ranking provider records.
    pub fn for_app(app: Arc<NotesApp>) -> Self {
        Self {
            store: None,
            app: Some(app),
        }
    }

    /// Searches only the summaries of the Notes owner's own profile.
    /// The owner supplies its live Session and provider-consent check. A
    /// failed check discards the whole result, including its size.
    pub fn search_titles_for_home(
        &self,
        query: &str,
        limit: usize,
        mut check_permission: impl FnMut() -> Result<(), StoreError>,
    ) -> Result<Vec<HomeNoteTitle>, StoreError> {
        check_permission()?;
        let query = normalize_search_text(query);
        let terms: Vec<_> = query.split_whitespace().collect();
        if terms.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let summaries = self.list_notes().map_err(|error| match error {
            SearchError::Store(error) => error,
            SearchError::App(_) => StoreError::Unavailable,
        })?;
        let mut matches: Vec<_> = summaries
            .into_iter()
            .filter(|note| !note.deleted)
            .filter_map(|note| {
                let title = normalize_search_text(&note.title);
                terms
                    .iter()
                    .all(|term| title.contains(term))
                    .then_some((title == query, note))
            })
            .collect();
        // Home can only rank the candidates that survive this provider's limit.
        matches.sort_by_key(|(exact, note)| {
            (
                std::cmp::Reverse(*exact),
                std::cmp::Reverse(note.updated_at),
                note.id.0,
            )
        });
        let matches = matches
            .into_iter()
            .take(limit)
            .map(|(_, note)| HomeNoteTitle {
                object_id: note.id,
                title: note.title,
            })
            .collect();
        check_permission()?;
        Ok(matches)
    }

    fn list_notes(&self) -> Result<Vec<NoteSummary>, SearchError> {
        if let Some(app) = &self.app {
            app.list_notes().map_err(SearchError::App)
        } else {
            self.store
                .as_ref()
                .expect("store-backed provider has a store")
                .list(false)
                .map_err(SearchError::Store)
        }
    }

    fn load_note(&self, id: ObjectId) -> Result<Option<crate::domain::NoteDocument>, SearchError> {
        let note = if let Some(app) = &self.app {
            match app.get_note(id) {
                Ok(note) => Some(note),
                Err(AppError::NotFound(_) | AppError::Deleted(_)) => None,
                Err(error) => return Err(SearchError::App(error)),
            }
        } else {
            self.store
                .as_ref()
                .expect("store-backed provider has a store")
                .load(id)
                .map_err(SearchError::Store)?
        };
        Ok(note.filter(|note| !note.deleted))
    }
}

impl SearchProvider for NotesSearchProvider {
    fn records(&self) -> Result<Vec<SearchRecord>, SearchError> {
        let mut records = Vec::new();
        for summary in self.list_notes()? {
            let Some(note) = self.load_note(summary.id)? else {
                continue;
            };
            let text = note.search_text();
            records.push(SearchRecord {
                object_id: note.id,
                title: note.title,
                text,
                modified_at: note.updated_at,
                workspace_id: note.workspace_id,
                workspace_ids: note.workspace_ids,
                tags: note.tags,
            });
        }
        Ok(records)
    }

    fn search(&self, query: &str) -> Result<Vec<SearchHit>, SearchError> {
        let terms = normalize_search_text(query)
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let mut hits = Vec::new();
        for summary in self.list_notes()? {
            let note = match self.load_note(summary.id) {
                Ok(Some(note)) => note,
                Ok(None) | Err(SearchError::App(AppError::DocumentBusy(_))) => continue,
                Err(error) => return Err(error),
            };
            let title_matches = contains_terms(&note.title, &terms);
            let matching_tags = note
                .tags
                .iter()
                .filter(|tag| contains_terms(tag, &terms))
                .cloned()
                .collect::<Vec<_>>();
            let block_texts = note
                .blocks
                .iter()
                .map(|block| (block.id, block.search_text()))
                .collect::<Vec<_>>();
            if title_matches || !matching_tags.is_empty() {
                let snippet = if title_matches {
                    bounded_snippet(&note.title, &terms, 160)
                } else {
                    bounded_snippet(&matching_tags.join(", "), &terms, 160)
                };
                hits.push(SearchHit {
                    object_id: note.id,
                    block_id: None,
                    title: note.title.clone(),
                    snippet,
                    modified_at: note.updated_at,
                    workspace_id: note.workspace_id,
                    workspace_ids: note.workspace_ids.clone(),
                    tags: note.tags.clone(),
                });
            }
            let mut direct_match = title_matches || !matching_tags.is_empty();
            for (block_id, text) in &block_texts {
                if !contains_terms(text, &terms) {
                    continue;
                }
                direct_match = true;
                hits.push(SearchHit {
                    object_id: note.id,
                    block_id: Some(*block_id),
                    title: note.title.clone(),
                    snippet: bounded_snippet(text, &terms, 160),
                    modified_at: note.updated_at,
                    workspace_id: note.workspace_id,
                    workspace_ids: note.workspace_ids.clone(),
                    tags: note.tags.clone(),
                });
            }
            if !direct_match {
                let body = block_texts
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                let text = note_search_text(&note, &body);
                if contains_terms(&text, &terms) {
                    hits.push(SearchHit {
                        object_id: note.id,
                        block_id: None,
                        title: note.title.clone(),
                        snippet: bounded_snippet(&text, &terms, 160),
                        modified_at: note.updated_at,
                        workspace_id: note.workspace_id,
                        workspace_ids: note.workspace_ids.clone(),
                        tags: note.tags.clone(),
                    });
                }
            }
        }
        hits.sort_by(|left, right| {
            right
                .modified_at
                .cmp(&left.modified_at)
                .then_with(|| left.object_id.0.cmp(&right.object_id.0))
                .then_with(|| {
                    left.block_id
                        .map(|id| id.0)
                        .cmp(&right.block_id.map(|id| id.0))
                })
        });
        Ok(hits)
    }
}

fn contains_terms(text: &str, terms: &[String]) -> bool {
    let text = normalize_search_text(text);
    terms.iter().all(|term| text.contains(term))
}

/// Search evidence spread across a note's title, tags and blocks. The public
/// hit keeps its existing note title and stable object identity; a distributed
/// match has no single block id.
fn note_search_text(note: &crate::domain::NoteDocument, body: &str) -> String {
    let tags = note.tags.join(" ");
    [note.title.as_str(), tags.as_str(), body]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Match the shared Search query canonical form without retaining normalized
/// user text. Japanese and all other non-ASCII-width scripts remain intact.
fn normalize_search_text(value: &str) -> String {
    normalize_search_text_impl(value, false).0
}

fn normalize_search_text_with_origins(value: &str) -> (String, Vec<usize>) {
    normalize_search_text_impl(value, true)
}

fn normalize_search_text_impl(value: &str, keep_origins: bool) -> (String, Vec<usize>) {
    let mut normalized = String::with_capacity(value.len());
    let mut origins = if keep_origins {
        Vec::with_capacity(value.len())
    } else {
        Vec::new()
    };
    let mut prior_space = true;
    for (origin, character) in value.chars().enumerate() {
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
                if keep_origins {
                    origins.push(origin);
                }
            }
            prior_space = true;
        } else {
            for folded in character.to_lowercase() {
                normalized.push(folded);
                if keep_origins {
                    origins.push(origin);
                }
            }
            prior_space = false;
        }
    }
    if normalized.ends_with(' ') {
        normalized.pop();
        if keep_origins {
            origins.pop();
        }
    }
    (normalized, origins)
}

/// Keep the visible text around each first query-term match within `limit`
/// characters, joining distant matches with an ellipsis.
fn bounded_snippet(text: &str, terms: &[String], limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    let characters = text.chars().collect::<Vec<_>>();
    if characters.len() <= limit {
        return text.to_owned();
    }

    let (normalized, origins) = normalize_search_text_with_origins(text);
    let mut ranges = Vec::new();
    for term in terms {
        let Some(start) = normalized.find(term) else {
            continue;
        };
        let end = start + term.len();
        let normalized_start = normalized[..start].chars().count();
        let normalized_end = normalized_start + normalized[start..end].chars().count();
        let (Some(origin_start), Some(origin_end)) = (
            origins.get(normalized_start),
            origins.get(normalized_end - 1),
        ) else {
            continue;
        };
        ranges.push((*origin_start, origin_end + 1));
    }
    if ranges.is_empty() {
        return clipped_snippet(&characters, limit);
    }

    ranges.sort_unstable();
    let mut merged = Vec::<(usize, usize)>::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    ranges = merged;

    let mut snippet = render_match_ranges(&characters, &ranges);
    if snippet.chars().count() > limit {
        return clipped_snippet(&characters, limit);
    }

    while snippet.chars().count() < limit {
        let mut progressed = false;
        for index in 0..ranges.len() {
            let left_bound = if index == 0 { 0 } else { ranges[index - 1].1 };
            if ranges[index].0 > left_bound {
                ranges[index].0 -= 1;
                let candidate = render_match_ranges(&characters, &ranges);
                if candidate.chars().count() <= limit {
                    snippet = candidate;
                    progressed = true;
                } else {
                    ranges[index].0 += 1;
                }
            }

            let right_bound = ranges
                .get(index + 1)
                .map(|next| next.0)
                .unwrap_or(characters.len());
            if ranges[index].1 < right_bound {
                ranges[index].1 += 1;
                let candidate = render_match_ranges(&characters, &ranges);
                if candidate.chars().count() <= limit {
                    snippet = candidate;
                    progressed = true;
                } else {
                    ranges[index].1 -= 1;
                }
            }
        }
        if !progressed {
            break;
        }
    }
    snippet
}

fn render_match_ranges(characters: &[char], ranges: &[(usize, usize)]) -> String {
    let mut snippet = String::new();
    if ranges.first().is_some_and(|range| range.0 > 0) {
        snippet.push('…');
    }
    let mut previous_end = None;
    for &(start, end) in ranges {
        if previous_end.is_some_and(|previous| previous < start) {
            snippet.push('…');
        }
        snippet.extend(&characters[start..end]);
        previous_end = Some(end);
    }
    if ranges
        .last()
        .is_some_and(|range| range.1 < characters.len())
    {
        snippet.push('…');
    }
    snippet
}

fn clipped_snippet(characters: &[char], limit: usize) -> String {
    let mut snippet = characters
        .iter()
        .take(limit.saturating_sub(1))
        .collect::<String>();
    snippet.push('…');
    snippet
}
