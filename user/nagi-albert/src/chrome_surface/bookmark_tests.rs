//! Host acceptance for saving a page from the toolbar and for the list of
//! saved pages: what is drawn, what a press does and what is stored agree.

use super::*;
use crate::bookmark_list::{
    BookmarkList, BookmarkListKey, BookmarkListLayout, BookmarkListOutcome,
};
use crate::bookmarks::BookmarkStore;
use crate::browser_state::BrowserState;
use crate::input::{chrome_action_at, opens_bookmark_list};
use crate::ui::{self, BrowserChromeAction, BrowserChromeOutcome};
use nagi_localization::{text, Locale};

const LOCALES: [Locale; 2] = [Locale::EnUs, Locale::JaJp];

fn visit(state: &mut BrowserState, url: &str, title: &str) {
    let tab = state.active_tab_id().unwrap();
    let request = state.navigate(tab, url).unwrap();
    state
        .complete_navigation(tab, request.id, title, 1)
        .unwrap();
}

/// The toolbar of a host that stores bookmark changes.
fn offered(state: &BrowserState) -> BrowserChromeView {
    let mut view = ui::view(state);
    assert!(!view.offers_bookmarks);
    view.offers_bookmarks = true;
    view
}

fn toolbar(view: &BrowserChromeView, width: u32) -> Vec<u8> {
    let mut frame = vec![0; (width * 200 * 4) as usize];
    render_chrome(&mut frame, width, 200, width as usize * 4, view).unwrap();
    frame
}

fn pixel(frame: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    let offset = ((y * width + x) * 4) as usize;
    frame[offset..offset + 3].try_into().unwrap()
}

/// Points of the toolbar row whose press gives `wanted`.
fn presses(
    view: &BrowserChromeView,
    width: u32,
    wanted: impl Fn(Option<BrowserChromeAction>) -> bool,
) -> Vec<(u32, u32)> {
    (20..48)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .filter(|&(x, y)| wanted(chrome_action_at(view, width, x, y)))
        .collect()
}

#[test]
fn the_star_saves_the_shown_page_and_takes_it_out_again() {
    for width in [200, 320, 640] {
        let mut state = BrowserState::new();
        visit(&mut state, "https://one.example/", "One");
        let outline = toolbar(&offered(&state), width);
        let add = |action| action == Some(BrowserChromeAction::AddBookmark);
        let star = presses(&offered(&state), width, add);
        assert!(!star.is_empty(), "{width}");

        let (x, y) = star[star.len() / 2];
        let action = chrome_action_at(&offered(&state), width, x, y).unwrap();
        ui::dispatch(&mut state, action, 5).unwrap();
        let saved = &state.bookmarks().entries()[0];
        assert_eq!(
            (saved.url.as_str(), saved.title.as_str()),
            ("https://one.example/", "One")
        );
        // Saved and not saved differ in shape, not only in color.
        let filled = toolbar(&offered(&state), width);
        let ink = |frame: &[u8]| {
            star.iter()
                .filter(|(x, y)| pixel(frame, width, *x, *y) != TOOLBAR_BG)
                .count()
        };
        assert!(ink(&filled) > ink(&outline) + 10);

        // The same point now removes it, and other pages stay unsaved.
        let remove = chrome_action_at(&offered(&state), width, x, y).unwrap();
        visit(&mut state, "https://two.example/", "Two");
        assert!(add(chrome_action_at(&offered(&state), width, x, y)));
        assert_eq!(
            ui::dispatch(&mut state, remove, 6),
            Ok(BrowserChromeOutcome::Changed)
        );
        assert!(state.bookmarks().entries().is_empty());
    }
}

#[test]
fn a_host_that_does_not_store_bookmarks_shows_no_star() {
    let mut state = BrowserState::new();
    visit(&mut state, "https://one.example/", "One");
    let is_star = |action: Option<BrowserChromeAction>| {
        matches!(
            action,
            Some(BrowserChromeAction::AddBookmark | BrowserChromeAction::RemoveBookmark(_))
        )
    };
    let changed = |state: &BrowserState, width| {
        let view = ui::view(state);
        assert!(presses(&view, width, is_star).is_empty(), "{width}");
        let (plain, star) = (toolbar(&view, width), toolbar(&offered(state), width));
        // Its place belongs to the address again.
        let place = presses(&offered(state), width, is_star);
        assert!(!place.is_empty() && plain != star, "{width}");
        let focus = |action| action == Some(BrowserChromeAction::FocusAddressBar);
        assert!(presses(&view, width, focus).len() > presses(&offered(state), width, focus).len());
    };
    for width in [200, 320, 640] {
        changed(&state, width);
    }
    ui::dispatch(&mut state, BrowserChromeAction::AddBookmark, 1).unwrap();
    changed(&state, 320);
}

