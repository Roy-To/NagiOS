//! Linux Host entry for Albert with fixed, network-free page images.
use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};

use nagi_albert::browser_state::{BrowserState, NavigationEventResult};
use nagi_albert::chrome_surface::{place_page, render_chrome, PAGE_TOP};
use nagi_albert::input::{address_key_action, chrome_action_at};
use nagi_albert::navigation::{NavigationPhase, NavigationRequest};
use nagi_albert::tabs::TabId;
use nagi_albert::ui::{self, BrowserChromeAction as Action, BrowserChromeOutcome};

use nagi_localization::{text, Locale};

#[path = "../albert_preview/panels.rs"]
mod panels;
use panels::{Panel, PanelState};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 200;
const STRIDE: usize = WIDTH as usize * 4;
const SERVO_FRAME_HEADER: &[u8] =
    b"P7\nWIDTH 64\nHEIGHT 32\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n";
const SERVO_ROW_BYTES: usize = 64 * 4;
const SERVO_FRAME_BYTES: usize = SERVO_ROW_BYTES * 32;
#[cfg(test)]
const PAGE_BYTES_START: usize = PAGE_TOP as usize * STRIDE;
#[allow(dead_code)]
#[path = "../../../nagi-init/src/font_japanese_generated.rs"]
mod font;

const FIRST_PAGE: &str = "https://example.test/en";
const SECOND_PAGE: &str = "https://example.test/ja";
const LINK_X: std::ops::Range<u32> = 12..132;
const LINK_Y: std::ops::Range<u32> = 10..30;
const MAX_SCROLL: u8 = 6;

#[derive(Default)]
struct FakeEngine {
    scroll: u8,
    wheel_remainder: i32,
}

impl FakeEngine {
    fn title(url: &str) -> &'static str {
        match url {
            FIRST_PAGE => "Albert sample",
            SECOND_PAGE => "メモ",
            _ => "Fixture",
        }
    }

    fn wheel(&mut self, delta: i16) {
        self.scroll = wheel_row(
            usize::from(self.scroll),
            usize::from(MAX_SCROLL),
            &mut self.wheel_remainder,
            delta,
        ) as u8;
    }

    fn page(&self, url: &str) -> Vec<u8> {
        let background = match url {
            FIRST_PAGE => [224, 241, 236, 255],
            SECOND_PAGE => [245, 232, 214, 255],
            _ => [230, 233, 239, 255],
        };
        let mut pixels = Vec::with_capacity((HEIGHT - PAGE_TOP) as usize * STRIDE);
        for y in 0..HEIGHT - PAGE_TOP {
            for x in 0..WIDTH {
                let color = if LINK_X.contains(&x) && LINK_Y.contains(&y) {
                    [27, 99, 118, 255]
                } else if x >= 12
                    && x < 196 - u32::from(self.scroll) * 8
                    && (48..114).contains(&y)
                    && (y + u32::from(self.scroll) * 5) % 15 < 3
                {
                    [67, 92, 105, 255]
                } else {
                    background
                };
                pixels.extend_from_slice(&color);
            }
        }
        let mut x = 20;
        for character in Self::title(url).chars() {
            let (rows, width) = glyph(character);
            for (dy, bits) in rows.iter().enumerate() {
                for dx in 0..width {
                    if bits & (1 << (width - dx - 1)) != 0 {
                        let index = (15 + dy) * STRIDE + (x + dx) * 4;
                        pixels[index..index + 4].copy_from_slice(&[248, 248, 248, 255]);
                    }
                }
            }
            x += width + 1;
        }
        pixels
    }
}

fn wheel_row(current: usize, end: usize, remainder: &mut i32, delta: i16) -> usize {
    let units = *remainder + i32::from(delta);
    let next = current
        .saturating_add_signed((-units / 120) as isize)
        .min(end);
    *remainder = units % 120;
    if (next == 0 && *remainder > 0) || (next == end && *remainder < 0) {
        *remainder = 0;
    }
    next
}

fn glyph(character: char) -> ([u16; 9], usize) {
    if character.is_ascii() {
        let table = font::APP_SMALL_ASCII_GLYPHS_7X9;
        table
            .binary_search_by_key(&(character as u8), |(code, _)| *code)
            .map_or(([0; 9], 7), |index| (table[index].1, 7))
    } else {
        let table = font::JAPANESE_GLYPHS;
        table
            .binary_search_by_key(&(character as u32), |(code, _)| *code)
            .map_or_else(|_| glyph('?'), |index| (table[index].1, 9))
    }
}

