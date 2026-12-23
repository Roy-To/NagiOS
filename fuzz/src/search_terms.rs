//! Malformed search terms typed into Home search.
//!
//! Normalization must be stable and treat full-width ASCII like ASCII. Every
//! demo provider must handle the term itself (provider panics are otherwise
//! hidden by the coordinator), and the ranked response must stay bounded.

use std::collections::HashSet;
use std::time::Duration;

use nagi_home_search::fixtures::{demo_capabilities, demo_search_providers};
use nagi_home_search::search::{normalize_search_text, ProviderIssueKind};
use nagi_home_search::{Locale, SearchContext, SearchCoordinator, SearchQuery};

const MAX_RESULTS: usize = 25;

/// Normalize `data` as a search term and run it through the demo providers.
pub fn check(data: &[u8]) {
    let Some((&control, term)) = data.split_first() else {
        return;
    };
    let term = String::from_utf8_lossy(term);
    check_normalized(&term);

    let locale = if control & 1 == 0 {
        Locale::EnUs
    } else {
        Locale::JaJp
    };
    let coordinator = SearchCoordinator::new(Duration::from_secs(10), MAX_RESULTS);
    let query = SearchQuery::new(
        term.as_ref(),
        coordinator.allocate_request_id(),
        SearchContext::default(),
        demo_capabilities(),
        locale,
    );
    let providers = demo_search_providers();
    for provider in &providers {
        let _ = provider.search(&query);
    }

    let response = coordinator
        .search(query, &providers)
        .expect("a single request is never stale or cancelled");
    assert!(response.results.len() <= MAX_RESULTS);
    let mut ids = HashSet::new();
    for result in &response.results {
        assert!(ids.insert(result.result_id), "result id repeated");
    }
    for issue in &response.provider_issues {
        assert!(
            !matches!(issue.kind, ProviderIssueKind::Failed(_)),
            "a demo provider failed on the term: {issue:?}"
        );
    }
}

fn check_normalized(term: &str) {
    let normalized = normalize_search_text(term);
    assert_eq!(
        normalize_search_text(&normalized),
        normalized,
        "not idempotent"
    );
    assert!(!normalized.starts_with(' ') && !normalized.ends_with(' '));
    assert!(!normalized.contains("  "));

    let wide: String = term
        .chars()
        .map(|character| match character {
            ' ' => '\u{3000}',
            '!'..='~' => char::from_u32(character as u32 + 0xfee0).unwrap(),
            other => other,
        })
        .collect();
    assert_eq!(
        normalize_search_text(&wide),
        normalized,
        "full-width term differs"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mutate::variations;

    #[test]
    fn ordinary_terms_normalize_and_search() {
        assert_eq!(
            normalize_search_text("  Ｓｅａｒｃｈ\u{3000}Notes "),
            "search notes"
        );
        check(b"\x00search");
        check("\x01検索 メモ".as_bytes());
    }

    #[test]
    fn malformed_terms_keep_normalization_and_results_bounded() {
        let seeds: [&[u8]; 6] = [
            b"\x00Search Workstream",
            "\x01ノート 検索".as_bytes(),
            "\x00ＡＢＣ\u{3000}ｄｅｆ".as_bytes(),
            "\x00İSTANBUL ǅ ß ﬃ".as_bytes(),
            b"\x01\t\n\r \x0b\x0c\xff\xfe",
            "\x00\u{200b}\u{0301}a\u{0300}\u{fe0f}".as_bytes(),
        ];
        for input in variations(&seeds, 400) {
            check(&input);
        }
    }
}
