//! Host acceptance for Japanese text in the browser's own surfaces: it uses
//! the shared app font, and every translated message can be read.

use super::*;
use crate::browser_state::BrowserState;
use crate::ui;
use nagi_localization::{text, Locale};

/// The lit cells of one character drawn alone on black, trimmed to its rows.
fn drawn(character: char) -> Vec<Vec<bool>> {
    let (width, height) = (16, 16);
    let mut frame = vec![0; (width * height * 4) as usize];
    let value = character.to_string();
    draw_text(&mut frame, width, height, 64, 0, 3, &value, ICON, width);
    let rows: Vec<Vec<bool>> = frame
        .chunks_exact(64)
        .map(|row| row.chunks_exact(4).map(|cell| cell[..3] == ICON).collect())
        .collect();
    let lit = |row: &Vec<bool>| row.contains(&true);
    let first = rows.iter().position(lit).unwrap();
    let last = rows.iter().rposition(lit).unwrap();
    rows[first..=last].to_vec()
}

#[test]
fn a_japanese_page_title_is_drawn_with_glyphs_of_its_own() {
    let missing = drawn('\u{e000}');
    let title = "日本の文書を検索";
    for character in title.chars() {
        assert_ne!(drawn(character), missing, "{character}");
    }

    let mut state = BrowserState::new();
    let tab = state.active_tab_id().unwrap();
    let request = state.navigate(tab, "https://one.example/").unwrap();
    state
        .complete_navigation(tab, request.id, title, 1)
        .unwrap();
    let width = 320;
    let mut frame = vec![0; (width * 200 * 4) as usize];
    render_chrome(
        &mut frame,
        width,
        200,
        width as usize * 4,
        &ui::view(&state),
    )
    .unwrap();
    // Status line and tab: all of the title, inside the strip it belongs to.
    let ink = |left: u32, right: u32, rows: core::ops::Range<u32>| {
        rows.filter(|y| {
            (left..right).any(|x| {
                let offset = ((y * width + x) * 4) as usize;
                frame[offset..offset + 3] == ICON
            })
        })
        .collect::<Vec<_>>()
    };
    let end = 20 + text_pixel_width(title);
    let status = ink(20, end, TOOLBAR_HEIGHT..PAGE_TOP);
    assert!(status.first() > Some(&TOOLBAR_HEIGHT) && status.last() < Some(&(PAGE_TOP - 1)));
    let label = ink(10, 60, 0..20);
    assert!(label.first() > Some(&2) && label.last() < Some(&18));
}

#[test]
fn every_translated_browser_message_can_be_read() {
    let missing = drawn('\u{e000}');
    let catalog = include_str!("../../../nagi-localization/locales/en-US.lang");
    let keys: Vec<_> = catalog
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, _)| key)
        .filter(|key| key.starts_with("albert."))
        .collect();
    assert!(keys.len() > 20);
    for locale in [Locale::EnUs, Locale::JaJp] {
        for key in &keys {
            for character in text(locale, key).chars().filter(|value| *value != ' ') {
                assert_ne!(drawn(character), missing, "{key}: {character}");
            }
        }
    }
}
