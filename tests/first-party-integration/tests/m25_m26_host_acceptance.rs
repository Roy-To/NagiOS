use std::sync::Arc;
use std::time::Duration;

use nagi_history::activity::{
    ActionKind, ActivityAccessPolicy, ActivityDraft, ActivityEvent, ActivityLedger, Actor, ActorId,
    ActorKind, EventResult, FailureCode, MetadataKey, MetadataValue, PrivacyClass, Timestamp,
    UserLocale,
};
use nagi_history::view::{render_event_detail, render_result, EpochTimeFormatter};
use nagi_history::{ActivityContext, AppId, AppSessionId, NodeId, SurfaceId};
use nagi_home_search::actions::CapabilityContext;
use nagi_home_search::fixtures::{demo_app_registry, FixtureHomeSource};
use nagi_home_search::home::{HomeController, HomeData};
use nagi_home_search::search::{
    ProviderDescriptor, ProviderError, ProviderId, SearchCandidate, SearchCategory, SearchContext,
    SearchCoordinator, SearchIdentity, SearchProvider, SearchQuery, SearchRequestId, SearchText,
};
use nagi_home_search::Locale;
use nagi_model::{ObjectId, WorkspaceId};

fn rendered_result(result: EventResult, locale: UserLocale) -> String {
    let mut output = [0; 128];
    let length = render_result(result, locale, &mut output).unwrap();
    String::from_utf8(output[..length].to_vec()).unwrap()
}

#[test]
fn m25_02_failed_and_partial_results_are_truthful_in_both_languages() {
    let partial = EventResult::Partial {
        succeeded: 2,
        failed: 3,
    };
    assert_eq!(
        rendered_result(partial, UserLocale::EnUs),
        "Partial (2 done, 3 failed)"
    );
    assert_eq!(
        rendered_result(partial, UserLocale::JaJp),
        "一部完了（2 完了、3 失敗）"
    );

    let failed = EventResult::Failed(FailureCode::BackendFailure);
    let english = rendered_result(failed, UserLocale::EnUs);
    let japanese = rendered_result(failed, UserLocale::JaJp);
    assert!(english.starts_with("Failed: "));
    assert!(!english.contains("Completed"));
    assert!(japanese.starts_with("失敗: "));
    assert!(!japanese.contains("完了"));
}

struct AllowAllActivity;

impl ActivityAccessPolicy for AllowAllActivity {
    fn can_read(&self, _: Actor, _: &ActivityEvent) -> bool {
        true
    }
}

#[test]
fn m25_09_activity_detail_never_renders_redacted_sensitive_content() {
    let body = b"synthetic body content that must never be rendered";
    let actor = Actor::new(ActorId(1), ActorKind::User);
    let context = ActivityContext {
        app_id: AppId(1),
        app_session_id: AppSessionId(1),
        node_id: NodeId(1),
        surface_id: Some(SurfaceId(1)),
        workspace_id: None,
    };
    let draft = ActivityDraft::new(
        Timestamp::new(10, 0).unwrap(),
        actor,
        context,
        ActionKind::ObjectAccessed,
    )
    .with_result(EventResult::Succeeded)
    .with_redacted_payload(MetadataKey::DocumentContent, PrivacyClass::Content, body)
    .unwrap()
    .with_metadata(
        MetadataKey::ByteCount,
        MetadataValue::Bytes(4_096),
        PrivacyClass::Sensitive,
    )
    .unwrap();
    let mut ledger = ActivityLedger::new();
    let event_id = ledger.append(draft).unwrap();

    for locale in [UserLocale::EnUs, UserLocale::JaJp] {
        let mut output = [0; 2_048];
        let length = render_event_detail(
            &ledger,
            event_id,
            actor,
            &AllowAllActivity,
            &EpochTimeFormatter,
            locale,
            &mut output,
        )
        .unwrap();
        let detail = std::str::from_utf8(&output[..length]).unwrap();
        assert!(!detail.contains("synthetic body content"));
        assert!(!detail.contains("4096"));
        assert!(detail.contains("Actor:") || detail.contains("実行者:"));
    }
}

struct VisibilityProvider;

impl SearchProvider for VisibilityProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: ProviderId::new("visibility-audit").unwrap(),
            priority: 1,
            required_capability: None,
        }
    }

    fn search(&self, _: &SearchQuery) -> Result<Vec<SearchCandidate>, ProviderError> {
        let private =
            nagi_home_search::actions::CapabilityId::new("workspaces.private.read").unwrap();
        Ok(vec![
            candidate(1, "visible audit result", None),
            candidate(2, "private audit result", Some(private)),
        ])
    }
}

fn candidate(
    id: u64,
    title: &str,
    visibility_capability: Option<nagi_home_search::actions::CapabilityId>,
) -> SearchCandidate {
    SearchCandidate {
        identity: SearchIdentity::Object(ObjectId(id)),
        category: SearchCategory::Workspaces,
        text: SearchText {
            title: title.to_owned(),
            subtitle: Some(format!("preview for {title}")),
            content: Some(format!("detail for {title}")),
            tags: vec!["audit".to_owned()],
        },
        modified_at_unix_seconds: None,
        workspace_ids: vec![WorkspaceId(99)],
        visibility_capability,
        action: None,
        preview: Some(format!("preview for {title}")),
        is_fixture: false,
    }
}

#[test]
fn m26_04_home_search_filters_private_results_before_returning_them() {
    let controller = HomeController::new(
        Arc::new(demo_app_registry()),
        Arc::new(FixtureHomeSource::new(HomeData::default())),
        Arc::new(SearchCoordinator::new(Duration::from_millis(100), 20)),
        vec![Arc::new(VisibilityProvider)],
        false,
    );
    let query = |request_id, capabilities| {
        SearchQuery::new(
            "audit",
            SearchRequestId(request_id),
            SearchContext::default(),
            capabilities,
            Locale::EnUs,
        )
    };

    let denied = controller
        .search(query(1, CapabilityContext::default()))
        .unwrap();
    assert_eq!(denied.results.len(), 1);
    assert_eq!(denied.results[0].title, "visible audit result");
    assert!(!denied
        .results
        .iter()
        .any(|result| result.title.contains("private")));
    assert!(denied.provider_issues.is_empty());

    let private = nagi_home_search::actions::CapabilityId::new("workspaces.private.read").unwrap();
    let allowed_context = CapabilityContext::from_visible_grants([private]);
    let allowed = controller.search(query(2, allowed_context)).unwrap();
    assert_eq!(allowed.results.len(), 2);
    assert!(allowed
        .results
        .iter()
        .any(|result| result.title == "private audit result"));
}
