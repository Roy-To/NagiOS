//! Search over the app registry that Home lists.

use std::sync::Arc;

use super::{AppDescriptor, AppRegistry, RegistryError};
use crate::actions::CapabilityId;
use crate::localization::{Locale, LocalizationCatalog};
use crate::search::{
    ProviderAnswer, ProviderDescriptor, ProviderError, ProviderId, SearchAction, SearchCandidate,
    SearchCategory, SearchIdentity, SearchProvider, SearchQuery, SearchText,
};

/// Finds apps by name or description. The registry is read for every search, so
/// an app that was installed or removed is found or gone the next time.
pub struct AppSearchProvider {
    registry: Arc<dyn AppRegistry>,
    source_is_fixture: bool,
}

impl AppSearchProvider {
    pub const fn new(registry: Arc<dyn AppRegistry>, source_is_fixture: bool) -> Self {
        Self {
            registry,
            source_is_fixture,
        }
    }
}

impl SearchProvider for AppSearchProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: ProviderId::new("apps").expect("static provider id is valid"),
            priority: 30,
            required_capability: Some(
                CapabilityId::new("apps.discover").expect("static capability is valid"),
            ),
        }
    }

    fn search(&self, query: &SearchQuery) -> Result<Vec<SearchCandidate>, ProviderError> {
        self.answer(query).map(|answer| answer.candidates)
    }

    fn answer(&self, query: &SearchQuery) -> Result<ProviderAnswer, ProviderError> {
        if query.cancellation.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let listing = self.registry.available().map_err(|error| match error {
            RegistryError::BackendUnavailable => ProviderError::Unavailable,
            RegistryError::DuplicateAppId(_) | RegistryError::InvalidDescriptor(_) => {
                ProviderError::InvalidData
            }
        })?;
        let candidates = listing
            .apps
            .into_iter()
            .map(|app| SearchCandidate {
                identity: SearchIdentity::App(app.app_id),
                category: SearchCategory::Apps,
                text: search_text(&app, query.locale),
                modified_at_unix_seconds: None,
                workspace_ids: Vec::new(),
                visibility_capability: None,
                action: Some(SearchAction {
                    availability: app.availability.action_state(),
                    action: app.launch_action,
                    required_capability: app.launch_capability,
                }),
                preview: None,
                is_fixture: self.source_is_fixture,
            })
            .collect();
        Ok(ProviderAnswer {
            candidates,
            missing_key: listing.incomplete.then_some("home.apps_incomplete"),
        })
    }
}

fn search_text(app: &AppDescriptor, locale: Locale) -> SearchText {
    let catalog = LocalizationCatalog;
    let title = app.display_name(&catalog, locale);
    // A name from a manifest has no translation. Its app then has the one
    // description all such apps share, which would find every one of them.
    let named_by_manifest = app.manifest_name_fallback.is_some();
    let shared_description = named_by_manifest && app.manifest_description_fallback.is_none();
    let mut tags: Vec<_> = [Locale::EnUs, Locale::JaJp]
        .into_iter()
        .map(|other| app.display_name(&catalog, other))
        .filter(|name| *name != title)
        .collect();
    if !named_by_manifest {
        // Preserve the previous Japanese names as search terms.
        tags.extend(
            match app.localization_name_key.as_str() {
                "app.terminal" => Some("ターミナル"),
                "app.notes" => Some("ノート"),
                _ => None,
            }
            .map(str::to_owned),
        );
    }
    SearchText {
        subtitle: (!shared_description).then(|| app.description(&catalog, locale)),
        title,
        content: None,
        tags,
    }
}

#[cfg(test)]
mod tests;
