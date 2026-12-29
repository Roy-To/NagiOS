//! Changing the query anywhere, not only at its end, and what the field shows.

use super::tests::{answered, pixel, readable_at, result, DOWN, LOCALES};
use super::*;
use crate::actions::ActionAvailability;
use crate::localization::Locale;
use crate::screen::SearchKeyAction::{Ignored, Open, Redraw, Search};
use crate::screen::{SearchKey, SearchPhase, SearchScreen};
use nagi_ui::interaction::KeyCode;

const LEFT: SearchKey = SearchKey::Navigation(KeyCode::ArrowLeft);
const RIGHT: SearchKey = SearchKey::Navigation(KeyCode::ArrowRight);
const HOME: SearchKey = SearchKey::Navigation(KeyCode::Home);
const END: SearchKey = SearchKey::Navigation(KeyCode::End);
const TAB: SearchKey = SearchKey::Navigation(KeyCode::Tab);
const ENTER: SearchKey = SearchKey::Navigation(KeyCode::Enter);

fn typed(text: &str) -> SearchScreen {
    let mut screen = SearchScreen::new(Locale::EnUs);
    screen.set_query(text);
    screen
}

/// Where the caret is drawn: the only line of its height in the field.
fn caret(image: &SearchImage, field_y: i32) -> i32 {
    let ink = Some(rgba(ColorRole::TextPrimary));
    let line =
        |x: i32| (field_y + 4..field_y + FIELD_HEIGHT - 4).all(|y| pixel(image, x, y) == ink);
    let found: Vec<_> = (0..i32::from(image.width)).filter(|&x| line(x)).collect();
    assert_eq!(found.len(), 1, "carets: {found:?}");
    found[0]
}

#[test]
fn letters_in_the_middle_are_changed_and_searched_for() {
    let mut screen = typed("plxn");
    for (key, action, query) in [
        (LEFT, Redraw, "plxn"),
        (SearchKey::Backspace, Search, "pln"),
        (SearchKey::Text('a'), Search, "plan"),
        (SearchKey::Text('i'), Search, "plain"),
        (LEFT, Redraw, "plain"),
        (SearchKey::Delete, Search, "plan"),
        (HOME, Redraw, "plan"),
        (SearchKey::Text('日'), Search, "日plan"),
        (END, Redraw, "日plan"),
        (SearchKey::Text('s'), Search, "日plans"),
    ] {
        assert_eq!(screen.handle_key(key), action, "{key:?} {query}");
        assert_eq!(screen.query(), query, "{key:?}");
    }
}

#[test]
fn the_caret_moves_by_whole_characters_and_stops_at_the_ends() {
    let mut screen = typed("a検é");
    assert_eq!(screen.handle_key(RIGHT), Ignored);
    assert_eq!(screen.handle_key(END), Ignored);
    assert_eq!(screen.handle_key(SearchKey::Delete), Ignored);
    for at in [4, 1, 0] {
        assert_eq!(screen.handle_key(LEFT), Redraw);
        assert_eq!(screen.frame().caret, at);
    }
    assert_eq!(screen.handle_key(LEFT), Ignored);
    assert_eq!(screen.handle_key(HOME), Ignored);
    assert_eq!(screen.handle_key(SearchKey::Backspace), Ignored);
    for at in [1, 4, 6] {
        assert_eq!(screen.handle_key(RIGHT), Redraw);
        assert_eq!(screen.frame().caret, at);
    }
    // An empty field has nowhere to go and nothing to take out.
    let mut empty = typed("");
    for key in [
        LEFT,
        RIGHT,
        HOME,
        END,
        SearchKey::Backspace,
        SearchKey::Delete,
    ] {
        assert_eq!(empty.handle_key(key), Ignored, "{key:?}");
    }
}

#[test]
fn drawing_a_frame_aligns_caret_offsets_to_the_query() {
    let mut frame = typed("a検é").frame();
    for (offset, expected) in [(2, 1), (5, 4), (7, 6)] {
        frame.caret = expected;
        let expected_image = draw(&frame, 320, 200);
        frame.caret = offset;
        assert_eq!(draw(&frame, 320, 200).rgba8, expected_image.rgba8);
    }
}

#[cfg(all(unix, feature = "linux-product-entry"))]
#[test]
fn pointer_caret_stays_on_visible_character_boundaries() {
    let frame = typed("a検é").frame();
    let (_, targets) = draw_with_targets(&frame, 320, 200, None);
    let field = targets.field.unwrap();
    let left = FIELD_TEXT_LEFT as u16;
    let boundary = |value: &str| left + width_of(value) as u16;
    assert_eq!(field.caret_at(&frame.query, left, 25), Some(0));
    assert_eq!(field.caret_at(&frame.query, boundary("a"), 25), Some(1));
    assert_eq!(field.caret_at(&frame.query, boundary("a検"), 25), Some(4));
    assert_eq!(field.caret_at(&frame.query, boundary("a検é"), 25), Some(6));
    assert_eq!(field.caret_at(&frame.query, 1, 25), None);

    let frame = typed(&"a検é".repeat(14)).frame();
    let (_, targets) = draw_with_targets(&frame, 60, 200, None);
    let field = targets.field.unwrap();
    let first = field.caret_at(&frame.query, left, 25).unwrap();
    assert!(first > 0);
    assert!(frame.query.is_char_boundary(first));
    assert_eq!(
        field.caret_at(&frame.query, 51, 25),
        Some(frame.query.len())
    );
}

