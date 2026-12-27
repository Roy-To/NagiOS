use nagi_ime::{CandidateSource, ImeKey, InputMethod};

struct FixtureDictionary;

struct EmptyCandidateSource;

impl CandidateSource for EmptyCandidateSource {
    fn candidates(&self, _reading: &str) -> Vec<String> {
        Vec::new()
    }
}

impl CandidateSource for FixtureDictionary {
    fn candidates(&self, reading: &str) -> Vec<String> {
        let mut candidates = vec![reading.to_owned()];
        if reading == "にほんご" {
            candidates.push("日本語".to_owned());
        }
        candidates
    }
}

fn select_japanese_candidate(ime: &mut InputMethod<FixtureDictionary>) {
    for (index, key) in "nihongo".chars().enumerate() {
        let response = ime.handle(ImeKey::Char(key));
        assert_eq!(response.preedit_started, index == 0);
        assert!(response.commit.is_none());
        assert!(!response.pass_through);
    }
    assert_eq!(ime.preedit().as_deref(), Some("にほんご"));
    let response = ime.handle(ImeKey::Space);
    assert_eq!(response.preedit.as_deref(), Some("日本語"));
    assert!(response.commit.is_none());
    assert!(!response.pass_through);
}

#[test]
fn selected_kanji_is_committed_once_and_enter_is_consumed() {
    let mut ime = InputMethod::new(FixtureDictionary);
    ime.handle(ImeKey::ModeOn);
    select_japanese_candidate(&mut ime);

    let commit = ime.handle(ImeKey::Enter);
    assert_eq!(commit.commit.as_deref(), Some("日本語"));
    assert!(commit.preedit.is_none());
    assert!(!commit.pass_through);
    assert!(!ime.is_composing());

    let next = ime.handle(ImeKey::Enter);
    assert!(next.commit.is_none());
    assert!(next.pass_through);
}

#[test]
fn escaping_kanji_conversion_restores_the_reading_for_one_commit() {
    let mut ime = InputMethod::new(FixtureDictionary);
    ime.handle(ImeKey::ModeOn);
    select_japanese_candidate(&mut ime);

    let cancelled = ime.handle(ImeKey::Escape);
    assert_eq!(cancelled.preedit.as_deref(), Some("にほんご"));
    assert!(cancelled.commit.is_none());
    assert!(!cancelled.pass_through);
    assert!(ime.is_composing());

    let commit = ime.handle(ImeKey::Enter);
    assert_eq!(commit.commit.as_deref(), Some("にほんご"));
    assert!(commit.preedit.is_none());
    assert!(!commit.pass_through);
    assert!(!ime.is_composing());

    let next = ime.handle(ImeKey::Enter);
    assert!(next.commit.is_none());
    assert!(next.pass_through);
}

#[test]
fn missing_conversion_candidates_keep_the_reading_available_to_commit() {
    let mut ime = InputMethod::new(EmptyCandidateSource);
    ime.handle(ImeKey::ModeOn);
    for key in "nihongo".chars() {
        ime.handle(ImeKey::Char(key));
    }

    let conversion = ime.handle(ImeKey::Space);
    assert_eq!(conversion.preedit.as_deref(), Some("にほんご"));
    assert!(conversion.commit.is_none());
    assert!(!conversion.pass_through);

    let commit = ime.handle(ImeKey::Enter);
    assert_eq!(commit.commit.as_deref(), Some("にほんご"));
    assert!(commit.preedit.is_none());
    assert!(!commit.pass_through);
    assert!(!ime.is_composing());

    let next = ime.handle(ImeKey::Enter);
    assert!(next.commit.is_none());
    assert!(next.pass_through);
}

#[test]
fn focus_loss_discards_the_old_candidate_and_allows_a_new_commit() {
    let mut ime = InputMethod::new(FixtureDictionary);
    ime.handle(ImeKey::ModeOn);
    select_japanese_candidate(&mut ime);

    // Simulate focus loss by explicitly resetting the engine.
    ime.reset();
    assert!(ime.preedit().is_none());
    assert!(!ime.is_composing());

    let first_enter_after_focus_change = ime.handle(ImeKey::Enter);
    assert!(first_enter_after_focus_change.commit.is_none());
    assert!(first_enter_after_focus_change.pass_through);

    let first_key_after_focus_change = ime.handle(ImeKey::Char('a'));
    assert!(first_key_after_focus_change.preedit_started);
    assert_eq!(first_key_after_focus_change.preedit.as_deref(), Some("あ"));
    assert!(first_key_after_focus_change.commit.is_none());
    assert!(!first_key_after_focus_change.pass_through);

    let fresh_commit = ime.handle(ImeKey::Enter);
    assert_eq!(fresh_commit.commit.as_deref(), Some("あ"));
    assert!(fresh_commit.preedit.is_none());
    assert!(!fresh_commit.pass_through);
    assert!(!ime.is_composing());

    let next = ime.handle(ImeKey::Enter);
    assert!(next.commit.is_none());
    assert!(next.pass_through);
}

#[test]
fn focus_reset_discards_pending_romaji_before_new_input() {
    let mut ime = InputMethod::new(FixtureDictionary);
    ime.handle(ImeKey::ModeOn);
    let pending = ime.handle(ImeKey::Char('n'));
    assert_eq!(pending.preedit.as_deref(), Some("n"));
    assert!(pending.commit.is_none());

    // Drive the engine reset without a windowing backend.
    ime.reset();
    assert!(ime.preedit().is_none());

    let fresh = ime.handle(ImeKey::Char('a'));
    assert!(fresh.preedit_started);
    assert_eq!(fresh.preedit.as_deref(), Some("あ"));
    assert!(fresh.commit.is_none());
    assert_eq!(ime.handle(ImeKey::Enter).commit.as_deref(), Some("あ"));
}

#[test]
fn switching_to_direct_input_after_focus_reset_drops_old_candidate() {
    let mut ime = InputMethod::new(FixtureDictionary);
    ime.handle(ImeKey::ModeOn);
    select_japanese_candidate(&mut ime);
    ime.reset();

    // Simulate the new field selecting direct input before its first key.
    let mode_change = ime.handle(ImeKey::ModeOff);
    assert_eq!(mode_change.mode_changed, Some(nagi_ime::InputMode::Direct));
    assert!(mode_change.commit.is_none());

    let first_key = ime.handle(ImeKey::Char('a'));
    assert!(first_key.pass_through);
    assert!(first_key.preedit.is_none());
    assert!(first_key.commit.is_none());
}