fn paint_rect(frame: &mut [u8], x: u32, y: u32, width: u32, height: u32, color: [u8; 4]) {
    for row in y..(y + height).min(HEIGHT) {
        for column in x..(x + width).min(WIDTH) {
            let offset = row as usize * STRIDE + column as usize * 4;
            frame[offset..offset + 4].copy_from_slice(&color);
        }
    }
}

fn draw_text(frame: &mut [u8], mut x: u32, y: u32, room: u32, text: &str, color: [u8; 4]) {
    let limit = (x + room).min(WIDTH);
    for character in text.chars() {
        let (rows, width) = glyph(character);
        if x + width as u32 > limit {
            break;
        }
        for (dy, bits) in rows.iter().enumerate().take((HEIGHT - y) as usize) {
            for dx in 0..width {
                if bits & (1 << (width - dx - 1)) != 0 {
                    let offset = (y as usize + dy) * STRIDE + (x as usize + dx) * 4;
                    frame[offset..offset + 4].copy_from_slice(&color);
                }
            }
        }
        x += width as u32 + 1;
    }
}

struct Preview {
    state: BrowserState,
    engines: BTreeMap<TabId, FakeEngine>,
    tick: u64,
    panel: Option<PanelState>,
    locale: Locale,
    pending: BTreeMap<TabId, NavigationRequest>,
}

impl Preview {
    fn new() -> Self {
        Self {
            state: BrowserState::new(),
            engines: BTreeMap::new(),
            tick: 0,
            panel: None,
            locale: Locale::EnUs,
            pending: BTreeMap::new(),
        }
    }

    fn url(&self) -> &str {
        self.state
            .active_tab()
            .and_then(|tab| tab.navigation().current_url())
            .unwrap_or("")
    }

    fn active_engine(&self) -> Option<&FakeEngine> {
        self.state
            .active_tab_id()
            .and_then(|tab| self.engines.get(&tab))
    }

    fn page(&self) -> Vec<u8> {
        let url = self.url();
        self.active_engine().map_or_else(
            || FakeEngine::default().page(url),
            |engine| engine.page(url),
        )
    }

    #[cfg(test)]
    fn scroll(&self) -> u8 {
        self.active_engine().map_or(0, |engine| engine.scroll)
    }

