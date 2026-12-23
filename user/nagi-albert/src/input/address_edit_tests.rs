//! Host acceptance for editing the address with the keyboard: each evdev key
//! goes through the same translation and dispatch as in the browser loop.

use super::address_key_action;
use crate::browser_state::BrowserState;
use crate::navigation::NavigationRequest;
use crate::ui::{self, BrowserChromeAction, BrowserChromeOutcome};

const ESCAPE: u16 = 1;
const BACKSPACE: u16 = 14;
const ENTER: u16 = 28;
const A: u16 = 30;
const X: u16 = 45;
const KEYPAD_ENTER: u16 = 96;
const HOME: u16 = 102;
const LEFT: u16 = 105;
const RIGHT: u16 = 106;
const END: u16 = 107;
const DELETE: u16 = 111;

fn focused(text: &str) -> BrowserState {
    let mut state = BrowserState::new();
    state.address_bar_mut().focus();
    state.address_bar_mut().insert_text(text).unwrap();
    state
}

fn press_with(state: &mut BrowserState, code: u16, control: bool, shift: bool) {
    let action = address_key_action(code, control, shift).expect("the key has an action");
    ui::dispatch(state, action, 1).unwrap();
}

fn press(state: &mut BrowserState, keys: &[u16]) {
    for &code in keys {
        press_with(state, code, false, false);
    }
}

fn extend(state: &mut BrowserState, keys: &[u16]) {
    for &code in keys {
        press_with(state, code, false, true);
    }
}

/// The text with the selection in brackets, or a bar at the caret.
fn shown(state: &BrowserState) -> String {
    let view = ui::view(state);
    let (text, range) = (view.address_text, view.address_selection);
    let (before, after) = (&text[..range.start], &text[range.end..]);
    if range.is_empty() {
        format!("{before}|{after}")
    } else {
        format!("{before}[{}]{after}", &text[range])
    }
}

fn load(state: &mut BrowserState, url: &str) -> NavigationRequest {
    let tab = state.active_tab_id().unwrap();
    state.navigate(tab, url).unwrap()
}

fn finish(state: &mut BrowserState, request: &NavigationRequest) {
    state
        .complete_navigation(request.tab_id, request.id, "Page", 1)
        .unwrap();
}

#[test]
fn the_caret_moves_by_whole_characters_and_stops_at_the_ends() {
    let mut state = focused("a日b");
    assert_eq!(shown(&state), "a日b|");
    press(&mut state, &[RIGHT]);
    assert_eq!(shown(&state), "a日b|");
    press(&mut state, &[LEFT, LEFT]);
    assert_eq!(shown(&state), "a|日b");
    press(&mut state, &[X]);
    assert_eq!(shown(&state), "ax|日b");
    press(&mut state, &[RIGHT]);
    assert_eq!(shown(&state), "ax日|b");
    press(&mut state, &[HOME, LEFT]);
    assert_eq!(shown(&state), "|ax日b");
    press(&mut state, &[END]);
    assert_eq!(shown(&state), "ax日b|");
}

#[test]
fn shift_extends_from_the_same_end_and_can_turn_around() {
    let mut state = focused("a日bc");
    press(&mut state, &[LEFT, LEFT]);
    extend(&mut state, &[LEFT]);
    assert_eq!(shown(&state), "a[日]bc");
    extend(&mut state, &[RIGHT]);
    assert_eq!(shown(&state), "a日|bc");
    extend(&mut state, &[RIGHT]);
    assert_eq!(shown(&state), "a日[b]c");
    extend(&mut state, &[HOME]);
    assert_eq!(shown(&state), "[a日]bc");
    extend(&mut state, &[END]);
    assert_eq!(shown(&state), "a日[bc]");
    // Without Shift the caret goes to that side of the selection.
    press(&mut state, &[LEFT]);
    assert_eq!(shown(&state), "a日|bc");
    extend(&mut state, &[END]);
    press(&mut state, &[RIGHT]);
    assert_eq!(shown(&state), "a日bc|");
}

#[test]
fn control_a_selects_all_and_typing_replaces_it() {
    let mut state = focused("one.example");
    press_with(&mut state, A, true, false);
    assert_eq!(shown(&state), "[one.example]");
    extend(&mut state, &[LEFT]);
    assert_eq!(shown(&state), "[one.exampl]e");
    press_with(&mut state, A, true, false);
    press(&mut state, &[A]);
    assert_eq!(shown(&state), "a|");
    // Other Control combinations never type a character.
    assert_eq!(address_key_action(X, true, false), None);
    assert_eq!(address_key_action(ENTER, true, false), None);
}

#[test]
fn delete_removes_the_next_character_or_the_selection() {
    let mut state = focused("a日bc");
    press(&mut state, &[DELETE]);
    assert_eq!(shown(&state), "a日bc|");
    press(&mut state, &[HOME, RIGHT, DELETE]);
    assert_eq!(shown(&state), "a|bc");
    extend(&mut state, &[END]);
    press(&mut state, &[DELETE]);
    assert_eq!(shown(&state), "a|");
    press(&mut state, &[BACKSPACE]);
    assert_eq!(shown(&state), "|");
}

