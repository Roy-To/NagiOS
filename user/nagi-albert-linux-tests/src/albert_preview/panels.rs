use nagi_albert::browser_state::BrowserState;
use nagi_albert::ui::{self, BrowserChromeAction as Action};

use super::{draw_text, paint_rect, HEIGHT, WIDTH};

pub(super) const NAV_Y: u32 = 168;
const NAV_WIDTH: u32 = 84;
const ROW_Y: u32 = 84;
const ROW_HEIGHT: u32 = 16;
const VISIBLE_ROWS: usize = ((NAV_Y - ROW_Y) / ROW_HEIGHT) as usize;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Panel {
    History,
    Bookmarks,
    Tabs,
}

impl Panel {
    pub(super) fn parse(name: &str) -> Option<Self> {
        match name {
            "history" => Some(Self::History),
            "bookmarks" => Some(Self::Bookmarks),
            "tabs" => Some(Self::Tabs),
            _ => None,
        }
    }

    fn label(self, japanese: bool) -> &'static str {
        match (self, japanese) {
            (Self::History, false) => "History",
            (Self::Bookmarks, false) => "Bookmarks",
            (Self::Tabs, false) => "Tabs",
            (Self::History, true) => "りれき",
            (Self::Bookmarks, true) => "お気に入り",
            (Self::Tabs, true) => "ページ一覧",
        }
    }

    fn rows(self, state: &BrowserState) -> Vec<(String, Action)> {
        match self {
            Self::History => state
                .history()
                .iter()
                .rev()
                .map(|entry| {
                    (
                        entry.title.clone(),
                        Action::SetAddressText(entry.url.clone()),
                    )
                })
                .collect(),
            Self::Bookmarks => state
                .bookmarks()
                .entries()
                .iter()
                .rev()
                .map(|entry| (entry.title.clone(), Action::OpenBookmark(entry.id)))
                .collect(),
            Self::Tabs => ui::view(state)
                .tabs
                .into_iter()
                .map(|tab| (tab.title, Action::SelectTab(tab.id)))
                .collect(),
        }
    }
}

pub(super) fn panel_at(x: u32, y: u32) -> Option<Panel> {
    if !(NAV_Y..NAV_Y + ROW_HEIGHT).contains(&y) || x < 8 {
        return None;
    }
    [Panel::History, Panel::Bookmarks, Panel::Tabs]
        .get(((x - 8) / NAV_WIDTH) as usize)
        .copied()
}

pub(super) struct PanelState {
    pub(super) kind: Panel,
    selected: usize,
}

impl PanelState {
    pub(super) fn new(kind: Panel) -> Self {
        Self { kind, selected: 0 }
    }

    fn first_visible(&self) -> usize {
        (self.selected + 1).saturating_sub(VISIBLE_ROWS)
    }

    pub(super) fn move_by(&mut self, state: &BrowserState, rows: isize) {
        let count = match self.kind {
            Panel::History => state.history().len(),
            Panel::Bookmarks => state.bookmarks().entries().len(),
            Panel::Tabs => state.tabs().len(),
        };
        self.selected = self
            .selected
            .saturating_add_signed(rows)
            .min(count.saturating_sub(1));
    }

    pub(super) fn action(
        &self,
        state: &BrowserState,
        position: Option<(u32, u32)>,
    ) -> Option<Action> {
        let index = if let Some((x, y)) = position {
            if !(8..WIDTH - 8).contains(&x)
                || !(ROW_Y..ROW_Y + VISIBLE_ROWS as u32 * ROW_HEIGHT).contains(&y)
            {
                return None;
            }
            self.first_visible() + ((y - ROW_Y) / ROW_HEIGHT) as usize
        } else {
            self.selected
        };
        self.kind
            .rows(state)
            .into_iter()
            .nth(index)
            .map(|(_, action)| action)
    }

    pub(super) fn draw(&self, pixels: &mut [u8], state: &BrowserState, japanese: bool) {
        paint_rect(
            pixels,
            0,
            super::PAGE_TOP,
            WIDTH,
            NAV_Y - super::PAGE_TOP,
            [232, 239, 240, 255],
        );
        draw_text(
            pixels,
            12,
            69,
            WIDTH - 24,
            self.kind.label(japanese),
            [25, 52, 60, 255],
        );
        let rows = self.kind.rows(state);
        if rows.is_empty() {
            let empty = if japanese { "なし" } else { "No entries" };
            draw_text(pixels, 12, ROW_Y + 3, WIDTH - 24, empty, [25, 52, 60, 255]);
        }
        for (index, (title, _)) in rows
            .iter()
            .enumerate()
            .skip(self.first_visible())
            .take(VISIBLE_ROWS)
        {
            let y = ROW_Y + (index - self.first_visible()) as u32 * ROW_HEIGHT;
            if index == self.selected {
                paint_rect(pixels, 8, y, WIDTH - 16, ROW_HEIGHT, [192, 223, 220, 255]);
            }
            draw_text(pixels, 12, y + 3, WIDTH - 24, title, [25, 52, 60, 255]);
        }
    }
}

pub(super) fn draw_nav(pixels: &mut [u8], active: Option<Panel>, japanese: bool) {
    paint_rect(
        pixels,
        0,
        NAV_Y,
        WIDTH,
        HEIGHT - NAV_Y,
        [232, 239, 240, 255],
    );
    for (index, panel) in [Panel::History, Panel::Bookmarks, Panel::Tabs]
        .into_iter()
        .enumerate()
    {
        let x = 8 + index as u32 * NAV_WIDTH;
        let background = if active == Some(panel) {
            [25, 79, 91, 255]
        } else {
            [44, 95, 103, 255]
        };
        paint_rect(pixels, x, NAV_Y, NAV_WIDTH - 4, ROW_HEIGHT, background);
        draw_text(
            pixels,
            x + 4,
            NAV_Y + 3,
            NAV_WIDTH - 12,
            panel.label(japanese),
            [255; 4],
        );
    }
}
