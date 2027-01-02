//! What a caller is told when a provider breaks, stops early or never ends.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex};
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

struct DescriptorPanics(&'static str);

impl SearchProvider for DescriptorPanics {
    fn descriptor(&self) -> ProviderDescriptor {
        panic!("{}", self.0)
    }

    fn search(&self, _: &SearchQuery) -> Result<Vec<SearchCandidate>, ProviderError> {
        unreachable!("a provider with a panicking descriptor is never started")
    }
}

#[derive(Debug)]
struct ProviderPanicPayload;

#[derive(Debug)]
struct OrdinaryPanicPayload;

struct DescriptorPanicsWithNonStringPayload;

impl SearchProvider for DescriptorPanicsWithNonStringPayload {
    fn descriptor(&self) -> ProviderDescriptor {
        std::panic::panic_any(ProviderPanicPayload)
    }

    fn search(&self, _: &SearchQuery) -> Result<Vec<SearchCandidate>, ProviderError> {
        unreachable!("a provider with a panicking descriptor is never started")
    }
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
fn descriptor_panic_is_generic_and_keeps_other_provider_results() {
    const DESCRIPTOR_PANIC_PAYLOAD: &str = "descriptor panic payload must stay private";
    const SECOND_DESCRIPTOR_PANIC_PAYLOAD: &str =
        "second descriptor panic payload must stay private";
    const ANSWER_PANIC_PAYLOAD: &str = "answer panic payload must stay private";

    let descriptor_panics: Arc<dyn SearchProvider> =
        Arc::new(DescriptorPanics(DESCRIPTOR_PANIC_PAYLOAD));
    let second_descriptor_panics: Arc<dyn SearchProvider> =
        Arc::new(DescriptorPanics(SECOND_DESCRIPTOR_PANIC_PAYLOAD));
    let answer_panics = provider("activity", |_| panic!("{ANSWER_PANIC_PAYLOAD}"));
    let unknown_id_result = provider("unknown", |_| {
        Ok(vec![SearchCandidate {
            identity: SearchIdentity::Object(ObjectId(2)),
            ..note("plan from unknown-id provider", &[])
        }])
    });
    let healthy = provider("notes", |_| {
        Ok(vec![SearchCandidate {
            identity: SearchIdentity::Object(ObjectId(3)),
            ..note("plan from notes", &[])
        }])
    });

    let response = search(
        &coordinator(5_000),
        "plan",
        &[
            descriptor_panics,
            second_descriptor_panics,
            answer_panics,
            unknown_id_result,
            healthy,
        ],
    );

    assert_eq!(
        problems(&response),
        [
            ("activity", ProviderIssueKind::Failed(ProviderError::Failed)),
            ("unknown", ProviderIssueKind::Failed(ProviderError::Failed)),
            ("unknown", ProviderIssueKind::Failed(ProviderError::Failed)),
        ]
    );
    assert!(response
        .results
        .iter()
        .any(|result| result.provider_id.as_str() == "unknown"));
    assert!(response
        .results
        .iter()
        .any(|result| result.provider_id.as_str() == "notes"));

    let public_record = format!("{response:?}");
    assert!(!public_record.contains(DESCRIPTOR_PANIC_PAYLOAD));
    assert!(!public_record.contains(SECOND_DESCRIPTOR_PANIC_PAYLOAD));
    assert!(!public_record.contains(ANSWER_PANIC_PAYLOAD));
}

#[test]
fn provider_panic_payloads_do_not_reach_stderr() {
    const CHILD_ENV: &str = "NAGI_HOME_SEARCH_TEST_PANIC_HOOK_CHILD";

    if std::env::var_os(CHILD_ENV).is_some() {
        let host_hook_calls = Arc::new(AtomicUsize::new(0));
        let private_payload_seen = Arc::new(AtomicBool::new(false));
        let ordinary_non_string_payload_seen = Arc::new(AtomicBool::new(false));
        let calls_from_hook = Arc::clone(&host_hook_calls);
        let private_from_hook = Arc::clone(&private_payload_seen);
        let ordinary_from_hook = Arc::clone(&ordinary_non_string_payload_seen);
        std::panic::set_hook(Box::new(move |info| {
            calls_from_hook.fetch_add(1, Ordering::SeqCst);
            if info.payload().is::<ProviderPanicPayload>() {
                private_from_hook.store(true, Ordering::SeqCst);
            }
            if info.payload().is::<OrdinaryPanicPayload>() {
                ordinary_from_hook.store(true, Ordering::SeqCst);
            }
        }));

        let panic_barrier = Arc::new(Barrier::new(2));
        let first_barrier = Arc::clone(&panic_barrier);
        let first_provider = provider("activity", move |_| {
            first_barrier.wait();
            std::panic::panic_any(ProviderPanicPayload)
        });
        let second_barrier = Arc::clone(&panic_barrier);
        let second_provider = provider("notes", move |_| {
            second_barrier.wait();
            std::panic::panic_any(ProviderPanicPayload)
        });
        PANIC_HOOK_LAYER_INVOCATIONS.store(0, Ordering::SeqCst);
        let first_search =
            thread::spawn(move || search(&coordinator(5_000), "plan", &[first_provider]));
        let second_search =
            thread::spawn(move || search(&coordinator(5_000), "plan", &[second_provider]));
        let _ = first_search.join().unwrap();
        let _ = second_search.join().unwrap();
        assert_eq!(PANIC_HOOK_LAYER_INVOCATIONS.load(Ordering::SeqCst), 2);
        assert_eq!(host_hook_calls.load(Ordering::SeqCst), 0);
        assert!(!private_payload_seen.load(Ordering::SeqCst));

        let descriptor_panics: Arc<dyn SearchProvider> =
            Arc::new(DescriptorPanicsWithNonStringPayload);
        let answer_panics = provider("activity", |_| std::panic::panic_any(ProviderPanicPayload));
        let _ = search(
            &coordinator(5_000),
            "plan",
            &[descriptor_panics, answer_panics],
        );
        assert_eq!(host_hook_calls.load(Ordering::SeqCst), 0);
        assert!(!private_payload_seen.load(Ordering::SeqCst));

        for _ in 0..64 {
            let _ = search(&coordinator(5_000), "plan", &[healthy()]);
        }
        PANIC_HOOK_LAYER_INVOCATIONS.store(0, Ordering::SeqCst);
        let _ = std::panic::catch_unwind(|| {
            std::panic::panic_any(OrdinaryPanicPayload);
        });
        assert_eq!(host_hook_calls.load(Ordering::SeqCst), 1);
        assert!(!private_payload_seen.load(Ordering::SeqCst));
        assert!(ordinary_non_string_payload_seen.load(Ordering::SeqCst));
        assert_eq!(PANIC_HOOK_LAYER_INVOCATIONS.load(Ordering::SeqCst), 1);
        return;
    }

    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "search::problem_tests::provider_panic_payloads_do_not_reach_stderr",
            "--nocapture",
        ])
        .env(CHILD_ENV, "1")
        .output()
        .expect("the isolated panic-hook test process should start");
    assert!(
        output.status.success(),
        "child test failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.is_empty(),
        "provider panic hook wrote to stderr: {stderr}"
    );
}

