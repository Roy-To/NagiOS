use std::sync::Arc;

use nagi_model::{AppId, ObjectId, WorkspaceId};

use crate::actions::{ActionAvailability, CapabilityContext, CapabilityId, TypedAction};
use crate::localization::{Locale, LocalizationCatalog};
use crate::registry::{AppDescriptor, AppRegistry, RegistryError};
use crate::search::{
    SearchCoordinator, SearchError, SearchProvider, SearchQuery, SearchRequestId, SearchResponse,
};

/// A Home projection over the shared Workspace/Object identities. This is a
/// read model only; it does not introduce a second workspace store.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceReference {
    pub workspace_id: WorkspaceId,
    pub title: String,
    pub related_object_count: usize,
    pub last_active_unix_seconds: Option<u64>,
    pub visibility_capability: Option<CapabilityId>,
    pub open_capability: Option<CapabilityId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContinuationReference {
    pub object_id: ObjectId,
    pub app_id: AppId,
    pub title: String,
    pub subtitle: Option<String>,
    pub workspace_id: Option<WorkspaceId>,
    pub last_opened_unix_seconds: Option<u64>,
    pub availability: ActionAvailability,
    pub visibility_capability: Option<CapabilityId>,
    pub open_capability: Option<CapabilityId>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HomeData {
    pub current_workspace: Option<WorkspaceReference>,
    pub continuations: Vec<ContinuationReference>,
}

pub trait HomeDataSource: Send + Sync {
    /// Implementations must apply their platform visibility policy before
    /// returning workspace and continuation metadata.
    fn snapshot(&self, capabilities: &CapabilityContext) -> Result<HomeData, HomeError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HomeError {
    Registry(RegistryError),
    DataSourceUnavailable,
    Search(SearchError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HomeQuickAction {
    pub localization_key: &'static str,
    pub action: Option<TypedAction>,
    pub required_capability: Option<CapabilityId>,
    pub availability: ActionAvailability,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HomeApp {
    pub descriptor: AppDescriptor,
    pub action_availability: ActionAvailability,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HomeSnapshot {
    pub current_workspace: Option<WorkspaceReference>,
    pub continuations: Vec<ContinuationReference>,
    /// The workspace and the continuations could not be read, so that both are
    /// unknown rather than absent. The apps come from another source.
    pub workspace_unavailable: bool,
    pub apps: Vec<HomeApp>,
    /// Some apps could not be read, so `apps` may lack installed ones.
    pub apps_incomplete: bool,
    pub quick_actions: Vec<HomeQuickAction>,
    pub search_action: TypedAction,
    pub intent_action: TypedAction,
    pub locale: Locale,
    pub source_is_fixture: bool,
}

pub struct HomeController {
    app_registry: Arc<dyn AppRegistry>,
    data_source: Arc<dyn HomeDataSource>,
    search: Arc<SearchCoordinator>,
    providers: Vec<Arc<dyn SearchProvider>>,
    catalog: LocalizationCatalog,
    source_is_fixture: bool,
}

impl HomeController {
    pub fn new(
        app_registry: Arc<dyn AppRegistry>,
        data_source: Arc<dyn HomeDataSource>,
        search: Arc<SearchCoordinator>,
        providers: Vec<Arc<dyn SearchProvider>>,
        source_is_fixture: bool,
    ) -> Self {
        Self {
            app_registry,
            data_source,
            search,
            providers,
            catalog: LocalizationCatalog,
            source_is_fixture,
        }
    }

    /// Fails only when no apps can be listed. Without the workspace, the
    /// apps can still be started and searched.
    pub fn snapshot(
        &self,
        locale: Locale,
        capabilities: CapabilityContext,
    ) -> Result<HomeSnapshot, HomeError> {
        let data = self.data_source.snapshot(&capabilities);
        let workspace_unavailable = data.is_err();
        let data = data.unwrap_or_default();
        let (current_workspace, hidden_workspace_id) = match data.current_workspace {
            Some(workspace) if !capabilities.allows(workspace.visibility_capability.as_ref()) => {
                (None, Some(workspace.workspace_id))
            }
            visible => (visible, None),
        };
        let continuations = data
            .continuations
            .into_iter()
            .filter(|item| capabilities.allows(item.visibility_capability.as_ref()))
            .map(|mut item| {
                if hidden_workspace_id.is_some_and(|id| item.workspace_id == Some(id)) {
                    item.workspace_id = None;
                }
                if !capabilities.allows(item.open_capability.as_ref()) {
                    item.availability = ActionAvailability::PermissionRequired {
                        capability: item
                            .open_capability
                            .clone()
                            .expect("permission denial has a capability"),
                    };
                }
                item
            })
            .collect();
        let listing = self.app_registry.available().map_err(HomeError::Registry)?;
        let apps = listing
            .apps
            .into_iter()
            .map(|descriptor| {
                let action_availability =
                    if !capabilities.allows(descriptor.launch_capability.as_ref()) {
                        ActionAvailability::PermissionRequired {
                            capability: descriptor
                                .launch_capability
                                .clone()
                                .expect("permission denial has a capability"),
                        }
                    } else {
                        descriptor.availability.action_state()
                    };
                HomeApp {
                    descriptor,
                    action_availability,
                }
            })
            .collect();
        let quick_actions = vec![
            HomeQuickAction {
                localization_key: "home.open_workspace",
                action: current_workspace
                    .as_ref()
                    .map(|workspace| TypedAction::OpenWorkspace {
                        workspace_id: workspace.workspace_id,
                    }),
                required_capability: current_workspace
                    .as_ref()
                    .and_then(|workspace| workspace.open_capability.clone()),
                availability: if let Some(workspace) = &current_workspace {
                    if !capabilities.allows(workspace.open_capability.as_ref()) {
                        ActionAvailability::PermissionRequired {
                            capability: workspace
                                .open_capability
                                .clone()
                                .expect("permission denial has a capability"),
                        }
                    } else {
                        ActionAvailability::HostPreviewOnly
                    }
                } else {
                    ActionAvailability::Unavailable {
                        reason_key: if workspace_unavailable {
                            "home.workspace_unavailable"
                        } else {
                            "home.no_workspace"
                        }
                        .to_owned(),
                    }
                },
            },
            HomeQuickAction {
                localization_key: "home.intent_entry",
                action: Some(TypedAction::OpenIntentEntry),
                required_capability: None,
                availability: ActionAvailability::ComingSoon {
                    reason_key: "intent.router.not_available".to_owned(),
                },
            },
        ];
        Ok(HomeSnapshot {
            current_workspace,
            continuations,
            workspace_unavailable,
            apps,
            apps_incomplete: listing.incomplete,
            quick_actions,
            search_action: TypedAction::OpenSearch,
            intent_action: TypedAction::OpenIntentEntry,
            locale,
            source_is_fixture: self.source_is_fixture,
        })
    }

    /// Home's embedded search and the standalone Search view share this exact
    /// coordinator and provider set.
    pub fn search(&self, query: SearchQuery) -> Result<SearchResponse, SearchError> {
        self.search.search(query, &self.providers)
    }

    pub fn allocate_search_request_id(&self) -> SearchRequestId {
        self.search.allocate_request_id()
    }

    pub fn cancel_search(&self, request_id: SearchRequestId) -> bool {
        self.search.cancel(request_id)
    }

    pub fn localized(&self, key: &str, locale: Locale) -> String {
        self.catalog.resolve(key, locale)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use nagi_model::{AppId, WorkspaceId};

    use crate::fixtures::{
        demo_app_registry, demo_home_source, demo_search_providers,
        demo_search_providers_for_registry, FixtureHomeSource,
    };
    use crate::registry::{AppDescriptor, AppRegistry, RegistryError};
    use crate::search::{
        ProviderDescriptor, ProviderError, ProviderId, ProviderIssueKind, SearchCandidate,
        SearchContext, SearchCoordinator, SearchProvider, SearchQuery, SearchRequestId,
    };
    use crate::{CapabilityContext, CapabilityId};

    use super::{HomeController, HomeError};

    fn controller() -> HomeController {
        let providers = demo_search_providers();
        HomeController::new(
            Arc::new(demo_app_registry()),
            Arc::new(demo_home_source()),
            Arc::new(SearchCoordinator::new(Duration::from_millis(100), 200)),
            providers,
            true,
        )
    }

    #[test]
    fn home_references_the_shared_workspace_and_app_registry() {
        let snapshot = controller()
            .snapshot(crate::Locale::JaJp, crate::fixtures::demo_capabilities())
            .unwrap();
        assert_eq!(
            snapshot.current_workspace.as_ref().unwrap().workspace_id,
            WorkspaceId(42)
        );
        assert_eq!(snapshot.apps.len(), 8);
        assert!(snapshot.source_is_fixture);
    }

    fn home_with(source: FixtureHomeSource, registry: Arc<dyn AppRegistry>) -> HomeController {
        HomeController::new(
            registry,
            Arc::new(source),
            Arc::new(SearchCoordinator::new(Duration::from_millis(100), 200)),
            Vec::new(),
            true,
        )
    }

    #[test]
    fn apps_are_listed_as_before_when_the_workspace_cannot_be_read() {
        // With and without the right to start apps.
        for capabilities in [
            crate::fixtures::demo_capabilities(),
            CapabilityContext::default(),
        ] {
            let read = |source| {
                home_with(source, Arc::new(demo_app_registry()))
                    .snapshot(crate::Locale::JaJp, capabilities.clone())
                    .unwrap()
            };
            let expected = read(FixtureHomeSource::new(super::HomeData::default()));
            let actual = read(FixtureHomeSource::failing());
            assert_eq!(actual.apps.len(), 8);
            assert_eq!(actual.apps, expected.apps);
            assert_eq!(actual.search_action, crate::TypedAction::OpenSearch);
            assert!(actual.current_workspace.is_none() && actual.continuations.is_empty());
        }
    }

    #[test]
    fn a_workspace_that_cannot_be_read_is_not_reported_as_absent() {
        for (source, unavailable, reason) in [
            (
                FixtureHomeSource::failing(),
                true,
                "home.workspace_unavailable",
            ),
            (
                FixtureHomeSource::new(super::HomeData::default()),
                false,
                "home.no_workspace",
            ),
        ] {
            let snapshot = home_with(source, Arc::new(demo_app_registry()))
                .snapshot(crate::Locale::EnUs, crate::fixtures::demo_capabilities())
                .unwrap();
            assert_eq!(snapshot.workspace_unavailable, unavailable);
            let open = &snapshot.quick_actions[0];
            assert_eq!(open.localization_key, "home.open_workspace");
            assert_eq!(open.action, None);
            assert_eq!(
                open.availability,
                crate::ActionAvailability::Unavailable {
                    reason_key: reason.to_owned()
                }
            );
        }
        // One the user may not see is not named as a failure either.
        let hidden = controller()
            .snapshot(crate::Locale::EnUs, CapabilityContext::default())
            .unwrap();
        assert!(hidden.current_workspace.is_none() && !hidden.workspace_unavailable);
    }

    struct FailingRegistry;

    impl AppRegistry for FailingRegistry {
        fn list(&self) -> Result<Vec<AppDescriptor>, RegistryError> {
            Err(RegistryError::BackendUnavailable)
        }
    }

    #[test]
    fn a_failed_app_list_is_reported_whether_or_not_the_workspace_was_read() {
        for source in [
            FixtureHomeSource::failing(),
            FixtureHomeSource::new(super::HomeData::default()),
        ] {
            assert_eq!(
                home_with(source, Arc::new(FailingRegistry))
                    .snapshot(crate::Locale::EnUs, crate::fixtures::demo_capabilities()),
                Err(HomeError::Registry(RegistryError::BackendUnavailable))
            );
        }
    }

    #[test]
    fn home_builds_typed_workspace_search_and_intent_actions() {
        let snapshot = controller()
            .snapshot(crate::Locale::EnUs, crate::fixtures::demo_capabilities())
            .unwrap();
        assert_eq!(
            snapshot.quick_actions[0].action,
            Some(crate::TypedAction::OpenWorkspace {
                workspace_id: WorkspaceId(42)
            })
        );
        assert_eq!(snapshot.search_action, crate::TypedAction::OpenSearch);
        assert_eq!(snapshot.intent_action, crate::TypedAction::OpenIntentEntry);
    }

    #[test]
    fn home_search_uses_shared_deterministic_search_service() {
        let home = controller();
        let request = SearchQuery::new(
            "東京",
            SearchRequestId(1),
            SearchContext {
                current_workspace: Some(WorkspaceId(42)),
                current_app: Some(AppId::from_identifier(b"com.nagi.home")),
                now_unix_seconds: 1_800_000_000,
            },
            crate::fixtures::demo_capabilities(),
            crate::Locale::JaJp,
        );
        let results = home.search(request).unwrap();
        assert!(results
            .results
            .iter()
            .any(|result| result.title.contains("東京")));
    }

    struct DisabledAiSearchProvider;

    impl SearchProvider for DisabledAiSearchProvider {
        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor {
                id: ProviderId::new("ai.semantic").unwrap(),
                priority: 0,
                required_capability: None,
            }
        }

        fn search(&self, _query: &SearchQuery) -> Result<Vec<SearchCandidate>, ProviderError> {
            Err(ProviderError::Unavailable)
        }
    }

    #[test]
    fn home_lexical_search_works_when_the_ai_provider_is_disabled() {
        let registry: Arc<dyn AppRegistry> = Arc::new(demo_app_registry());
        let mut providers = demo_search_providers_for_registry(Arc::clone(&registry));
        providers.push(Arc::new(DisabledAiSearchProvider));
        let home = HomeController::new(
            registry,
            Arc::new(demo_home_source()),
            Arc::new(SearchCoordinator::new(Duration::from_millis(100), 200)),
            providers,
            true,
        );
        let request = SearchQuery::new(
            "東京",
            SearchRequestId(2),
            SearchContext {
                current_workspace: Some(WorkspaceId(42)),
                current_app: Some(AppId::from_identifier(b"com.nagi.home")),
                now_unix_seconds: 1_800_000_000,
            },
            crate::fixtures::demo_capabilities(),
            crate::Locale::JaJp,
        );

        let results = home.search(request).unwrap();

        assert!(results
            .results
            .iter()
            .any(|result| result.title.contains("東京")));
        assert!(results.provider_issues.iter().any(|issue| {
            issue.provider_id.as_str() == "ai.semantic"
                && issue.kind == ProviderIssueKind::Failed(ProviderError::Unavailable)
        }));
    }

    #[test]
    fn home_drops_workspace_and_continuation_metadata_without_visibility_rights() {
        let private = CapabilityId::new("workspaces.private.read").unwrap();
        let data = super::HomeData {
            current_workspace: Some(super::WorkspaceReference {
                workspace_id: WorkspaceId(99),
                title: "Secret workspace title".to_owned(),
                related_object_count: 1,
                last_active_unix_seconds: None,
                visibility_capability: Some(private.clone()),
                open_capability: None,
            }),
            continuations: vec![super::ContinuationReference {
                object_id: nagi_model::ObjectId(99),
                app_id: AppId::from_identifier(b"org.nagi.notes"),
                title: "Secret note title".to_owned(),
                subtitle: None,
                workspace_id: Some(WorkspaceId(99)),
                last_opened_unix_seconds: None,
                availability: crate::ActionAvailability::Ready,
                visibility_capability: Some(private),
                open_capability: None,
            }],
        };
        let providers = demo_search_providers();
        let controller = HomeController::new(
            Arc::new(demo_app_registry()),
            Arc::new(crate::fixtures::FixtureHomeSource::new(data)),
            Arc::new(SearchCoordinator::new(Duration::from_millis(100), 200)),
            providers,
            true,
        );
        let snapshot = controller
            .snapshot(crate::Locale::EnUs, CapabilityContext::default())
            .unwrap();
        assert!(snapshot.current_workspace.is_none());
        assert!(snapshot.continuations.is_empty());
    }

    #[test]
    fn visible_continuation_omits_the_id_of_a_workspace_that_is_hidden() {
        let private = CapabilityId::new("workspaces.private.read").unwrap();
        let open = CapabilityId::new("workspaces.open").unwrap();
        let hidden_workspace = WorkspaceId(99);
        let other_workspace = WorkspaceId(42);
        let visible_item = super::ContinuationReference {
            object_id: nagi_model::ObjectId(17),
            app_id: AppId::from_identifier(b"org.nagi.notes"),
            title: "Visible note".to_owned(),
            subtitle: None,
            workspace_id: Some(hidden_workspace),
            last_opened_unix_seconds: None,
            availability: crate::ActionAvailability::Ready,
            visibility_capability: None,
            open_capability: None,
        };
        let other_item = super::ContinuationReference {
            object_id: nagi_model::ObjectId(18),
            workspace_id: Some(other_workspace),
            ..visible_item.clone()
        };
        let data = super::HomeData {
            current_workspace: Some(super::WorkspaceReference {
                workspace_id: hidden_workspace,
                title: "Private workspace".to_owned(),
                related_object_count: 1,
                last_active_unix_seconds: None,
                visibility_capability: Some(private.clone()),
                open_capability: Some(open.clone()),
            }),
            continuations: vec![visible_item.clone(), other_item.clone()],
        };
        let home = home_with(FixtureHomeSource::new(data), Arc::new(demo_app_registry()));
        let hidden = home
            .snapshot(crate::Locale::EnUs, CapabilityContext::default())
            .unwrap();
        assert!(hidden.current_workspace.is_none());
        let mut unlinked = visible_item.clone();
        unlinked.workspace_id = None;
        assert_eq!(hidden.continuations, vec![unlinked, other_item.clone()]);

        let visible = home
            .snapshot(
                crate::Locale::EnUs,
                CapabilityContext::from_visible_grants([private, open.clone()]),
            )
            .unwrap();
        assert_eq!(
            visible.current_workspace.unwrap().workspace_id,
            hidden_workspace
        );
        assert_eq!(visible.continuations, vec![visible_item, other_item]);
        assert_eq!(
            visible.quick_actions[0].action,
            Some(crate::TypedAction::OpenWorkspace {
                workspace_id: hidden_workspace,
            })
        );
        assert_eq!(
            visible.quick_actions[0].availability,
            crate::ActionAvailability::HostPreviewOnly
        );

        // Dropping visibility must clear a previously readable workspace
        // and its launch target even while the open grant remains.
        let revoked = home
            .snapshot(
                crate::Locale::EnUs,
                CapabilityContext::from_visible_grants([open]),
            )
            .unwrap();
        assert_eq!(revoked, hidden);
        assert_eq!(revoked.quick_actions[0].action, None);
    }

    #[test]
    fn home_keeps_visible_metadata_but_gates_workspace_open_action() {
        let data = super::HomeData {
            current_workspace: Some(super::WorkspaceReference {
                workspace_id: WorkspaceId(42),
                title: "Visible workspace".to_owned(),
                related_object_count: 2,
                last_active_unix_seconds: None,
                visibility_capability: None,
                open_capability: Some(CapabilityId::new("workspaces.open").unwrap()),
            }),
            continuations: Vec::new(),
        };
        let providers = demo_search_providers();
        let controller = HomeController::new(
            Arc::new(demo_app_registry()),
            Arc::new(crate::fixtures::FixtureHomeSource::new(data)),
            Arc::new(SearchCoordinator::new(Duration::from_millis(100), 200)),
            providers,
            true,
        );
        let snapshot = controller
            .snapshot(crate::Locale::EnUs, CapabilityContext::default())
            .unwrap();
        assert!(snapshot.current_workspace.is_some());
        assert_eq!(
            snapshot.quick_actions[0].availability,
            crate::ActionAvailability::PermissionRequired {
                capability: CapabilityId::new("workspaces.open").unwrap()
            }
        );
    }
}
