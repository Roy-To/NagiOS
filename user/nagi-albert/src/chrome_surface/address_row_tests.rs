//! Host acceptance for the toolbar's address row: what is drawn, what a press
//! does, and where editing is taking place must agree.

use super::*;
use crate::browser_state::BrowserState;
use crate::input::{chrome_action_at, CHROME_HEIGHT};
use crate::ui::{self, BrowserChromeAction, BrowserChromeOutcome};

const HEIGHT: u32 = 200;
const WIDTHS: [u32; 7] = [640, 320, 200, 160, 110, 91, 60];

fn render(view: &BrowserChromeView, width: u32) -> Vec<u8> {
    let mut frame = vec![0; (width * HEIGHT * 4) as usize];
    render_chrome(&mut frame, width, HEIGHT, width as usize * 4, view).unwrap();
    frame
}

fn pixel(frame: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    let offset = ((y * width + x) * 4) as usize;
    frame[offset..offset + 3].try_into().unwrap()
}

/// Columns of the address row in which `matches` holds for every caret row.
fn full_columns(frame: &[u8], width: u32, color: [u8; 3]) -> Vec<u32> {
    (0..width)
        .filter(|x| (27..39).all(|y| pixel(frame, width, *x, y) == color))
        .collect()
}

fn selected_columns(frame: &[u8], width: u32) -> Vec<u32> {
    (0..width)
        .filter(|x| (27..39).any(|y| pixel(frame, width, *x, y) == SELECTION_BG))
        .collect()
}

/// First column right of the room for text in the drawn address field.
fn text_end(state: &BrowserState, width: u32) -> u32 {
    let field = address_rect(&ui::view(state), width);
    field.x + field.width - 5
}

fn act(state: &mut BrowserState, action: BrowserChromeAction) -> BrowserChromeOutcome {
    ui::dispatch(state, action, 1).unwrap()
}

fn type_text(state: &mut BrowserState, text: &str) {
    for character in text.chars() {
        act(
            state,
            BrowserChromeAction::InsertAddressText(character.to_string()),
        );
    }
}

fn visit(state: &mut BrowserState, url: &str) {
    let tab = state.active_tab_id().unwrap();
    let request = state.navigate(tab, url).unwrap();
    state
        .complete_navigation(tab, request.id, "Page", 1)
        .unwrap();
}

#[test]
fn unavailable_history_controls_ignore_presses_and_available_ones_ask_the_active_tab() {
    let press = |state: &BrowserState, x| chrome_action_at(&ui::view(state), 320, x, 31);
    let mut state = BrowserState::new();
    let first = state.active_tab_id().unwrap();
    assert_eq!(press(&state, 12), None);
    assert_eq!(press(&state, 37), None);
    assert_eq!(press(&state, 62), Some(BrowserChromeAction::Reload));

    visit(&mut state, "https://one.example/");
    assert_eq!(press(&state, 12), None);
    visit(&mut state, "https://two.example/");
    assert_eq!(press(&state, 37), None);

    let back = press(&state, 12).expect("Back is available after two visits");
    let BrowserChromeOutcome::Navigate(request) = act(&mut state, back) else {
        panic!("Back did not produce a navigation request");
    };
    assert_eq!(request.tab_id, first);
    assert_eq!(request.url, "https://one.example/");
    state
        .complete_navigation(first, request.id, "One", 2)
        .unwrap();
    assert_eq!(press(&state, 12), None);

    // Another tab's history does not enable the controls of the active tab.
    act(&mut state, BrowserChromeAction::NewTab);
    assert_eq!(press(&state, 12), None);
    assert_eq!(press(&state, 37), None);
    act(&mut state, BrowserChromeAction::SelectTab(first));

    let forward = press(&state, 37).expect("Forward is available after going back");
    let BrowserChromeOutcome::Navigate(request) = act(&mut state, forward) else {
        panic!("Forward did not produce a navigation request");
    };
    assert_eq!(request.tab_id, first);
    assert_eq!(request.url, "https://two.example/");
}