#[test]
fn first_search_during_unwind_fails_closed_before_provider_callbacks() {
    const CHILD_ENV: &str = "NAGI_HOME_SEARCH_TEST_UNWINDING_FIRST_USE_CHILD";

    if std::env::var_os(CHILD_ENV).is_some() {
        struct OrdinaryPanicPayload;

        let provider_calls = Arc::new(AtomicUsize::new(0));
        let host_hook_calls = Arc::new(AtomicUsize::new(0));
        let private_payload_seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook_calls = Arc::clone(&host_hook_calls);
        let private_seen = Arc::clone(&private_payload_seen);
        std::panic::set_hook(Box::new(move |info| {
            hook_calls.fetch_add(1, Ordering::SeqCst);
            if info.payload().is::<ProviderPanicPayload>() {
                private_seen.store(true, Ordering::SeqCst);
            }
        }));

        let calls = Arc::clone(&provider_calls);
        let crashing = provider("notes", move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            std::panic::panic_any(ProviderPanicPayload)
        });
        let providers = [crashing];
        let coordinator = coordinator(5_000);
        let observed = Mutex::new(None);

        struct SearchDuringUnwind<'a> {
            coordinator: &'a SearchCoordinator,
            providers: &'a [Arc<dyn SearchProvider>],
            observed: &'a Mutex<Option<SearchResponse>>,
        }

        impl Drop for SearchDuringUnwind<'_> {
            fn drop(&mut self) {
                if thread::panicking() {
                    *self.observed.lock().unwrap() =
                        Some(search(self.coordinator, "plan", self.providers));
                }
            }
        }

        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _search_during_unwind = SearchDuringUnwind {
                coordinator: &coordinator,
                providers: &providers,
                observed: &observed,
            };
            std::panic::panic_any(OrdinaryPanicPayload);
        }));
        assert!(unwind.is_err());
        assert_eq!(provider_calls.load(Ordering::SeqCst), 0);
        assert_eq!(host_hook_calls.load(Ordering::SeqCst), 1);
        assert!(!private_payload_seen.load(Ordering::SeqCst));
        assert_eq!(PANIC_HOOK_LAYER_INVOCATIONS.load(Ordering::SeqCst), 0);
        let response = observed.lock().unwrap().take().unwrap();
        assert!(response.results.is_empty());
        assert!(response.provider_issues.is_empty());
        return;
    }

    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "search::problem_tests::first_search_during_unwind_fails_closed_before_provider_callbacks",
            "--nocapture",
        ])
        .env(CHILD_ENV, "1")
        .output()
        .expect("the isolated unwind test process should start");
    assert!(
        output.status.success(),
        "child test failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "provider panic hook wrote to stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn maximum_provider_timeout_does_not_overflow() {
    let response = search(
        &SearchCoordinator::new(Duration::MAX, 100),
        "plan",
        &[healthy()],
    );

    assert_eq!(response.results.len(), 1);
    assert!(response.provider_issues.is_empty());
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
