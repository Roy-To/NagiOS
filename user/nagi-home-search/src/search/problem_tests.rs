//! What a caller is told when a provider breaks, stops early or never ends.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use nagi_model::ObjectId;

use super::*;

type Answer =
    Box<dyn Fn(&SearchQuery) -> Result<Vec<SearchCandidate>, ProviderError> + Send + Sync>;

struct Provider {
    id: &'static str,
    answer: Answer,
}

impl SearchProvider for Provider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: ProviderId::new(self.id).unwrap(),
            priority: 0,
            required_capability: None,
        }
    }

    fn search(&self, query: &SearchQuery) -> Result<Vec<SearchCandidate>, ProviderError> {
        (self.answer)(query)
    }
}

fn provider(
    id: &'static str,
    answer: impl Fn(&SearchQuery) -> Result<Vec<SearchCandidate>, ProviderError> + Send + Sync + 'static,
) -> Arc<dyn SearchProvider> {
    Arc::new(Provider {
        id,
        answer: Box::new(answer),
    })
}

fn note(title: &str, tags: &[&str]) -> SearchCandidate {
    SearchCandidate {
        identity: SearchIdentity::Object(ObjectId(1)),
        category: SearchCategory::Notes,
        text: SearchText {
            title: title.to_owned(),
            subtitle: None,
            content: None,
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        },
        modified_at_unix_seconds: None,
        workspace_ids: Vec::new(),
        visibility_capability: None,
        action: None,
        preview: None,
        is_fixture: false,
    }
}

fn healthy() -> Arc<dyn SearchProvider> {
    provider("notes", |_| Ok(vec![note("plan", &[])]))
}

fn coordinator(timeout_ms: u64) -> SearchCoordinator {
    SearchCoordinator::new(Duration::from_millis(timeout_ms), 100)
}

fn search(
    coordinator: &SearchCoordinator,
    text: &str,
    providers: &[Arc<dyn SearchProvider>],
) -> SearchResponse {
    let query = SearchQuery::new(
        text,
        coordinator.allocate_request_id(),
        SearchContext::default(),
        CapabilityContext::default(),
        Locale::EnUs,
    );
    coordinator.search(query, providers).unwrap()
}

fn problems(response: &SearchResponse) -> Vec<(&str, ProviderIssueKind)> {
    response
        .provider_issues
        .iter()
        .map(|issue| (issue.provider_id.as_str(), issue.kind.clone()))
        .collect()
}

#[test]
fn several_words_match_full_width_text_in_any_tag() {
    let providers = [provider("notes", |_| {
        Ok(vec![note("Budget", &["travel", "ＡＢＣ　会議"])])
    })];
    // The words are in this order in no field, so each is looked up alone.
    for query in ["会議 abc", "ＡＢＣ budget", "budget 会議 TRAVEL"] {
        let response = search(&coordinator(5_000), query, &providers);
        assert_eq!(response.results.len(), 1, "{query}");
        assert_eq!(response.results[0].match_reason, MatchReason::MetadataMatch);
    }
    let response = search(&coordinator(5_000), "abc 旅行", &providers);
    assert!(response.results.is_empty());
}

#[test]
fn a_crashed_provider_is_a_failure_and_is_not_waited_for() {
    let slow = provider("files", |query| {
        while !query.cancellation.is_cancelled() {
            thread::sleep(Duration::from_millis(1));
        }
        Err(ProviderError::Cancelled)
    });
    let crashed = provider("activity", |_| {
        panic!("provider crash expected by this test")
    });

    let alone = [Arc::clone(&crashed), healthy()];
    let started = Instant::now();
    let response = search(&coordinator(60_000), "plan", &alone);
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(response.results.len(), 1);
    assert_eq!(
        problems(&response),
        [("activity", ProviderIssueKind::Failed(ProviderError::Failed))]
    );

    // Another provider that runs out of time does not change the reason.
    let response = search(&coordinator(300), "plan", &[slow, crashed, healthy()]);
    assert_eq!(response.results.len(), 1);
    assert_eq!(
        problems(&response),
        [
            ("activity", ProviderIssueKind::Failed(ProviderError::Failed)),
            ("files", ProviderIssueKind::TimedOut),
        ]
    );
}

#[test]
fn a_provider_that_stops_by_itself_is_not_an_empty_answer() {
    let stopped = provider("files", |_| Err(ProviderError::Cancelled));
    let response = search(&coordinator(5_000), "plan", &[stopped, healthy()]);
    assert_eq!(response.results.len(), 1);
    assert_eq!(
        problems(&response),
        [("files", ProviderIssueKind::Failed(ProviderError::Cancelled))]
    );
}

#[test]
fn a_provider_that_never_ends_cannot_collect_workers() {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let started = Arc::new(AtomicUsize::new(0));
    let stuck = {
        let (gate, started) = (Arc::clone(&gate), Arc::clone(&started));
        // Ignores its cancellation, like a provider blocked in a system call.
        provider("files", move |_| {
            started.fetch_add(1, Ordering::SeqCst);
            let mut open = gate.0.lock().unwrap();
            while !*open {
                open = gate.1.wait(open).unwrap();
            }
            Ok(vec![note("plan", &[])])
        })
    };
    let coordinator = coordinator(100);
    let providers = [stuck, healthy()];
    for _ in 0..MAX_PROVIDER_WORKERS {
        let response = search(&coordinator, "plan", &providers);
        assert_eq!(
            problems(&response),
            [("files", ProviderIssueKind::TimedOut)]
        );
    }
    for _ in 0..3 {
        // Refused at once, and the others still answer.
        let response = search(&coordinator, "plan", &providers);
        assert_eq!(
            problems(&response),
            [("files", ProviderIssueKind::StartFailed)]
        );
        assert_eq!(response.results.len(), 1);
        assert_eq!(response.results[0].provider_id.as_str(), "notes");
    }
    assert!(started.load(Ordering::SeqCst) <= MAX_PROVIDER_WORKERS);

    // Once the old workers end, the provider is asked again.
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !problems(&search(&coordinator, "plan", &providers)).is_empty() {
        assert!(Instant::now() < deadline, "the provider never recovered");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn finished_and_crashed_workers_free_their_place() {
    let crashing = provider("files", |_| panic!("provider crash expected by this test"));
    let coordinator = coordinator(60_000);
    let providers = [crashing, healthy()];
    for _ in 0..MAX_PROVIDER_WORKERS * 3 {
        assert_eq!(
            problems(&search(&coordinator, "plan", &providers)),
            [("files", ProviderIssueKind::Failed(ProviderError::Failed))]
        );
    }
}