#[test]
fn only_presses_on_the_drawn_address_field_focus_it() {
    let view = ui::view(&BrowserState::new());
    for width in WIDTHS {
        let frame = render(&view, width);
        for y in 20..CHROME_HEIGHT {
            for x in 0..width {
                // No other control in this row uses the field's colors.
                let drawn =
                    [ADDRESS_BG, ADDRESS_TEXT, BORDER].contains(&pixel(&frame, width, x, y));
                let focuses = chrome_action_at(&view, width, x, y)
                    == Some(BrowserChromeAction::FocusAddressBar);
                assert_eq!(focuses, drawn, "width {width}, point {x},{y}");
            }
        }
    }
}

#[test]
fn focusing_shows_the_selection_and_typing_replaces_it_with_a_caret() {
    let mut state = BrowserState::new();
    visit(&mut state, "https://one.example/");
    let idle = render(&ui::view(&state), 320);
    assert!(selected_columns(&idle, 320).is_empty());
    assert!(full_columns(&idle, 320, ADDRESS_TEXT).is_empty());

    act(&mut state, BrowserChromeAction::FocusAddressBar);
    let focused = render(&ui::view(&state), 320);
    let selected = selected_columns(&focused, 320);
    let text_width = text_pixel_width("https://one.example/");
    assert_eq!(selected.first(), Some(&84));
    assert_eq!(selected.last(), Some(&(84 + text_width - 1)));
    assert!(full_columns(&focused, 320, ADDRESS_TEXT).is_empty());

    type_text(&mut state, "ab");
    let typed = render(&ui::view(&state), 320);
    assert!(selected_columns(&typed, 320).is_empty());
    let caret = 84 + text_pixel_width("ab") - 1;
    assert_eq!(full_columns(&typed, 320, ADDRESS_TEXT), [caret]);

    act(&mut state, BrowserChromeAction::BlurAddressBar);
    assert_eq!(render(&ui::view(&state), 320), idle);
}

#[test]
fn long_utf8_input_keeps_the_edit_position_visible_and_submits_in_full() {
    let address = format!("example.org/{}終", "日本語abc端末".repeat(20));
    for width in WIDTHS.into_iter().filter(|width| *width >= 110) {
        let mut state = BrowserState::new();
        act(&mut state, BrowserChromeAction::FocusAddressBar);
        type_text(&mut state, &address);
        let before = render(&ui::view(&state), width);
        let right = width - 5;
        let caret = full_columns(&before, width, ADDRESS_TEXT);
        assert_eq!(caret.len(), 1, "width {width}");
        assert!((84..right - 1).contains(&caret[0]), "width {width}");

        // The character just typed appears directly before the caret.
        type_text(&mut state, "H");
        let after = render(&ui::view(&state), width);
        let caret = full_columns(&after, width, ADDRESS_TEXT);
        // The caret may not touch the glyph's own full-height strokes.
        assert_eq!(caret.len(), 1, "width {width}");
        for row in 0..7 {
            assert_eq!(
                pixel(&after, width, caret[0] - 5, 29 + row),
                ADDRESS_TEXT,
                "width {width}, row {row}"
            );
        }
        act(&mut state, BrowserChromeAction::DeleteAddressBackward);
        assert_eq!(render(&ui::view(&state), width), before);

        // Scrolling the view leaves the entered address whole.
        let expected = crate::address_bar::normalize_address(&address).unwrap();
        let BrowserChromeOutcome::Navigate(request) =
            act(&mut state, BrowserChromeAction::SubmitAddress)
        else {
            panic!("address submission did not produce a navigation request");
        };
        assert_eq!(request.url, expected);
    }
}

