//! Host acceptance for the tab strip and the status line: the label names the
//! page the address belongs to, and load states differ by more than color.

use super::*;
use crate::browser_state::BrowserState;
use crate::input::{chrome_action_at, CHROME_HEIGHT};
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
    let room = title_room(tab_width);
    reads(&render(view, width), width, x, 7, room, text)
}

/// Room for the title of the active tab, left of its close button.
fn title_room(tab_width: u32) -> u32 {
    if tab_width >= 56 {
        tab_width - 22
    } else {
        tab_width - 12
    }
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
            assert!(tab_reads(&view, 640, 0, label));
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
fn the_active_tab_closes_where_its_button_is_drawn() {
    for width in [1024, 640, 320, 240, 200, 160, 110] {
        for (tabs, active) in [(1, 0), (2, 0), (3, 1), (5, 4), (5, 2)] {
            let mut state = BrowserState::new();
            for _ in 1..tabs {
                ui::dispatch(&mut state, BrowserChromeAction::NewTab, 1).unwrap();
            }
            let selected = state.tabs()[active].id();
            state.select_tab(selected).unwrap();
            let view = ui::view(&state);
            let context = format!("{width} {tabs} {active}");
            let layout = tab_strip_layout(&view, width);
            let slot = (active - layout.visible_start) as u32;
            let right = 4 + slot * (layout.tab_width + 3) + layout.tab_width;

            let close = BrowserChromeAction::CloseTab(selected);
            let columns: Vec<u32> = (0..width)
                .filter(|&x| chrome_action_at(&view, width, x, 10) == Some(close.clone()))
                .collect();
            if layout.tab_width < 56 {
                assert!(columns.is_empty(), "{context}");
                continue;
            }
            assert_eq!(
                columns,
                (right - 14..right).collect::<Vec<_>>(),
                "{context}"
            );
            // A press left of the button still selects the tab.
            let select = Some(BrowserChromeAction::SelectTab(selected));
            assert_eq!(chrome_action_at(&view, width, right - 15, 10), select);

            let frame = render(&view, width);
            let button = Rect {
                x: right - 14,
                y: 5,
                width: 14,
                height: 11,
            };
            // Only the drawn button closes: not the strip above or below it, nor
            // any point of a tab that is not selected.
            for y in 0..CHROME_HEIGHT {
                for x in 0..width {
                    let closes = matches!(
                        chrome_action_at(&view, width, x, y),
                        Some(BrowserChromeAction::CloseTab(_))
                    );
                    let on_button = (right - 14..right).contains(&x) && (3..17).contains(&y);
                    assert_eq!(closes, on_button, "{context} {x},{y}");
                }
            }
            for y in [0, 2, 17, 19] {
                assert_eq!(chrome_action_at(&view, width, right - 7, y), select);
            }
            let mark = mask(&frame, width, button, ICON);
            assert_eq!(mark.iter().filter(|&&set| set).count(), 13, "{context}");

            ui::dispatch(&mut state, close, 2).unwrap();
            assert!(state.tab(selected).is_none(), "{context}");
            // Closing the last tab leaves a new one.
            assert_eq!(state.tabs().len(), (tabs - 1).max(1), "{context}");
            let after = ui::view(&state);
            assert!(after.tabs.iter().any(|tab| tab.active), "{context}");
        }
    }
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
        let tab_room = title_room(tab_strip_layout(&view, width).tab_width);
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
        let room = title_room(tab_strip_layout(&view, width).tab_width);
        // Five pixels for the mark, ten for each character.
        let kept = (room - 5) / 10;
        let shown: String = "保存".chars().cycle().take(kept as usize).collect();
        assert!(tab_reads(&view, width, 0, &format!("{shown}…")), "{width}");
    }
}
