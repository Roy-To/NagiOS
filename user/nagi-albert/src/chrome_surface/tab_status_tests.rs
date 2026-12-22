//! Host acceptance for the tab strip and the status line: the label names the
//! page the address belongs to, and load states differ by more than color.

use super::*;
use crate::browser_state::BrowserState;
use crate::ui::{self, BrowserChromeAction};

const HEIGHT: u32 = 200;
const WIDTHS: [u32; 5] = [640, 320, 200, 160, 110];
const STATUS_X: u32 = 20;
const STATUS_Y: u32 = 52;

fn render(view: &BrowserChromeView, width: u32) -> Vec<u8> {
    let mut frame = vec![0; (width * HEIGHT * 4) as usize];
    render_chrome(&mut frame, width, HEIGHT, width as usize * 4, view).unwrap();
    frame
}

/// The pixels of `color` in a rectangle, row by row.
fn mask(frame: &[u8], width: u32, area: Rect, color: [u8; 3]) -> Vec<bool> {
    (area.y..area.y + area.height)
        .flat_map(|y| (area.x..area.x + area.width).map(move |x| (x, y)))
        .map(|(x, y)| {
            let offset = ((y * width + x) * 4) as usize;
            frame[offset..offset + 3] == color
        })
        .collect()
}

/// Whether exactly `text` is drawn in the `room` pixels right of `x`.
fn reads(frame: &[u8], width: u32, x: u32, y: u32, room: u32, text: &str) -> bool {
    let area = Rect {
        x,
        y,
        width: room,
        height: 7,
    };
    let mut expected = vec![0; frame.len()];
    let stride = width as usize * 4;
    draw_text(&mut expected, width, HEIGHT, stride, x, y, text, ICON, room);
    mask(frame, width, area, ICON) == mask(&expected, width, area, ICON)
}

fn status_reads(frame: &[u8], width: u32, text: &str) -> bool {
    reads(frame, width, STATUS_X, STATUS_Y, width - 26, text)
}

fn tab_reads(view: &BrowserChromeView, width: u32, slot: u32, text: &str) -> bool {
    let tab_width = tab_strip_layout(view, width).tab_width;
    let x = 4 + slot * (tab_width + 3) + 6;
    reads(&render(view, width), width, x, 7, tab_width - 12, text)
}

fn status_mark(view: &BrowserChromeView) -> Vec<bool> {
    let area = Rect {
        x: 8,
        y: 52,
        width: 6,
        height: 6,
    };
    mask(&render(view, 320), 320, area, TAB_BG)
}

fn visit(state: &mut BrowserState, url: &str, title: &str) {
    let tab = state.active_tab_id().unwrap();
    let request = state.navigate(tab, url).unwrap();
    state
        .complete_navigation(tab, request.id, title, 1)
        .unwrap();
}

#[test]
fn a_page_without_a_title_is_named_by_its_address() {
    for title in ["", " \t\n"] {
        for (url, label) in [
            ("https://a.example/", "a.example"),
            ("http://b.example/x", "b.example/x"),
        ] {
            let mut state = BrowserState::new();
            visit(&mut state, url, title);
            let view = ui::view(&state);
            assert_eq!(view.page_title, label);
            assert_eq!(view.tabs[0].title, label);
            assert!(status_reads(&render(&view, 320), 320, label));
            assert!(tab_reads(&view, 320, 0, label));
        }
    }
    let mut state = BrowserState::new();
    assert_eq!(ui::view(&state).page_title, "New Tab");
    visit(&mut state, "https://a.example/", "Titled");
    assert_eq!(ui::view(&state).page_title, "Titled");
}

#[test]
fn a_new_address_is_never_labelled_with_the_previous_page() {
    let mut state = BrowserState::new();
    visit(&mut state, "https://one.example/", "One");
    let tab = state.active_tab_id().unwrap();
    let request = state.navigate(tab, "https://two.example/").unwrap();
    let loading = ui::view(&state);
    assert_eq!(loading.address_text, "https://two.example/");
    assert_eq!(loading.page_title, "two.example");
    assert_eq!(loading.tabs[0].title, "two.example");

    state.fail_navigation(tab, request.id, "offline").unwrap();
    let failed = ui::view(&state);
    assert_eq!(failed.page_title, "two.example");
    assert!(status_reads(&render(&failed, 320), 320, "two.example"));

    // Stopping returns to the page that is still shown.
    state.navigate(tab, "https://three.example/").unwrap();
    ui::dispatch(&mut state, BrowserChromeAction::Stop, 2).unwrap();
    let stopped = ui::view(&state);
    assert_eq!(stopped.address_text, "https://one.example/");
    assert_eq!(stopped.page_title, "One");
}