#[test]
fn text_set_by_the_host_is_edited_from_its_end() {
    let mut screen = typed("a long query");
    screen.handle_key(HOME);
    screen.set_query("日本");
    assert_eq!(screen.frame().caret, 6);
    screen.handle_key(HOME);
    // The same text again changes nothing, also not the caret.
    screen.set_query("日本");
    assert_eq!(screen.frame().caret, 0);
    screen.set_query("");
    screen.handle_key(SearchKey::Text('x'));
    assert_eq!(screen.query(), "x");
}

#[test]
fn moving_the_caret_keeps_the_results_and_the_selection() {
    let rows = || vec![result(1, "Plan", ActionAvailability::Ready)];
    let mut screen = answered(Locale::EnUs, rows(), Vec::new());
    screen.handle_key(DOWN);
    let before = screen.frame();
    for key in [LEFT, HOME, RIGHT, END] {
        assert_eq!(screen.handle_key(key), Redraw);
        assert_eq!(screen.phase(), SearchPhase::Ready);
        assert_eq!(screen.frame().rows, before.rows);
        assert_eq!(screen.frame().keys, before.keys);
    }
    assert!(matches!(screen.handle_key(ENTER), Open(_)));
    // The reason a row did not open stays too, until the text changes.
    let unavailable = ActionAvailability::Unavailable {
        reason_key: "search.cannot_open".to_owned(),
    };
    let blocked = result(1, "Plan", unavailable);
    let mut screen = answered(Locale::EnUs, vec![blocked], Vec::new());
    screen.handle_key(DOWN);
    screen.handle_key(ENTER);
    assert!(screen.frame().refused);
    screen.handle_key(LEFT);
    assert!(screen.frame().refused);
    // An edit in the middle removes the rows like one at the end.
    assert_eq!(screen.handle_key(SearchKey::Delete), Search);
    assert_eq!(screen.query(), "Pla");
    assert!(screen.frame().rows.is_empty() && !screen.frame().refused);
}

#[test]
fn the_strip_has_the_arrows_while_it_has_the_focus() {
    let mut file = result(2, "Planner", ActionAvailability::Ready);
    file.category = crate::search::SearchCategory::Files;
    let rows = vec![result(1, "Plan", ActionAvailability::Ready), file];
    let mut screen = answered(Locale::EnUs, rows, Vec::new());
    screen.handle_key(LEFT);
    screen.handle_key(TAB);
    for key in [RIGHT, HOME, END, LEFT] {
        screen.handle_key(key);
        assert_eq!(screen.frame().caret, 3, "{key:?}");
        assert!(screen.frame().categories_focused);
    }
    // Typing goes to where the caret was left.
    assert_eq!(screen.handle_key(SearchKey::Text('i')), Search);
    assert_eq!(screen.query(), "Plain");
    assert!(!screen.frame().categories_focused);
}

#[test]
fn a_long_query_shows_the_text_on_both_sides_of_the_caret() {
    // Unlike neighbours, so that a wrong part of the text cannot pass.
    let query: String = ('a'..='z').chain('A'..='Z').chain('0'..='9').collect();
    for locale in LOCALES {
        for (width, height) in [(640, 480), (320, 200), (160, 60)] {
            let mut screen = SearchScreen::new(locale);
            screen.set_query(query.clone());
            // The title above the field is left out on a low surface.
            let field_y = if height > 60 { 20 } else { 0 };
            for at in (0..=query.len()).rev() {
                let context = format!("{locale:?} {width} {at}");
                let image = draw(&screen.frame(), width, height);
                let x = caret(&image, field_y);
                let before = &query[at.saturating_sub(5)..at];
                // The caret covers the edge of the letter right after it.
                let after = &query[(at + 1).min(query.len())..(at + 5).min(query.len())];
                for (text, left) in [(before, x - width_of(before)), (after, x + 7)] {
                    if !text.is_empty() {
                        let ink = rgba(ColorRole::TextPrimary);
                        let shown = readable_at(&image, text, ink, left, field_y + 5);
                        assert!(shown, "{text} {context}");
                    }
                }
                // Nothing is drawn over the frame on either side.
                for edge in [MARGIN, i32::from(width) - MARGIN - 1] {
                    let line = (field_y..field_y + FIELD_HEIGHT)
                        .all(|y| pixel(&image, edge, y) == Some(rgba(ColorRole::Focus)));
                    assert!(line, "{edge} {context}");
                }
                screen.handle_key(LEFT);
            }
        }
    }
}

#[test]
fn a_wide_glyph_after_the_caret_is_visible_when_it_fits() {
    let room = width_of("bbb");
    assert_eq!(around_caret("ab検", 2, room), (2, "b", "検"));
    assert_eq!(around_caret("ab検", 2, width_of("b")), (2, "b", ""));
}