#[test]
fn selecting_a_long_address_shows_its_start_highlighted_across_the_field() {
    let mut state = BrowserState::new();
    visit(
        &mut state,
        &format!("https://one.example/{}", "a".repeat(200)),
    );
    let idle = render(&ui::view(&state), 320);
    act(&mut state, BrowserChromeAction::FocusAddressBar);
    let focused = render(&ui::view(&state), 320);
    let selected = selected_columns(&focused, 320);
    assert_eq!(selected.first(), Some(&84));
    let end = text_end(&state, 320);
    assert_eq!(selected.last(), Some(&(end - 1)));
    // The same leading text is shown, so the host stays readable.
    for y in 27..39 {
        for x in 84..end {
            assert_eq!(
                pixel(&focused, 320, x, y) == ADDRESS_TEXT,
                pixel(&idle, 320, x, y) == ADDRESS_TEXT,
                "point {x},{y}"
            );
        }
    }
}

#[test]
fn a_composition_past_the_field_stays_visible_until_it_is_cancelled() {
    let mut state = BrowserState::new();
    act(&mut state, BrowserChromeAction::FocusAddressBar);
    type_text(&mut state, &format!("example.org/{}", "a".repeat(80)));
    let before = render(&ui::view(&state), 320);

    let compose = |text: &str, selection| BrowserChromeAction::UpdateAddressComposition {
        text: text.to_owned(),
        selection,
    };
    act(&mut state, compose("端末", 6..6));
    let caret_only = render(&ui::view(&state), 320);
    assert_ne!(caret_only, before);
    assert_eq!(full_columns(&caret_only, 320, ADDRESS_TEXT).len(), 1);

    act(&mut state, compose("端末", 3..6));
    let selected = selected_columns(&render(&ui::view(&state), 320), 320);
    assert_eq!(selected.len() as u32, text_pixel_width("末"));
    let end = text_end(&state, 320);
    assert!(selected.iter().all(|x| (84..end).contains(x)));

    // A preedit wider than the field still shows the end being typed.
    let long = "末".repeat(60);
    act(&mut state, compose(&long, long.len()..long.len()));
    let wide = render(&ui::view(&state), 320);
    let caret = full_columns(&wide, 320, ADDRESS_TEXT);
    assert_eq!(caret.len(), 1);
    assert!((end - 20..end + 4).contains(&caret[0]));

    act(&mut state, BrowserChromeAction::CancelAddressComposition);
    assert_eq!(render(&ui::view(&state), 320), before);
}

#[test]
fn editing_marks_never_leave_the_field() {
    let mut state = BrowserState::new();
    visit(
        &mut state,
        &format!("https://one.example/{}", "日".repeat(90)),
    );
    // A host that offers bookmarks leaves the address less room.
    let toolbars = (60..=200).flat_map(|width| [(width, false), (width, true)]);
    for (width, offers_bookmarks) in toolbars {
        let offer = |mut view: BrowserChromeView| {
            view.offers_bookmarks = offers_bookmarks;
            view
        };
        let idle = render(&offer(ui::view(&state)), width);
        act(&mut state, BrowserChromeAction::FocusAddressBar);
        let selected = ui::view(&state);
        type_text(&mut state, "日本語https://nagi.example/path/to/page");
        let typed = ui::view(&state);
        // A caller may show another URL than the one being edited; the stale
        // selection must neither panic nor split a character.
        let mut replaced = typed.clone();
        replaced.address_text = "日本".to_owned();
        for view in [selected, typed, replaced].map(offer) {
            let frame = render(&view, width);
            let field = address_rect(&view, width);
            for y in 20..CHROME_HEIGHT {
                for x in 0..width {
                    let inside = (field.x + 1..(field.x + field.width).saturating_sub(1))
                        .contains(&x)
                        && (field.y + 1..field.y + field.height - 1).contains(&y);
                    let border = address_field_contains(&view, width, x, y) && !inside;
                    let expected = if border {
                        ACCENT
                    } else {
                        pixel(&idle, width, x, y)
                    };
                    assert!(
                        inside || pixel(&frame, width, x, y) == expected,
                        "width {width}, point {x},{y}"
                    );
                }
            }
        }
        act(&mut state, BrowserChromeAction::BlurAddressBar);
    }
}