#[test]
fn reloading_keeps_the_title() {
    let mut state = BrowserState::new();
    visit(&mut state, "https://one.example/", "One");
    ui::dispatch(&mut state, BrowserChromeAction::Reload, 2).unwrap();
    let view = ui::view(&state);
    assert!(view.loading);
    assert_eq!(view.page_title, "One");
}

#[test]
fn load_states_have_different_marks() {
    let mut view = ui::view(&BrowserState::new());
    let mut marks = Vec::new();
    for status in ["complete", "loading", "failed"] {
        view.page_status = format!("browser.status.{status}");
        marks.push(status_mark(&view));
    }
    assert_ne!(marks[0], marks[1]);
    assert_ne!(marks[1], marks[2]);
    assert_ne!(marks[0], marks[2]);
}

#[test]
fn a_tab_loading_in_the_background_is_marked_in_the_strip() {
    let mut state = BrowserState::new();
    let first = state.active_tab_id().unwrap();
    let request = state.navigate(first, "https://slow.example/").unwrap();
    ui::dispatch(&mut state, BrowserChromeAction::NewTab, 2).unwrap();
    let marked = |state: &BrowserState, width, slot: u32| {
        let view = ui::view(state);
        assert!(!view.loading);
        let tab_width = tab_strip_layout(&view, width).tab_width;
        let area = Rect {
            x: 4 + slot * (tab_width + 3) + 1,
            y: 16,
            width: tab_width - 2,
            height: 2,
        };
        let row = mask(&render(&view, width), width, area, ACCENT);
        assert!(row.iter().all(|&set| set == row[0]));
        row[0]
    };
    for width in WIDTHS {
        assert!(marked(&state, width, 0), "{width}");
        assert!(!marked(&state, width, 1), "{width}");
    }
    state
        .complete_navigation(first, request.id, "Slow", 3)
        .unwrap();
    for width in WIDTHS {
        assert!(!marked(&state, width, 0), "{width}");
    }
}

#[test]
fn only_a_title_that_does_not_fit_ends_in_an_ellipsis() {
    for width in WIDTHS {
        let view = ui::view(&BrowserState::new());
        let tab_room = tab_strip_layout(&view, width).tab_width - 12;
        for (room, in_tab) in [(tab_room, true), (width - 26, false)] {
            // Cells are 6 pixels wide, the last without its blank column.
            let fits = ((room + 1) / 6) as usize;
            for (length, cut) in [(fits, false), (fits + 1, true), (fits + 40, true)] {
                let title: String = ('a'..='z').cycle().take(length).collect();
                let mut state = BrowserState::new();
                visit(&mut state, "https://a.example/", &title);
                let view = ui::view(&state);
                let shown = if cut {
                    format!("{}…", &title[..fits - 1])
                } else {
                    title
                };
                let context = format!("{width} {in_tab} {length}");
                if in_tab {
                    assert!(tab_reads(&view, width, 0, &shown), "{context}");
                } else {
                    let frame = render(&view, width);
                    assert!(status_reads(&frame, width, &shown), "{context}");
                }
            }
        }
    }
    assert_ne!(ascii_glyph('…'), MISSING_GLYPH);
}

#[test]
fn a_cut_japanese_title_stays_inside_its_tab() {
    let mut state = BrowserState::new();
    visit(&mut state, "https://a.example/", &"保存".repeat(30));
    let view = ui::view(&state);
    for width in WIDTHS {
        let room = tab_strip_layout(&view, width).tab_width - 12;
        let kept = (room - 5) / 8;
        let shown: String = "保存".chars().cycle().take(kept as usize).collect();
        assert!(tab_reads(&view, width, 0, &format!("{shown}…")), "{width}");
    }
}