    fn dispatch(&mut self, action: Action) -> Result<(), String> {
        let previous_tab = self.state.active_tab_id();
        let closing = match &action {
            Action::CloseTab(tab) => Some(*tab),
            _ => None,
        };
        self.tick += 1;
        let outcome =
            ui::dispatch(&mut self.state, action, self.tick).map_err(|e| format!("{e:?}"))?;
        if let Some(tab) = closing.filter(|&tab| self.state.tab(tab).is_none()) {
            self.pending.remove(&tab);
            self.engines.remove(&tab);
        }
        match outcome {
            BrowserChromeOutcome::Navigate(request) => {
                self.pending.remove(&request.tab_id);
                self.finish_navigation(request, false)?;
            }
            BrowserChromeOutcome::Changed if previous_tab != self.state.active_tab_id() => {
                if let Some(engine) = previous_tab.and_then(|tab| self.engines.get_mut(&tab)) {
                    engine.wheel_remainder = 0;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn finish_navigation(
        &mut self,
        request: NavigationRequest,
        failed: bool,
    ) -> Result<(), String> {
        let result = if failed {
            self.state.fail_navigation(
                request.tab_id,
                request.id,
                "Fixture could not open the page",
            )
        } else {
            let title = FakeEngine::title(&request.url);
            let outcome =
                self.state
                    .complete_navigation(request.tab_id, request.id, title, self.tick);
            if matches!(outcome, Ok(NavigationEventResult::Applied)) {
                self.engines.remove(&request.tab_id);
            }
            outcome
        };
        result.map(|_| ()).map_err(|e| format!("{e:?}"))
    }

    fn status_label(&self) -> &'static str {
        let phase = self.state.active_tab().map(|tab| tab.navigation().phase());
        let key = match phase {
            Some(NavigationPhase::Loading) => "albert.preview.loading",
            Some(NavigationPhase::Failed { .. }) => "albert.preview.failed",
            Some(NavigationPhase::Completed) => "albert.preview.loaded",
            _ => "albert.preview.ready",
        };
        text(self.locale, key)
    }

    fn open_link(&mut self) -> Result<(), String> {
        let destination = if self.url() == FIRST_PAGE {
            SECOND_PAGE
        } else {
            FIRST_PAGE
        };
        let tab = self.state.active_tab_id().ok_or("no active tab")?;
        self.tick += 1;
        let outcome = self
            .state
            .content_navigated(tab, destination, FakeEngine::title(destination), self.tick)
            .map_err(|e| format!("{e:?}"))?;
        if outcome == NavigationEventResult::Applied {
            self.pending.remove(&tab);
            self.engines.remove(&tab);
        }
        Ok(())
    }

    fn activate_panel(&mut self, position: Option<(u32, u32)>) -> Result<(), String> {
        let Some(action) = self
            .panel
            .as_ref()
            .and_then(|panel| panel.action(&self.state, position))
        else {
            return Ok(());
        };
        self.panel = None;
        let navigates_history = matches!(action, Action::SetAddressText(_));
        self.dispatch(action)?;
        if navigates_history {
            self.dispatch(Action::SubmitAddress)?;
        }
        Ok(())
    }

    fn open_panel(&mut self, kind: Panel) {
        if let Some(engine) = self
            .state
            .active_tab_id()
            .and_then(|tab| self.engines.get_mut(&tab))
        {
            engine.wheel_remainder = 0;
        }
        self.panel = Some(PanelState::new(kind));
    }

    fn toggle_panel(&mut self, kind: Panel) {
        if self.panel.as_ref().is_some_and(|panel| panel.kind == kind) {
            self.panel = None;
        } else {
            self.open_panel(kind);
        }
    }

    fn click(&mut self, x: u32, y: u32) -> Result<(), String> {
        if let Some(kind) = panels::panel_at(x, y) {
            self.toggle_panel(kind);
            return Ok(());
        }
        if self.panel.is_some() {
            return self.activate_panel(Some((x, y)));
        }
        if let Some(action) = chrome_action_at(&ui::view(&self.state), WIDTH, x, y) {
            return self.dispatch(action);
        }
        if LINK_X.contains(&x) && y.checked_sub(PAGE_TOP).is_some_and(|y| LINK_Y.contains(&y)) {
            return self.open_link();
        }
        Ok(())
    }

    fn key(&mut self, code: u16, control: bool, shifted: bool) -> Result<(), String> {
        let panel = match (control, shifted, code) {
            (true, false, 35) => Some(Panel::History),
            (true, false, 48) => Some(Panel::Bookmarks),
            (true, true, 15) => Some(Panel::Tabs),
            _ => None,
        };
        if let Some(kind) = panel {
            self.toggle_panel(kind);
            return Ok(());
        }
        if let Some(panel) = &mut self.panel {
            match code {
                1 => self.panel = None,
                28 | 96 if !control && !shifted => return self.activate_panel(None),
                103 => panel.move_by(&self.state, -1),
                108 => panel.move_by(&self.state, 1),
                _ => {}
            }
            return Ok(());
        }
        let action = match (control, code) {
            (true, 20) => Some(Action::NewTab),
            (true, 38) => Some(Action::FocusAddressBar),
            (true, 105) => self
                .state
                .active_tab_id()
                .filter(|&tab| self.state.can_go_back(tab))
                .map(|_| Action::Back),
            (true, 15) => {
                let view = ui::view(&self.state);
                view.tabs
                    .iter()
                    .position(|tab| tab.active)
                    .map(|index| Action::SelectTab(view.tabs[(index + 1) % view.tabs.len()].id))
            }
            _ if self.state.address_bar().is_focused() => {
                address_key_action(code, control, shifted)
            }
            (false, 28 | 96) if !shifted => return self.open_link(),
            _ => None,
        };
        action.map_or(Ok(()), |action| self.dispatch(action))
    }

    fn wheel(&mut self, delta: i16) {
        if let Some(panel) = &mut self.panel {
            panel.wheel(&self.state, delta);
        } else if let Some(tab) = self.state.active_tab_id() {
            self.engines.entry(tab).or_default().wheel(delta);
        }
    }

    fn frame(&self) -> Result<Vec<u8>, String> {
        self.frame_with_page(&self.page())
    }

    fn frame_with_page(&self, page: &[u8]) -> Result<Vec<u8>, String> {
        let mut frame = vec![0; HEIGHT as usize * STRIDE];
        place_page(&mut frame, WIDTH, HEIGHT, STRIDE, page, HEIGHT - PAGE_TOP)
            .and_then(|_| render_chrome(&mut frame, WIDTH, HEIGHT, STRIDE, &ui::view(&self.state)))
            .map_err(|e| format!("{e:?}"))?;
        if let Some(panel) = &self.panel {
            panel.draw(&mut frame, &self.state, self.locale);
        }
        panels::draw_nav(
            &mut frame,
            self.panel.as_ref().map(|panel| panel.kind),
            self.locale,
        );
        draw_text(
            &mut frame,
            8,
            187,
            WIDTH - 16,
            self.status_label(),
            [25, 79, 91, 255],
        );
        Ok(frame)
    }

    fn command(&mut self, line: &str) -> Result<(), String> {
        if let Some(address) = line.strip_prefix("address ") {
            self.dispatch(Action::SetAddressText(address.to_owned()))?;
            return self.dispatch(Action::SubmitAddress);
        }
        if let Some(address) = line.strip_prefix("request ") {
            let tab = self.state.active_tab_id().ok_or("no active tab")?;
            let request = self
                .state
                .navigate(tab, address)
                .map_err(|e| format!("{e:?}"))?;
            self.pending.insert(tab, request);
            return Ok(());
        }
        match line.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["language", language] => {
                self.locale = Locale::parse(language).ok_or("unsupported fixture locale")?;
                Ok(())
            }
            ["finish", result @ ("ok" | "failed")] => {
                let tab = self.state.active_tab_id().ok_or("no active tab")?;
                let request = self.pending.remove(&tab).ok_or("no pending fixture request")?;
                self.tick += 1;
                self.finish_navigation(request, *result == "failed")
            }
            ["bookmark"] => self.dispatch(Action::AddBookmark),
            ["panel", name] => {
                self.open_panel(Panel::parse(name).ok_or("unknown panel")?);
                Ok(())
            }
            ["click", x, y] => self.click(
                x.parse().map_err(|_| "invalid x")?,
                y.parse().map_err(|_| "invalid y")?,
            ),
            ["wheel", delta] => {
                self.wheel(delta.parse().map_err(|_| "invalid wheel delta")?);
                Ok(())
            }
            ["key", code] => self.key(code.parse().map_err(|_| "invalid key code")?, false, false),
            ["key", "shift", code] => {
                self.key(code.parse().map_err(|_| "invalid key code")?, false, true)
            }
            ["key", "ctrl", code] => {
                self.key(code.parse().map_err(|_| "invalid key code")?, true, false)
            }
            ["key", "ctrl", "shift", code] => {
                self.key(code.parse().map_err(|_| "invalid key code")?, true, true)
            }
            _ => Err("expected address, request, finish, language, bookmark, panel, click, wheel, or key".to_owned()),
        }
    }
}

fn servo_fixture_page(frame: impl Read) -> io::Result<Vec<u8>> {
    let expected = SERVO_FRAME_HEADER.len() + SERVO_FRAME_BYTES;
    let mut bytes = Vec::with_capacity(expected + 1);
    frame.take((expected + 1) as u64).read_to_end(&mut bytes)?;
    let pixels = bytes
        .strip_prefix(SERVO_FRAME_HEADER)
        .filter(|pixels| pixels.len() == SERVO_FRAME_BYTES)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid Servo fixture PAM"))?;

    let mut page = [255; 4].repeat((HEIGHT - PAGE_TOP) as usize * WIDTH as usize);
    for (source, row) in pixels
        .chunks_exact(SERVO_ROW_BYTES)
        .zip(page.chunks_exact_mut(STRIDE))
    {
        row[..SERVO_ROW_BYTES].copy_from_slice(source);
    }
    Ok(page)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut preview = Preview::new();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let frame = match args.as_slice() {
        [] => {
            for line in io::stdin().lock().lines() {
                let line = line?;
                if !line.trim().is_empty() {
                    preview.command(&line).map_err(io::Error::other)?;
                }
            }
            preview.frame().map_err(io::Error::other)?
        }
        [flag, path] if flag == "--servo-frame" => {
            let page = servo_fixture_page(std::fs::File::open(path)?)?;
            preview.frame_with_page(&page).map_err(io::Error::other)?
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected --servo-frame PATH or input on stdin",
            )
            .into());
        }
    };
    let mut output = io::stdout().lock();
    write!(output, "P6\n{WIDTH} {HEIGHT}\n255\n")?;
    for pixel in frame.chunks_exact(4) {
        output.write_all(&pixel[..3])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servo_fixture_rows_are_placed_under_chrome_without_scaling() {
        let mut pam = SERVO_FRAME_HEADER.to_vec();
        pam.extend([17, 35, 51, 255].repeat(SERVO_FRAME_BYTES / 4));
        pam[SERVO_FRAME_HEADER.len() + SERVO_ROW_BYTES..][..4].copy_from_slice(&[51, 35, 17, 255]);
        let page = servo_fixture_page(pam.as_slice()).unwrap();
        let frame = Preview::new().frame_with_page(&page).unwrap();
        assert_eq!(&frame[PAGE_BYTES_START..][..4], &[17, 35, 51, 255]);
        assert_eq!(&frame[PAGE_BYTES_START + STRIDE..][..4], &[51, 35, 17, 255]);
        assert_eq!(&frame[PAGE_BYTES_START + SERVO_ROW_BYTES..][..4], &[255; 4]);
        assert_ne!(&frame[..4], &[17, 35, 51, 255]);

        assert!(servo_fixture_page(&pam[..pam.len() - 1]).is_err());
        pam.push(0);
        assert!(servo_fixture_page(pam.as_slice()).is_err());
        pam.pop();
        pam[1] = b'6';
        assert!(servo_fixture_page(pam.as_slice()).is_err());
    }

    #[test]
    fn preview_footer_labels_are_available_in_the_shared_catalog() {
        use nagi_localization::{text, Locale};

        for (locale, names) in [
            (Locale::EnUs, ["History", "Bookmarks", "Tabs", "Ready"]),
            (
                Locale::JaJp,
                ["りれき", "お気に入り", "ページ一覧", "待機中"],
            ),
        ] {
            let keys = [
                "albert.preview.history",
                "albert.bookmarks.title",
                "albert.preview.tabs",
                "albert.preview.ready",
            ];
            for (key, name) in keys.into_iter().zip(names) {
                assert_eq!(text(locale, key), name);
            }
        }
    }

    #[test]
    fn japanese_status_reports_loading_and_failure_without_replacing_the_page() {
        for character in "読み込み中開けません表示済待機りれきお気に入ページ一覧".chars()
        {
            assert_eq!(glyph(character).1, 9, "missing fixture glyph {character}");
        }
        let mut preview = Preview::new();
        preview.command("language ja-JP").unwrap();
        preview.command("address https://example.test/en").unwrap();
        preview.command("request https://example.test/ja").unwrap();
        assert_eq!(preview.status_label(), "読み込み中");
        assert_eq!(preview.url(), FIRST_PAGE);
        let loading = preview.frame().unwrap();
        preview.command("finish failed").unwrap();
        assert_eq!(preview.status_label(), "開けません");
        assert_eq!(preview.url(), FIRST_PAGE);
        let failed = preview.frame().unwrap();
        assert_ne!(&loading[185 * STRIDE..], &failed[185 * STRIDE..]);
        preview.command("request https://example.test/ja").unwrap();
        preview.command("finish ok").unwrap();
        assert_eq!(preview.status_label(), "表示済み");
        assert_eq!(preview.url(), SECOND_PAGE);
    }

    #[test]
    fn locale_switch_repaints_loading_status_without_restarting_navigation() {
        let mut preview = Preview::new();
        preview.command("address https://example.test/en").unwrap();
        preview.command("wheel -360").unwrap();
        preview.command("request https://example.test/ja").unwrap();
        let active = preview.state.active_tab_id().unwrap();
        let request_id = preview.pending[&active].id;
        let original_page = preview.page();
        let english = preview.frame().unwrap();

        preview.command("language ja-JP").unwrap();
        let localized = preview.frame().unwrap();
        assert_ne!(&english[187 * STRIDE..], &localized[187 * STRIDE..]);
        assert_eq!(preview.status_label(), "読み込み中");
        assert_eq!(preview.state.active_tab_id(), Some(active));
        assert_eq!(preview.pending[&active].id, request_id);
        assert_eq!(preview.page(), original_page);
        assert_eq!(preview.scroll(), 3);

        preview.command("finish ok").unwrap();
        assert_eq!(preview.status_label(), "表示済み");
        assert_eq!(preview.url(), SECOND_PAGE);
        assert_eq!(preview.scroll(), 0);
        assert!(preview.pending.is_empty());
    }

    #[test]
    fn locale_switch_preserves_the_keyboard_selected_history_row() {
        let mut preview = Preview::new();
        preview.command("address https://example.test/en").unwrap();
        preview.command("address https://example.test/ja").unwrap();
        preview.command("key ctrl 35").unwrap();
        preview.command("key 108").unwrap();
        let english = preview.frame().unwrap();

        preview.command("language ja-JP").unwrap();
        let localized = preview.frame().unwrap();
        let heading = 69 * STRIDE..78 * STRIDE;
        let rows = 84 * STRIDE..168 * STRIDE;
        assert_ne!(&english[heading.clone()], &localized[heading]);
        assert_eq!(&english[rows.clone()], &localized[rows]);
        assert_eq!(preview.url(), SECOND_PAGE);

        preview.command("key 28").unwrap();
        assert!(preview.panel.is_none());
        assert_eq!(preview.url(), FIRST_PAGE);
    }

    #[test]
    fn tabs_keep_independent_scroll_until_their_page_changes() {
        let mut preview = Preview::new();
        preview.command("address https://example.test/en").unwrap();
        let first = preview.state.active_tab_id().unwrap();
        preview.command("wheel -360").unwrap();
        assert_eq!(preview.scroll(), 3);

        preview.dispatch(Action::NewTab).unwrap();
        let second = preview.state.active_tab_id().unwrap();
        preview.command("address https://example.test/ja").unwrap();
        assert_eq!(preview.scroll(), 0);
        preview.command("wheel -240").unwrap();

        preview.dispatch(Action::SelectTab(first)).unwrap();
        assert_eq!(preview.scroll(), 3);
        preview.command("request https://example.test/ja").unwrap();
        preview.open_link().unwrap();
        preview.command("finish failed").unwrap();
        assert_eq!(preview.scroll(), 3);
        preview.command("request https://example.test/ja").unwrap();
        preview.command("finish ok").unwrap();
        assert_eq!(preview.scroll(), 0);

        preview.dispatch(Action::SelectTab(second)).unwrap();
        assert_eq!(preview.scroll(), 2);
        preview.dispatch(Action::CloseTab(second)).unwrap();
        assert_eq!(preview.scroll(), 0);
        assert!(!preview.engines.contains_key(&second));
    }

    #[test]
    fn closing_a_loading_tab_retires_only_that_tabs_request_and_scroll() {
        let mut preview = Preview::new();
        preview.command("address https://example.test/en").unwrap();
        preview.command("request https://example.test/ja").unwrap();
        let first = preview.state.active_tab_id().unwrap();
        preview.command("key ctrl 20").unwrap();
        let closing = preview.state.active_tab_id().unwrap();
        assert_ne!(closing, first);
        preview.command("address https://example.test/ja").unwrap();
        preview.command("wheel -120").unwrap();
        preview.command("request https://example.test/en").unwrap();
        assert_eq!(preview.scroll(), 1);
        assert!(preview.pending.contains_key(&closing));

        preview.dispatch(Action::CloseTab(closing)).unwrap();
        assert_eq!(preview.state.active_tab_id(), Some(first));
        assert!(!preview.pending.contains_key(&closing));
        assert!(!preview.engines.contains_key(&closing));
        assert!(preview.pending.contains_key(&first));
        assert_eq!(preview.url(), FIRST_PAGE);

        preview.command("finish ok").unwrap();
        assert_eq!(preview.url(), SECOND_PAGE);
        assert!(preview.pending.is_empty());
    }

    #[test]
    fn wheel_keeps_half_notches_inside_a_page_or_list_and_reverses_at_the_edges() {
        let mut preview = Preview::new();
        preview.command("address https://example.test/en").unwrap();
        preview.command("wheel 60").unwrap();
        preview.command("wheel -120").unwrap();
        assert_eq!(preview.scroll(), 1);
        preview.command("wheel -1200").unwrap();
        preview.command("wheel -60").unwrap();
        preview.command("wheel 120").unwrap();
        assert_eq!(preview.scroll(), MAX_SCROLL - 1);

        preview.command("address https://example.test/ja").unwrap();
        preview.command("panel history").unwrap();
        preview.command("wheel -60").unwrap();
        preview.command("wheel -60").unwrap();
        preview.key(28, false, false).unwrap();
        assert_eq!(preview.url(), FIRST_PAGE);
    }

    #[test]
    fn wheel_remainder_does_not_cross_between_page_and_list() {
        for open in ["click 12 171", "key ctrl 35", "panel history"] {
            let mut preview = Preview::new();
            preview.command("address https://example.test/en").unwrap();
            preview.command("address https://example.test/ja").unwrap();
            preview.command("wheel -60").unwrap();
            preview.command(open).unwrap();
            assert!(preview.panel.is_some());
            preview.command("wheel -60").unwrap();
            preview.command("key 1").unwrap();
            assert!(preview.panel.is_none());

            preview.command("wheel -60").unwrap();
            assert_eq!(
                preview.scroll(),
                0,
                "page inherited a partial notch after {open}"
            );
            preview.command("wheel -60").unwrap();
            assert_eq!(preview.scroll(), 1, "a fresh full notch must still scroll");
        }
    }

    #[test]
    fn pointer_hits_only_the_painted_button_in_the_preview_footer() {
        let mut preview = Preview::new();
        let y = panels::NAV_Y + 3;
        for x in [7, 88, 91, 172, 175, 256, 259, 260] {
            preview.click(x, y).unwrap();
            assert!(
                preview.panel.is_none(),
                "inactive footer pixel {x} opened a panel"
            );
        }
        for (edge, kind) in [
            (87, Panel::History),
            (92, Panel::Bookmarks),
            (255, Panel::Tabs),
        ] {
            preview.click(edge, y).unwrap();
            assert_eq!(preview.panel.as_ref().map(|panel| panel.kind), Some(kind));
            preview.key(1, false, false).unwrap();
        }
    }

    #[test]
    fn pointer_can_close_each_footer_list_without_activating_a_row() {
        let mut preview = Preview::new();
        preview.command("address https://example.test/en").unwrap();
        preview.command("bookmark").unwrap();
        let page = preview.frame().unwrap();
        let y = panels::NAV_Y + 3;
        for (x, kind) in [
            (12, Panel::History),
            (94, Panel::Bookmarks),
            (180, Panel::Tabs),
        ] {
            preview.click(x, y).unwrap();
            assert_eq!(preview.panel.as_ref().map(|panel| panel.kind), Some(kind));
            preview.click(x, y).unwrap();
            assert!(preview.panel.is_none(), "{kind:?} stayed open");
            assert_eq!(preview.url(), FIRST_PAGE);
            assert_eq!(preview.frame().unwrap(), page);
        }
    }

    #[test]
    fn modified_enter_does_not_activate_an_albert_list_row() {
        let mut preview = Preview::new();
        preview.command("address https://example.test/en").unwrap();
        preview.command("bookmark").unwrap();
        preview.command("address https://example.test/ja").unwrap();
        for modified_enter in ["key ctrl 28", "key shift 28", "key ctrl shift 28"] {
            preview.command("key ctrl 48").unwrap();
            preview.command(modified_enter).unwrap();
            assert_eq!(
                preview.panel.as_ref().map(|panel| panel.kind),
                Some(Panel::Bookmarks)
            );
            assert_eq!(preview.url(), SECOND_PAGE);
            preview.key(96, false, false).unwrap();
            assert_eq!(preview.url(), FIRST_PAGE);
            assert!(preview.panel.is_none());
            preview.command("address https://example.test/ja").unwrap();
        }
    }

    #[test]
    fn modified_enter_does_not_follow_the_preview_page_link() {
        let mut preview = Preview::new();
        preview.command("address https://example.test/en").unwrap();
        let page = preview.frame().unwrap();
        for command in [
            "key shift 28",
            "key shift 96",
            "key ctrl 28",
            "key ctrl shift 96",
        ] {
            preview.command(command).unwrap();
            assert_eq!(preview.url(), FIRST_PAGE, "{command}");
            assert_eq!(preview.frame().unwrap(), page);
        }
        preview.command("key 96").unwrap();
        assert_eq!(preview.url(), SECOND_PAGE);
    }

    #[test]
    fn keyboard_shortcuts_toggle_the_same_lists_as_footer_buttons() {
        let mut preview = Preview::new();
        preview.command("address https://example.test/en").unwrap();
        preview.command("bookmark").unwrap();
        let page = preview.frame().unwrap();
        for (shortcut, kind, button) in [
            ("key ctrl 35", Panel::History, "click 12 171"),
            ("key ctrl 48", Panel::Bookmarks, "click 94 171"),
            ("key ctrl shift 15", Panel::Tabs, "click 180 171"),
        ] {
            preview.command(shortcut).unwrap();
            assert_eq!(preview.panel.as_ref().map(|panel| panel.kind), Some(kind));
            preview.command(shortcut).unwrap();
            assert!(preview.panel.is_none());
            preview.command(button).unwrap();
            preview.command(shortcut).unwrap();
            assert!(preview.panel.is_none());
            assert_eq!(preview.frame().unwrap(), page);
        }
    }

    #[test]
    fn history_bookmarks_and_tabs_open_the_drawn_rows() {
        let mut preview = Preview::new();
        preview.command("address https://example.test/en").unwrap();
        preview.command("bookmark").unwrap();
        preview.command("address https://example.test/ja").unwrap();
        let page = preview.frame().unwrap();
        preview.click(24, 177).unwrap();
        assert_ne!(preview.frame().unwrap(), page);
        preview.key(108, false, false).unwrap();
        preview.key(28, false, false).unwrap();
        assert_eq!(preview.url(), FIRST_PAGE);

        preview.command("address https://example.test/ja").unwrap();
        preview.click(108, 177).unwrap();
        preview.click(42, 93).unwrap();
        assert_eq!(preview.url(), FIRST_PAGE);

        preview.key(20, true, false).unwrap();
        preview.key(15, true, true).unwrap();
        preview.click(42, 93).unwrap();
        assert_eq!(preview.url(), FIRST_PAGE);
    }

    #[test]
    fn clicking_the_first_visible_history_row_uses_the_scrolled_offset() {
        let mut preview = Preview::new();
        for page in 1..=8 {
            preview
                .command(&format!("address https://example.test/{page}"))
                .unwrap();
        }
        preview.command("click 24 177").unwrap();
        preview.command("wheel -720").unwrap();

        let frame = preview.frame().unwrap();
        let selected_row_pixel = 150 * STRIDE + 295 * 4;
        assert_eq!(
            &frame[selected_row_pixel..selected_row_pixel + 4],
            &[192, 223, 220, 255]
        );
        preview.command("click 42 93").unwrap();
        assert_eq!(preview.url(), "https://example.test/6");
        assert!(preview.panel.is_none());
    }

    #[test]
    fn pointer_link_wheel_back_and_tab_use_the_existing_chrome() {
        let mut preview = Preview::new();
        let blank = preview.frame().unwrap();
        preview.click(90, 30).unwrap();
        assert!(preview.state.address_bar().is_focused());
        preview.click(20, PAGE_TOP + 16).unwrap();
        assert_eq!(preview.url(), FIRST_PAGE);
        let page = preview.frame().unwrap();
        assert_ne!(page, blank);
        preview.wheel(-120);
        assert_eq!(preview.scroll(), 1);
        let scrolled = preview.frame().unwrap();
        assert_eq!(&scrolled[..PAGE_BYTES_START], &page[..PAGE_BYTES_START]);
        assert_ne!(&scrolled[PAGE_BYTES_START..], &page[PAGE_BYTES_START..]);

        preview.click(20, PAGE_TOP + 16).unwrap();
        assert_eq!(preview.url(), SECOND_PAGE);
        preview.click(12, 30).unwrap();
        assert_eq!(preview.url(), FIRST_PAGE);

        preview.click(WIDTH - 2, 10).unwrap();
        assert_eq!(preview.state.tabs().len(), 2);
        assert_ne!(preview.url(), FIRST_PAGE);
        preview.click(8, 10).unwrap();
        assert_eq!(preview.url(), FIRST_PAGE);
    }

    #[test]
    fn english_and_japanese_fixtures_render_page_text_below_the_chrome() {
        let mut preview = Preview::new();
        let mut title_frames = Vec::new();
        for (url, title) in [(FIRST_PAGE, "Albert sample"), (SECOND_PAGE, "メモ")] {
            preview.command(&format!("address {url}")).unwrap();
            assert_eq!(ui::view(&preview.state).page_title, title);
            let frame = preview.frame().unwrap();
            let label_start = PAGE_BYTES_START + 15 * STRIDE;
            let label_end = label_start + 9 * STRIDE;
            assert!(frame[label_start..label_end]
                .chunks_exact(4)
                .any(|pixel| pixel == [248, 248, 248, 255]));
            title_frames.push(frame[..PAGE_BYTES_START].to_vec());
        }
        assert_ne!(title_frames[0], title_frames[1]);
    }

    #[test]
    fn keyboard_address_navigation_and_page_activation_render_a_frame() {
        let mut preview = Preview::new();
        preview.key(38, true, false).unwrap();
        // US evdev codes for example.test/en.
        for code in [18, 45, 30, 50, 25, 38, 18, 52, 20, 18, 31, 20, 53, 18, 49] {
            preview.key(code, false, false).unwrap();
        }
        preview.key(28, false, false).unwrap();
        assert_eq!(preview.url(), FIRST_PAGE);
        preview.key(28, false, false).unwrap();
        assert_eq!(preview.url(), SECOND_PAGE);
        preview.key(105, true, false).unwrap();
        assert_eq!(preview.url(), FIRST_PAGE);
        preview.key(20, true, false).unwrap();
        assert_eq!(preview.state.tabs().len(), 2);
        preview.key(15, true, false).unwrap();
        assert_eq!(preview.url(), FIRST_PAGE);
        let long = format!("address https://example.test/{}", "x".repeat(230));
        preview.command(&long).unwrap();
        let frame = preview.frame().unwrap();
        assert_eq!(frame.len(), (WIDTH * HEIGHT * 4) as usize);
        let nav_start = panels::NAV_Y as usize * STRIDE;
        assert_eq!(
            &frame[PAGE_BYTES_START..nav_start],
            &preview.page()[..nav_start - PAGE_BYTES_START]
        );
    }
}