#[test]
fn the_star_is_off_where_the_shown_address_cannot_be_saved() {
    let none = |state: &BrowserState| {
        let view = offered(state);
        assert_eq!(view.page_bookmark, PageBookmark::Unavailable);
        let is_star = |action: Option<BrowserChromeAction>| {
            matches!(
                action,
                Some(BrowserChromeAction::AddBookmark | BrowserChromeAction::RemoveBookmark(_))
            )
        };
        assert!(presses(&view, 320, is_star).is_empty());
    };
    let mut state = BrowserState::new();
    none(&state);

    // While another page loads, and after it failed, the address in the
    // toolbar is not the page a bookmark would store.
    visit(&mut state, "https://one.example/", "One");
    assert_eq!(offered(&state).page_bookmark, PageBookmark::Absent);
    let tab = state.active_tab_id().unwrap();
    let request = state.navigate(tab, "https://two.example/").unwrap();
    none(&state);
    state
        .fail_navigation(tab, request.id, "unreachable")
        .unwrap();
    none(&state);

    // A full store takes no new page but still shows and removes a saved one.
    let mut state = BrowserState::new();
    for index in 100.. {
        visit(&mut state, &format!("https://{index}.example/"), "Page");
        if offered(&state).page_bookmark == PageBookmark::Unavailable {
            break;
        }
        ui::dispatch(&mut state, BrowserChromeAction::AddBookmark, 1).unwrap();
    }
    none(&state);
    assert!(state.bookmarks().entries().len() > 100);
    visit(&mut state, "https://100.example/", "Page");
    assert!(matches!(
        offered(&state).page_bookmark,
        PageBookmark::Saved(_)
    ));
    visit(&mut state, "https://new.example/", "New");
    none(&state);
}

#[test]
fn the_buttons_never_share_a_point_and_narrow_toolbars_keep_the_address() {
    let mut state = BrowserState::new();
    visit(&mut state, "https://one.example/", "One");
    for list_offered in [false, true] {
        let mut view = offered(&state);
        assert!(!view.offers_bookmark_list);
        view.offers_bookmark_list = list_offered;
        for width in 60..=400 {
            let mut opens = 0;
            for (x, y) in (0..48).flat_map(|y| (0..width).map(move |x| (x, y))) {
                if opens_bookmark_list(&view, width, x, y) {
                    opens += 1;
                    assert_eq!(chrome_action_at(&view, width, x, y), None);
                }
            }
            assert_eq!(opens > 0, list_offered && width >= 200, "{width}");
            let focus = |action| action == Some(BrowserChromeAction::FocusAddressBar);
            let field = presses(&view, width, focus);
            if width >= 86 {
                assert!(!field.is_empty(), "{width}");
            }
            if width >= 200 {
                let right = field.iter().map(|(x, _)| *x).max().unwrap();
                assert!(right - 79 >= 70, "{width}");
            }
        }
    }
}

fn store(titles: &[&str]) -> BookmarkStore {
    let mut store = BookmarkStore::new();
    for (index, title) in titles.iter().enumerate() {
        let url = format!("https://site{index:02}.example/");
        store.add_or_update(&url, title, 1).unwrap();
    }
    store
}

fn numbered(count: usize) -> BookmarkStore {
    let titles: Vec<_> = (0..count).map(|index| format!("Page {index:02}")).collect();
    store(&titles.iter().map(String::as_str).collect::<Vec<_>>())
}

fn draw(list: &BookmarkList, store: &BookmarkStore, size: (u32, u32), locale: Locale) -> Vec<u8> {
    let (width, height) = size;
    let mut frame = vec![9; (width * height * 4) as usize];
    let stride = width as usize * 4;
    render_bookmark_list(&mut frame, width, height, stride, list, store, locale).unwrap();
    frame
}

/// The row of pixels where `text` starts, if all of it can be read.
fn find(frame: &[u8], width: u32, text: &str, color: [u8; 3]) -> Option<(u32, u32)> {
    let mut wanted = Vec::new();
    let mut left = 0;
    for character in text.chars() {
        let (bitmap, glyph_width, cell_width) = glyph_metrics(character);
        for (row, bits) in (0..).zip(bitmap) {
            for column in 0..glyph_width {
                let set = bits & (1 << (glyph_width - 1 - column)) != 0;
                wanted.push((left + column, row, set));
            }
        }
        left += cell_width;
    }
    let height = frame.len() as u32 / 4 / width;
    (0..height.saturating_sub(8))
        .flat_map(|y| (0..width.saturating_sub(left - 1)).map(move |x| (x, y)))
        .find(|(x, y)| {
            wanted
                .iter()
                .all(|(dx, dy, set)| (pixel(frame, width, x + dx, y + dy) == color) == *set)
        })
}

const SIZES: [(u32, u32); 4] = [(320, 200), (152, 84), (200, 90), (640, 480)];