#[test]
fn copy_and_cut_take_the_selection_or_else_everything() {
    let mut state = focused("a日bc");
    press(&mut state, &[HOME, RIGHT]);
    extend(&mut state, &[RIGHT, RIGHT]);
    assert_eq!(state.address_bar().clipboard_text(), "日b");
    ui::dispatch(&mut state, BrowserChromeAction::CutAddressText, 1).unwrap();
    assert_eq!(shown(&state), "a|c");
    assert_eq!(state.address_bar().clipboard_text(), "ac");
    ui::dispatch(&mut state, BrowserChromeAction::CutAddressText, 1).unwrap();
    assert_eq!(shown(&state), "|");
}

#[test]
fn both_enter_keys_open_the_address_and_escape_restores_it() {
    for key in [ENTER, KEYPAD_ENTER] {
        let mut state = focused("one.example");
        let action = address_key_action(key, false, false).unwrap();
        let Ok(BrowserChromeOutcome::Navigate(request)) = ui::dispatch(&mut state, action, 1)
        else {
            panic!("Enter did not open the address");
        };
        assert_eq!(request.url, "https://one.example/");
        assert!(!ui::view(&state).address_focused);
    }
    let mut state = focused("one.example");
    press(&mut state, &[LEFT, DELETE, ESCAPE]);
    let view = ui::view(&state);
    assert_eq!(view.address_text, "about:blank");
    assert!(!view.address_focused);
}

#[test]
fn moving_during_a_composition_changes_nothing() {
    let mut state = focused("a日b");
    press(&mut state, &[LEFT]);
    let bar = state.address_bar_mut();
    bar.update_composition("にほ", 0..3).unwrap();
    let before = state.clone();
    for (key, control) in [(LEFT, false), (HOME, false), (DELETE, false), (A, true)] {
        let action = address_key_action(key, control, false).unwrap();
        assert!(ui::dispatch(&mut state, action, 1).is_err());
        assert_eq!(state, before);
    }
    // Neither does Cut, which would take the rest of the address along.
    assert!(ui::dispatch(&mut state, BrowserChromeAction::CutAddressText, 1).is_err());
    assert_eq!(state, before);
    let bar = state.address_bar_mut();
    bar.commit_composition("日本").unwrap();
    assert_eq!(shown(&state), "a日日本|b");
}

#[test]
fn leaving_the_field_drops_a_composition() {
    let mut state = BrowserState::new();
    ui::dispatch(&mut state, BrowserChromeAction::FocusAddressBar, 1).unwrap();
    let bar = state.address_bar_mut();
    bar.update_composition("に", 0..3).unwrap();
    press(&mut state, &[ESCAPE]);
    let view = ui::view(&state);
    assert!(!view.address_composing);
    assert_eq!(view.address_text, "about:blank");
}

#[test]
fn a_page_that_finishes_loading_keeps_the_focused_address_selected() {
    let mut state = BrowserState::new();
    let request = load(&mut state, "https://one.example/");
    ui::dispatch(&mut state, BrowserChromeAction::FocusAddressBar, 1).unwrap();
    finish(&mut state, &request);
    assert_eq!(shown(&state), "[https://one.example/]");
    press(&mut state, &[X]);
    assert_eq!(shown(&state), "x|");

    // The same while the caret has been placed but nothing was typed.
    press(&mut state, &[ESCAPE]);
    let request = load(&mut state, "https://two.example/");
    ui::dispatch(&mut state, BrowserChromeAction::FocusAddressBar, 1).unwrap();
    press(&mut state, &[END, LEFT]);
    finish(&mut state, &request);
    assert_eq!(shown(&state), "https://two.example|/");

    // A redirect shows another address, which is selected as a whole.
    press(&mut state, &[ESCAPE]);
    let request = load(&mut state, "https://three.example/");
    ui::dispatch(&mut state, BrowserChromeAction::FocusAddressBar, 1).unwrap();
    state
        .redirect(request.tab_id, request.id, "https://four.example/")
        .unwrap();
    assert_eq!(shown(&state), "[https://four.example/]");

    // Typed text still wins over the page.
    press(&mut state, &[X]);
    finish(&mut state, &request);
    assert_eq!(shown(&state), "x|");
}

#[test]
fn an_address_may_contain_another_address() {
    for (typed, url) in [
        (
            "one.example/?next=https://two.example/",
            "https://one.example/?next=https://two.example/",
        ),
        (
            "one.example?u=http://two.example",
            "https://one.example/?u=http://two.example",
        ),
        (
            "one.example/save/https://two.example/",
            "https://one.example/save/https://two.example/",
        ),
        (
            "one.example#https://two.example",
            "https://one.example/#https://two.example",
        ),
    ] {
        let mut state = focused(typed);
        let outcome = ui::dispatch(&mut state, BrowserChromeAction::SubmitAddress, 1);
        let Ok(BrowserChromeOutcome::Navigate(request)) = outcome else {
            panic!("{typed}: {outcome:?}");
        };
        assert_eq!(request.url, url);
    }
    for typed in [
        "ftp://one.example/",
        "view-source:https://one.example/",
        "javascript://one.example/%0aalert(1)",
        "user:word@one.example/?next=https://two.example/",
        "://one.example/",
    ] {
        let mut state = focused(typed);
        let outcome = ui::dispatch(&mut state, BrowserChromeAction::SubmitAddress, 1);
        assert!(outcome.is_err(), "{typed}: {outcome:?}");
        assert!(ui::view(&state).address_invalid);
    }
}