#[test]
fn the_selected_page_is_in_view_with_its_address_and_opens_where_it_is_drawn() {
    let store = numbered(20);
    for (width, height) in SIZES {
        let layout = BookmarkListLayout::new(width, height).unwrap();
        let mut list = BookmarkList::new();
        for index in (0..20).rev() {
            let frame = draw(&list, &store, (width, height), Locale::EnUs);
            let context = format!("{width}x{height} {index}");
            let title = format!("Page {index:02}");
            let (x, y) = find(&frame, width, &title, ADDRESS_BG).expect(&context);
            let address = format!("https://site{index:02}");
            assert!(
                find(&frame, width, &address, PROMPT_CANCEL).is_some(),
                "{context}"
            );
            let id = list.selected(&store).unwrap().id;
            assert_eq!(
                list.press(&store, &layout, x, y),
                BookmarkListOutcome::Open(id),
                "{context}"
            );
            // The row above it, if drawn, is another page.
            if index < 19 && layout.visible_rows() > 1 {
                let newer = format!("Page {:02}", index + 1);
                let (x, y) = find(&frame, width, &newer, PROMPT_TEXT).expect(&context);
                let outcome = list.press(&store, &layout, x, y);
                assert!(matches!(outcome, BookmarkListOutcome::Open(other) if other != id));
            }
            list.handle_key(&store, BookmarkListKey::Down);
        }
        assert_eq!(
            list.press(&store, &layout, 0, 0),
            BookmarkListOutcome::Close
        );
        let title_row = layout.card.card_y + 2;
        assert_eq!(
            list.press(&store, &layout, layout.card.card_x + 9, title_row),
            BookmarkListOutcome::Ignored
        );
    }
}

#[test]
fn both_languages_show_the_title_the_keys_and_the_question() {
    for locale in LOCALES {
        let store = numbered(2);
        let mut list = BookmarkList::new();
        let read = |frame: &[u8], width, key: &str, color| {
            let message = text(locale, &format!("albert.bookmarks.{key}"));
            find(frame, width, message, color).is_some()
        };
        let frame = draw(&list, &store, (320, 200), locale);
        assert!(read(&frame, 320, "title", PROMPT_TEXT));
        for key in ["key_open", "key_remove", "key_close"] {
            assert!(read(&frame, 320, key, PROMPT_CANCEL), "{key}");
        }
        assert!(!read(&frame, 320, "empty", PROMPT_TEXT));

        list.handle_key(&store, BookmarkListKey::Delete);
        for size in SIZES {
            let frame = draw(&list, &store, size, locale);
            assert!(
                read(&frame, size.0, "confirm_remove", PROMPT_DENY),
                "{size:?}"
            );
            assert!(!read(&frame, size.0, "key_open", PROMPT_CANCEL));
        }

        let empty = draw(&BookmarkList::new(), &numbered(0), (320, 200), locale);
        assert!(read(&empty, 320, "empty", PROMPT_TEXT));
        assert!(read(&empty, 320, "key_close", PROMPT_CANCEL));
        assert!(!read(&empty, 320, "key_open", PROMPT_CANCEL));
    }
}

#[test]
fn untitled_long_and_japanese_titles_are_readable() {
    let long = "abcdefghij".repeat(12);
    let store = store(&["", "日本の検索", &long]);
    let frame = draw(&BookmarkList::new(), &store, (320, 200), Locale::JaJp);
    assert!(find(&frame, 320, "site00.example", PROMPT_TEXT).is_some());
    assert!(find(&frame, 320, "日本の検索", PROMPT_TEXT).is_some());
    let cut = format!("{}…", &long[..43]);
    assert!(find(&frame, 320, &cut, ADDRESS_BG).is_some());
}

#[test]
fn nothing_is_drawn_outside_the_card_or_on_a_surface_too_small() {
    let store = numbered(20);
    let mut list = BookmarkList::new();
    list.handle_key(&store, BookmarkListKey::Delete);
    for width in [152, 200, 320] {
        for height in 84..=200 {
            let layout = BookmarkListLayout::new(width, height).unwrap();
            let frame = draw(&list, &store, (width, height), Locale::JaJp);
            let card = layout.card;
            for (x, y) in (0..height).flat_map(|y| (0..width).map(move |x| (x, y))) {
                let inside = (card.card_x..card.card_x + card.card_width).contains(&x)
                    && (card.card_y..card.card_y + card.card_height).contains(&y);
                let scrim = pixel(&frame, width, x, y) == PROMPT_SCRIM;
                assert_eq!(scrim, !inside, "{width}x{height} at {x},{y}");
            }
        }
    }
    let mut frame = vec![0; 100 * 50 * 4];
    assert_eq!(
        render_bookmark_list(&mut frame, 100, 50, 400, &list, &store, Locale::EnUs),
        Err(ChromeRenderError::InvalidDimensions)
    );
}
