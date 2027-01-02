//! Files view state driven by the exclusively assigned PID 1 connection.

use std::{io, os::unix::net::UnixStream};

use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind, VerticalWheel};
use nagi_ui::{ColorRole, TypeRole};

use crate::key_input::{
    BrokeredFilesKeyAction, FilesKeyAction, FilesKeys, DOWN, ENTER, ESC, F3, KEYPAD_ENTER, UP,
};
use crate::localization::Locale;
use crate::owner_channel::{exchange, parse_id, Reference, Reply, Request};
use crate::{
    EntryKind, FileEntry, FileName, FilesApp, FilesCanvas, FilesCanvasRect, ListingPage, Location,
    ResourceId, TrashEntry, ViewLoadState,
};

use super::InputDisposition;

// The three-pane canvas needs the breadcrumb, pane title and one resource row.
const MIN_PANE_HEIGHT_WITH_FOCUSED_ROW: i32 = 67;
const OVERLAY_CAPTION_HEIGHT: i32 = 16;
const OVERLAY_LINE_HEIGHT: i32 = 12;
const MAX_TRASH_VISIBLE_LINES: usize = 7;
/// A message longer than this many rows ends with an ellipsis on the last.
const MAX_CAPTION_ROWS: usize = 3;
const POINTER_ROW_HEIGHT: i32 = 20;
const POINTER_FULL_WIDTH: i32 = 300;
const POINTER_COMPACT_WIDTH: i32 = 72;
const POINTER_PREVIOUS_PAGE: u16 = 104;
const POINTER_NEXT_PAGE: u16 = 109;

pub(super) struct OwnerView {
    channel: UnixStream,
    keys: FilesKeys,
    focus_generation: Option<u64>,
    trash: Vec<TrashEntry>,
    preview: Vec<String>,
    search_results: Option<Vec<FileEntry>>,
    search_focus: Option<usize>,
    search_start: usize,
    search_visible: usize,
    search_selectable: Vec<usize>,
    search_scroll_bounds: Option<FilesCanvasRect>,
    search_rows: Vec<(usize, FilesCanvasRect)>,
    rejected: bool,
    reconciliation_required: bool,
    copy_conflict: bool,
    restore_conflict: bool,
    has_previous_page: bool,
    has_next_page: bool,
    panes_bounds: Option<FilesCanvasRect>,
    resource_scroll: Option<usize>,
    wheel: VerticalWheel,
    pointer_controls: Vec<(u16, FilesCanvasRect)>,
    trash_pointer_rows: Vec<(ResourceId, FilesCanvasRect)>,
}

impl OwnerView {
    pub(super) fn new(channel: UnixStream) -> Self {
        Self {
            channel,
            keys: FilesKeys::for_brokered_view(),
            focus_generation: None,
            trash: Vec::new(),
            preview: Vec::new(),
            search_results: None,
            search_focus: None,
            search_start: 0,
            search_visible: 0,
            search_selectable: Vec::new(),
            search_scroll_bounds: None,
            search_rows: Vec::new(),
            rejected: false,
            reconciliation_required: false,
            copy_conflict: false,
            restore_conflict: false,
            has_previous_page: false,
            has_next_page: false,
            panes_bounds: None,
            resource_scroll: None,
            wheel: VerticalWheel::default(),
            pointer_controls: Vec::new(),
            trash_pointer_rows: Vec::new(),
        }
    }

    pub(super) fn refresh(&mut self, app: &mut FilesApp, directory: Location) -> io::Result<()> {
        self.load_page(app, directory, None, None, None)
    }

    pub(super) fn open_home_item(&mut self, app: &mut FilesApp) -> io::Result<()> {
        match self.request(Request::OpenHomeItem) {
            Ok(Reply::HomeFileOpened { name, contents }) => {
                self.refresh(app, Location::root())?;
                self.update_preview(&contents);
                let heading = name.chars().filter(|character| !character.is_control()).take(100);
                self.preview.insert(0, heading.collect());
                self.preview.truncate(7);
                Ok(())
            }
            Ok(Reply::HomeFolderOpened { directory, entries, has_next }) => {
                let directory = Location::parse(&directory).map_err(|_| unexpected())?;
                if directory.is_root() {
                    return Err(unexpected());
                }
                let page = Self::decode_page(entries, false, has_next)?;
                if page.entries.iter().any(|entry| entry.location != directory) {
                    return Err(unexpected());
                }
                self.apply_page(app, directory, page, None)
            }
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                self.refresh(app, Location::root())?;
                self.rejected = true;
                Ok(())
            }
            Err(error) => Err(error),
            Ok(_) => Err(unexpected()),
        }
    }

    #[cfg(test)]
    pub(super) fn name_input(&self) -> Option<(&str, bool)> {
        self.keys.name_input()
    }

    /// Whether this record belongs to the current focus and can change only
    /// the open name editor. Shift releases can update the modifier state.
    /// Batched input cannot submit an owner request or close the surface.
    pub(super) fn accepts_waiting_name_input(&self, input: &SurfaceInputEvent) -> bool {
        let SurfaceInputKind::Key { code, pressed } = input.kind else {
            return false;
        };
        self.focus_generation == Some(input.focus_generation)
            && self.keys.name_input().is_some()
            && (!pressed || self.keys.only_edits_name(code))
    }

    fn load_page(
        &mut self,
        app: &mut FilesApp,
        directory: Location,
        after: Option<crate::owner_channel::PageCursor>,
        before: Option<crate::owner_channel::PageCursor>,
        focus_last: Option<bool>,
    ) -> io::Result<()> {
        let used_cursor = after.is_some() || before.is_some();
        let Reply::Listed {
            entries,
            has_previous,
            has_next,
        } = self.request(Request::List {
            directory: directory.as_str().to_owned(),
            trash: false,
            after,
            before,
        })?
        else {
            return Err(unexpected());
        };
        if used_cursor && entries.is_empty() {
            return self.load_page(app, directory, None, None, Some(false));
        }
        let page = Self::decode_page(entries, has_previous, has_next)?;
        self.apply_page(app, directory, page, focus_last)
    }

    fn decode_page(
        entries: Vec<crate::owner_channel::Entry>,
        has_previous: bool,
        has_next: bool,
    ) -> io::Result<ListingPage> {
        let entries = entries.into_iter()
            .map(|entry| entry.into_file())
            .collect::<io::Result<Vec<_>>>()?;
        Ok(ListingPage {
            entries,
            has_previous,
            has_next,
        })
    }

    fn apply_page(
        &mut self,
        app: &mut FilesApp,
        directory: Location,
        page: ListingPage,
        focus_last: Option<bool>,
    ) -> io::Result<()> {
        let ListingPage {
            entries,
            has_previous,
            has_next,
        } = page;
        app.state.navigate_to(directory);
        self.resource_scroll = None;
        self.wheel = VerticalWheel::default();
        app.state.load_state = if entries.is_empty() {
            ViewLoadState::Empty
        } else {
            ViewLoadState::Ready
        };
        app.state.entries = entries;
        if focus_last.is_some() {
            app.state.clear_selection();
        }
        self.has_previous_page = has_previous;
        self.has_next_page = has_next;
        if let Some(focus_last) = focus_last {
            let entry = if focus_last {
                app.state.entries.last()
            } else {
                app.state.entries.first()
            };
            if let Some(entry) = entry {
                app.state
                    .select(entry.id, false)
                    .map_err(|_| unexpected())?;
            }
        }
        Ok(())
    }

    fn request(&mut self, request: Request) -> io::Result<Reply> {
        match exchange(&mut self.channel, &request)? {
            Reply::Rejected => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            Reply::ReconciliationRequired => {
                self.reconciliation_required = true;
                self.pointer_controls.clear();
                Err(io::Error::from(io::ErrorKind::Interrupted))
            }
            reply => Ok(reply),
        }
    }

    pub(super) fn set_panes_bounds(&mut self, bounds: FilesCanvasRect) {
        self.panes_bounds = Some(bounds);
    }

    pub(super) fn resource_scroll(&self) -> Option<usize> {
        self.resource_scroll
    }

    pub(super) fn pointer_strip_height(&self, width: i32, height: i32) -> i32 {
        let rows = if self.reconciliation_required
            || width < POINTER_FULL_WIDTH
            || self.keys.name_input().is_some()
            || self.keys.in_trash()
            || self.search_results.is_some()
        {
            1
        } else {
            2
        };
        let strip = rows * POINTER_ROW_HEIGHT;
        if width >= POINTER_COMPACT_WIDTH && height - strip >= 110 {
            strip
        } else {
            0
        }
    }

    pub(super) fn draw_pointer_controls(
        &mut self,
        canvas: &mut impl FilesCanvas,
        app: &FilesApp,
        width: i32,
        height: i32,
        locale: Locale,
    ) {
        self.pointer_controls.clear();
        let strip = self.pointer_strip_height(width, height);
        if strip == 0 {
            return;
        }
        let y = height - strip;
        canvas.fill_rect(FilesCanvasRect::new(0, y, width, strip), ColorRole::Canvas);
        if self.reconciliation_required {
            self.draw_pointer_row(
                canvas,
                width,
                y,
                locale,
                &[(crate::key_input::ESC, "files.pointer.close", true)],
            );
            return;
        }
        if self.search_results.is_some() {
            let focused = self.search_focus.is_some()
                && self
                    .search_rows
                    .iter()
                    .any(|(row, _)| Some(*row) == self.search_focus);
            let controls = [
                (ESC, "files.pointer.back", true),
                (
                    UP,
                    "files.pointer.previous_item",
                    self.search_navigation_target(UP).is_some(),
                ),
                (
                    DOWN,
                    "files.pointer.next_item",
                    self.search_navigation_target(DOWN).is_some(),
                ),
                (ENTER, "files.pointer.open", focused),
            ];
            let count = if width < POINTER_FULL_WIDTH {
                1
            } else {
                controls.len()
            };
            self.draw_pointer_row(canvas, width, y, locale, &controls[..count]);
            return;
        }
        if width < POINTER_FULL_WIDTH {
            let label = if self.keys.name_input().is_some() {
                "files.pointer.cancel"
            } else if self.keys.in_trash() {
                "files.pointer.back"
            } else {
                "files.pointer.close"
            };
            self.draw_pointer_row(canvas, width, y, locale, &[(1, label, true)]);
            return;
        }

        let focus_on_screen = self.panes_bounds.is_some_and(|bounds| {
            crate::canvas::drawn_resources(bounds, &app.state.layout(), self.resource_scroll)
                .iter()
                .any(|entry| Some(entry.id) == app.state.focused)
        });
        if self.keys.name_input().is_some() {
            self.draw_pointer_row(
                canvas,
                width,
                y,
                locale,
                &[
                    (1, "files.pointer.cancel", true),
                    (28, "files.pointer.apply", true),
                ],
            );
        } else if self.keys.in_trash() {
            let populated = !self.trash.is_empty();
            self.draw_pointer_row(
                canvas,
                width,
                y,
                locale,
                &[
                    (1, "files.pointer.back", true),
                    (103, "files.pointer.previous_item", populated),
                    (108, "files.pointer.next_item", populated),
                    (28, "files.pointer.restore", populated),
                    (111, "files.pointer.permanent_delete", populated),
                ],
            );
        } else {
            self.draw_pointer_row(
                canvas,
                width,
                y,
                locale,
                &[
                    (19, "files.pointer.rename", focus_on_screen),
                    (50, "files.pointer.move", focus_on_screen),
                    (46, "files.pointer.copy", focus_on_screen),
                    (32, "files.pointer.duplicate", focus_on_screen),
                    (111, "files.pointer.trash", focus_on_screen),
                    (crate::key_input::F3, "files.pointer.search", true),
                ],
            );
            self.draw_pointer_row(
                canvas,
                width,
                y + POINTER_ROW_HEIGHT,
                locale,
                &[
                    (
                        POINTER_PREVIOUS_PAGE,
                        "files.pointer.previous_page",
                        self.has_previous_page,
                    ),
                    (
                        POINTER_NEXT_PAGE,
                        "files.pointer.next_page",
                        self.has_next_page,
                    ),
                    (14, "files.pointer.parent", !app.state.location.is_root()),
                    (28, "files.pointer.open", focus_on_screen),
                    (49, "files.pointer.new", true),
                    (20, "files.pointer.bin", true),
                    (1, "files.pointer.close", true),
                ],
            );
        }
    }

    fn draw_pointer_row(
        &mut self,
        canvas: &mut impl FilesCanvas,
        width: i32,
        y: i32,
        locale: Locale,
        buttons: &[(u16, &str, bool)],
    ) {
        let cells = pointer_cells(width - 12, locale, buttons);
        let mut x = 6;
        for (&(code, key, enabled), cell) in buttons.iter().zip(cells) {
            let cell_x = x;
            x += cell;
            if !enabled {
                continue;
            }
            let Some(label) = crate::localization::text(locale, key) else {
                continue;
            };
            let rect = FilesCanvasRect::new(cell_x, y + 2, cell - 4, POINTER_ROW_HEIGHT - 4);
            canvas.fill_rect(rect, ColorRole::Surface);
            canvas.frame_rect(rect, ColorRole::Border);
            canvas.text(
                FilesCanvasRect::new(rect.x + 4, rect.y + 2, rect.width - 8, rect.height - 4),
                label,
                TypeRole::Caption,
                ColorRole::TextSecondary,
            );
            self.pointer_controls.push((code, rect));
        }
    }

    fn resource_wheel_target(
        &self,
        app: &FilesApp,
        x: u16,
        y: u16,
    ) -> Option<(FilesCanvasRect, usize)> {
        let bounds = self
            .panes_bounds
            .filter(|_| self.keys.name_input().is_none())?;
        let max_scroll =
            crate::canvas::resource_wheel_scroll(bounds, x, y, app.state.entries.len())?;
        Some((bounds, max_scroll))
    }

    fn scroll_resources(
        &mut self,
        app: &FilesApp,
        event: SurfaceInputEvent,
        x: u16,
        y: u16,
        vertical: i16,
    ) -> InputDisposition {
        let Some((bounds, max_scroll)) = self.resource_wheel_target(app, x, y) else {
            self.wheel = VerticalWheel::default();
            return InputDisposition::Unchanged;
        };
        let current = self
            .resource_scroll
            .unwrap_or_else(|| crate::canvas::focused_resource_scroll(bounds, &app.state.layout()))
            .min(max_scroll);
        let next =
            self.wheel
                .scroll_position(event.focus_generation, vertical, current, max_scroll);
        if next == current {
            return InputDisposition::Unchanged;
        }
        self.resource_scroll = Some(next);
        InputDisposition::StateChanged
    }

    fn search_wheel_target(&self, x: u16, y: u16) -> Option<usize> {
        let results = self.search_results.as_ref()?;
        if self.search_visible == 0 {
            return None;
        }
        let bounds = self.search_scroll_bounds?;
        let (x, y) = (i32::from(x), i32::from(y));
        ((bounds.x..bounds.x + bounds.width).contains(&x)
            && (bounds.y..bounds.y + bounds.height).contains(&y))
        .then_some(results.len().saturating_sub(self.search_visible))
    }

    fn scroll_search(
        &mut self,
        event: SurfaceInputEvent,
        x: u16,
        y: u16,
        vertical: i16,
    ) -> InputDisposition {
        let Some(max_scroll) = self.search_wheel_target(x, y) else {
            self.wheel = VerticalWheel::default();
            return InputDisposition::Unchanged;
        };
        let current = self.search_start.min(max_scroll);
        let next =
            self.wheel
                .scroll_position(event.focus_generation, vertical, current, max_scroll);
        if next == current {
            return InputDisposition::Unchanged;
        }
        self.search_start = next;
        if self
            .search_focus
            .is_some_and(|index| !(next..next.saturating_add(self.search_visible)).contains(&index))
        {
            self.search_focus = None;
        }
        InputDisposition::StateChanged
    }

    fn trash_wheel_target(&self, x: u16, y: u16) -> bool {
        self.keys.name_input().is_none() && self.trash_row_at(i32::from(x), i32::from(y)).is_some()
    }

    fn scroll_trash(
        &mut self,
        event: SurfaceInputEvent,
        x: u16,
        y: u16,
        vertical: i16,
    ) -> InputDisposition {
        if !self.trash_wheel_target(x, y) {
            self.wheel = VerticalWheel::default();
            return InputDisposition::Unchanged;
        }
        let Some(id) = self.keys.trash_selection(&self.trash) else {
            return InputDisposition::Unchanged;
        };
        let Some(current) = self.trash.iter().position(|entry| entry.id == id) else {
            return InputDisposition::Unchanged;
        };
        let next = self.wheel.scroll_position(
            event.focus_generation,
            vertical,
            current,
            self.trash.len() - 1,
        );
        self.select_trash_row(self.trash[next].id)
    }

    fn pointer_control_at(&self, x: i32, y: i32) -> Option<u16> {
        self.pointer_controls.iter().find_map(|&(code, rect)| {
            ((rect.x..rect.x + rect.width).contains(&x)
                && (rect.y..rect.y + rect.height).contains(&y))
            .then_some(code)
        })
    }

    pub(super) fn on_input(
        &mut self,
        app: &mut FilesApp,
        input: SurfaceInputEvent,
    ) -> io::Result<InputDisposition> {
        let previous = self.focus_generation.replace(input.focus_generation);
        if previous != Some(input.focus_generation) {
            // A Shift release could have gone to a different surface.
            self.keys.clear_shift();
        }
        if self.reconciliation_required {
            let disposition = match input.kind {
                SurfaceInputKind::PointerButton {
                    button: 1,
                    pressed: true,
                    x,
                    y,
                } if self.pointer_control_at(i32::from(x), i32::from(y))
                    == Some(crate::key_input::ESC) =>
                {
                    InputDisposition::Close
                }
                _ => reconciliation_input_disposition(&input.kind),
            };
            return Ok(disposition);
        }
        if let SurfaceInputKind::PointerMotion { x, y } = input.kind {
            let over_rows = if self.search_results.is_some() {
                self.search_wheel_target(x, y).is_some()
            } else if self.keys.in_trash() {
                self.trash_wheel_target(x, y)
            } else {
                self.resource_wheel_target(app, x, y).is_some()
            };
            if !over_rows {
                self.wheel = VerticalWheel::default();
            }
            return Ok(InputDisposition::Unchanged);
        }
        if let SurfaceInputKind::PointerWheel { x, y, vertical, .. } = input.kind {
            return Ok(if self.search_results.is_some() {
                self.scroll_search(input, x, y, vertical)
            } else if self.keys.in_trash() {
                self.scroll_trash(input, x, y, vertical)
            } else {
                self.scroll_resources(app, input, x, y, vertical)
            });
        }
        let kind = match input.kind {
            SurfaceInputKind::PointerButton {
                button: 1,
                pressed: true,
                x,
                y,
            } => {
                let (x, y) = (i32::from(x), i32::from(y));
                if let Some(code) = self.pointer_control_at(x, y) {
                    match code {
                        POINTER_PREVIOUS_PAGE => return self.step_owner_page(app, false),
                        POINTER_NEXT_PAGE => return self.step_owner_page(app, true),
                        code => SurfaceInputKind::Key {
                            code,
                            pressed: true,
                        },
                    }
                } else if let Some(index) = self.search_row_at(x, y) {
                    self.search_focus = Some(index);
                    return Ok(InputDisposition::StateChanged);
                } else if self.search_results.is_some() {
                    return Ok(InputDisposition::Unchanged);
                } else if let Some(id) = self.trash_row_at(x, y) {
                    let result = self.select_trash_row(id);
                    if result == InputDisposition::StateChanged {
                        self.wheel = VerticalWheel::default();
                    }
                    return Ok(result);
                } else {
                    return self.select_pointer_row(app, x, y);
                }
            }
            kind => kind,
        };
        if self.search_results.is_some() {
            match &kind {
                SurfaceInputKind::Key {
                    code: F3,
                    pressed: true,
                } => self.clear_search_results(),
                SurfaceInputKind::Key {
                    code,
                    pressed: true,
                } if matches!(*code, ESC | UP | DOWN | ENTER | KEYPAD_ENTER) => {
                    return self.search_result_key(*code);
                }
                SurfaceInputKind::Key {
                    code: 42 | 54,
                    pressed: false,
                } => {}
                // Search results are a modal owner view. Do not let unrelated
                // keys operate on a stale selection behind the overlay.
                _ => return Ok(InputDisposition::Unchanged),
            }
        }
        if let SurfaceInputKind::Key {
            code,
            pressed: true,
        } = &kind
        {
            if self.keys.name_input().is_none() && !self.keys.in_trash() {
                let focused_row = app
                    .state
                    .focused
                    .and_then(|id| app.state.entries.iter().position(|entry| entry.id == id));
                if *code == 108
                    && self.has_next_page
                    && focused_row == app.state.entries.len().checked_sub(1)
                {
                    return self.step_owner_page(app, true);
                }
                if *code == 103 && self.has_previous_page && focused_row == Some(0) {
                    return self.step_owner_page(app, false);
                }
            }
        }
        let SurfaceInputKind::Key { code, pressed } = kind else {
            return Ok(InputDisposition::Unchanged);
        };
        let input = nagi_abi::InputEvent {
            event_type: nagi_abi::INPUT_EVENT_KEY,
            code,
            value: i32::from(pressed),
        };
        let action = self.keys.on_brokered_event(input, &app.state, &self.trash);
        if matches!(
            action,
            BrokeredFilesKeyAction::Shared(FilesKeyAction::Ignored)
        ) {
            return Ok(InputDisposition::Unchanged);
        }
        if matches!(
            action,
            BrokeredFilesKeyAction::Shared(FilesKeyAction::Close)
        ) {
            return Ok(InputDisposition::Close);
        }
        self.resource_scroll = None;
        self.wheel = VerticalWheel::default();
        self.preview.clear();
        self.clear_search_results();
        self.rejected = false;
        self.copy_conflict = false;
        self.restore_conflict = false;
        if let Err(error) = self.apply(app, action) {
            if self.reconciliation_required {
                return Ok(InputDisposition::StateChanged);
            }
            if error.kind() != io::ErrorKind::PermissionDenied {
                return Err(error);
            }
            self.rejected = true;
        }
        Ok(InputDisposition::StateChanged)
    }

    fn step_owner_page(
        &mut self,
        app: &mut FilesApp,
        forward: bool,
    ) -> io::Result<InputDisposition> {
        let page_available = if forward {
            self.has_next_page
        } else {
            self.has_previous_page
        };
        if !page_available {
            return Ok(InputDisposition::Unchanged);
        }
        let entries = &app.state.entries;
        let edge = if forward {
            entries.last()
        } else {
            entries.first()
        };
        let cursor = edge
            .map(crate::owner_channel::PageCursor::from_file_entry)
            .ok_or_else(unexpected)?;
        let (after, before) = if forward {
            (Some(cursor), None)
        } else {
            (None, Some(cursor))
        };
        self.preview.clear();
        self.clear_search_results();
        self.rejected = false;
        self.copy_conflict = false;
        self.restore_conflict = false;
        let result = self.load_page(
            app,
            app.state.location.clone(),
            after,
            before,
            Some(!forward),
        );
        if let Err(error) = result {
            if error.kind() != io::ErrorKind::PermissionDenied {
                return Err(error);
            }
            app.state.navigate_to(app.state.location.clone());
            app.state.load_state = ViewLoadState::Error(crate::FilesErrorKind::PermissionDenied);
            self.has_previous_page = false;
            self.has_next_page = false;
            self.resource_scroll = None;
            self.wheel = VerticalWheel::default();
            self.rejected = true;
        }
        Ok(InputDisposition::StateChanged)
    }

    fn trash_row_at(&self, x: i32, y: i32) -> Option<ResourceId> {
        self.trash_pointer_rows.iter().find_map(|&(id, rect)| {
            ((rect.x..rect.x + rect.width).contains(&x)
                && (rect.y..rect.y + rect.height).contains(&y))
            .then_some(id)
        })
    }

    fn search_row_at(&self, x: i32, y: i32) -> Option<usize> {
        self.search_results.as_ref()?;
        self.search_rows.iter().find_map(|&(index, rect)| {
            ((rect.x..rect.x + rect.width).contains(&x)
                && (rect.y..rect.y + rect.height).contains(&y))
            .then_some(index)
        })
    }

    fn search_navigation_target(&self, code: u16) -> Option<usize> {
        if self.search_visible == 0 || !matches!(code, UP | DOWN) {
            return None;
        }
        let visible_end = self.search_start.saturating_add(self.search_visible);
        match (code, self.search_focus) {
            (UP, Some(focus)) => self
                .search_selectable
                .iter()
                .rev()
                .copied()
                .find(|index| *index < focus),
            (DOWN, Some(focus)) => self
                .search_selectable
                .iter()
                .copied()
                .find(|index| *index > focus),
            (UP, None) => self
                .search_selectable
                .iter()
                .copied()
                .filter(|index| (*index >= self.search_start) && (*index < visible_end))
                .last()
                .or_else(|| {
                    self.search_selectable
                        .iter()
                        .rev()
                        .copied()
                        .find(|index| *index < self.search_start)
                }),
            (DOWN, None) => self
                .search_selectable
                .iter()
                .copied()
                .find(|index| (*index >= self.search_start) && (*index < visible_end))
                .or_else(|| {
                    self.search_selectable
                        .iter()
                        .copied()
                        .find(|index| *index >= visible_end)
                }),
            _ => None,
        }
    }

    fn search_result_key(&mut self, code: u16) -> io::Result<InputDisposition> {
        if code == ESC {
            self.clear_search_results();
            return Ok(InputDisposition::StateChanged);
        }
        if matches!(code, UP | DOWN) {
            let visible_end = self.search_start.saturating_add(self.search_visible);
            let next = self.search_navigation_target(code);
            if let Some(index) = next {
                if index < self.search_start {
                    self.search_start = index;
                } else if index >= visible_end {
                    self.search_start = index.saturating_add(1).saturating_sub(self.search_visible);
                }
                self.search_focus = Some(index);
                return Ok(InputDisposition::StateChanged);
            }
            return Ok(InputDisposition::Unchanged);
        }
        let Some(index) = self
            .search_focus
            .filter(|index| self.search_rows.iter().any(|(row, _)| row == index))
        else {
            return Ok(InputDisposition::Unchanged);
        };
        let entry = self
            .search_results
            .as_ref()
            .and_then(|results| results.get(index))
            .ok_or_else(unexpected)?;
        let reference = Reference {
            location: entry.child_location().as_str().to_owned(),
            id: entry.id.to_string(),
        };
        self.clear_search_results();
        self.preview.clear();
        match self.open_preview(reference) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => self.rejected = true,
            Err(error) => return Err(error),
        }
        Ok(InputDisposition::StateChanged)
    }

    fn clear_search_results(&mut self) {
        self.search_results = None;
        self.search_focus = None;
        self.search_start = 0;
        self.search_visible = 0;
        self.search_selectable.clear();
        self.search_scroll_bounds = None;
        self.search_rows.clear();
    }

    fn open_preview(&mut self, resource: Reference) -> io::Result<()> {
        let Reply::Read { contents } = self.request(Request::Read { resource })? else {
            return Err(unexpected());
        };
        self.update_preview(&contents);
        Ok(())
    }

    fn update_preview(&mut self, contents: &[u8]) {
        self.preview = String::from_utf8_lossy(contents)
            .lines()
            .take(7)
            .map(|line| {
                line.chars()
                    .filter(|character| !character.is_control())
                    .take(100)
                    .collect()
            })
            .collect();
    }

    fn select_trash_row(&mut self, id: ResourceId) -> InputDisposition {
        if self.keys.select_trash(&self.trash, id) {
            self.rejected = false;
            InputDisposition::StateChanged
        } else {
            InputDisposition::Unchanged
        }
    }

    fn select_pointer_row(
        &mut self,
        app: &mut FilesApp,
        x: i32,
        y: i32,
    ) -> io::Result<InputDisposition> {
        if self.keys.name_input().is_some() || self.keys.in_trash() {
            return Ok(InputDisposition::Unchanged);
        }
        let Some(id) = self.panes_bounds.and_then(|bounds| {
            crate::canvas::hit_test_scrolled_resource(
                bounds,
                &app.state.layout(),
                x,
                y,
                self.resource_scroll,
            )
        }) else {
            return Ok(InputDisposition::Unchanged);
        };
        app.state.select(id, false).map_err(|_| unexpected())?;
        self.preview.clear();
        self.clear_search_results();
        self.rejected = false;
        self.copy_conflict = false;
        self.restore_conflict = false;
        self.wheel = VerticalWheel::default();
        Ok(InputDisposition::StateChanged)
    }

    fn apply(&mut self, app: &mut FilesApp, action: BrokeredFilesKeyAction) -> io::Result<()> {
        let duplicate = matches!(&action, BrokeredFilesKeyAction::Duplicate);
        let focused = app
            .state
            .focused
            .and_then(|id| app.state.entries.iter().find(|entry| entry.id == id));
        let reference = || {
            focused
                .map(|entry| Reference {
                    location: entry.child_location().as_str().to_owned(),
                    id: entry.id.to_string(),
                })
                .ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))
        };
        let request = match action {
            BrokeredFilesKeyAction::Search(query) => {
                let Reply::SearchResults { entries } = self.request(Request::Search { query })?
                else {
                    return Err(unexpected());
                };
                self.search_focus = None;
                self.search_start = 0;
                self.search_visible = 0;
                self.search_selectable.clear();
                self.search_scroll_bounds = None;
                self.search_rows.clear();
                self.search_results = Some(
                    entries
                        .into_iter()
                        .map(|entry| entry.into_file())
                        .collect::<io::Result<_>>()?,
                );
                return Ok(());
            }
            BrokeredFilesKeyAction::RequestPermanentDelete(id) => {
                // Only this request waits for the separate trusted Desktop
                // prompt. Keep the ordinary owner channel deadline elsewhere.
                let previous = self.channel.read_timeout()?;
                self.channel
                    .set_read_timeout(Some(std::time::Duration::from_secs(40)))?;
                let reply = self.request(Request::RequestPermanentDelete {
                    trash_id: id.to_string(),
                });
                self.channel.set_read_timeout(previous)?;
                return match reply? {
                    Reply::PermanentlyDeleted => self.refresh_trash(),
                    _ => Err(unexpected()),
                };
            }
            BrokeredFilesKeyAction::Duplicate => Request::Duplicate {
                resource: reference()?,
            },
            BrokeredFilesKeyAction::CopyTo(destination) => {
                let reply = self.request(Request::Copy {
                    resource: reference()?,
                    destination: destination.as_str().to_owned(),
                    name: focused.ok_or_else(unexpected)?.name.as_str().to_owned(),
                })?;
                return match reply {
                    Reply::Changed { .. } => self.refresh(app, app.state.location.clone()),
                    Reply::Conflict => {
                        self.copy_conflict = true;
                        Ok(())
                    }
                    _ => Err(unexpected()),
                };
            }
            BrokeredFilesKeyAction::Shared(action) => match action {
                FilesKeyAction::Ignored | FilesKeyAction::Close | FilesKeyAction::Redraw => {
                    return Ok(());
                }
                FilesKeyAction::Select(id) => {
                    return app.state.select(id, false).map_err(|_| unexpected());
                }
                FilesKeyAction::OpenFolder(location) => return self.refresh(app, location),
                FilesKeyAction::Parent => {
                    let parent = app.state.location.parent().unwrap_or_else(Location::root);
                    return self.refresh(app, parent);
                }
                FilesKeyAction::RejectSymlink => {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                FilesKeyAction::OpenFile => return self.open_preview(reference()?),
                FilesKeyAction::CreateFolder(name) => Request::Create {
                    parent: app.state.location.as_str().to_owned(),
                    name: name.as_str().to_owned(),
                },
                FilesKeyAction::Rename(name) => Request::Rename {
                    resource: reference()?,
                    name: name.as_str().to_owned(),
                },
                FilesKeyAction::MoveTo(destination) => Request::Move {
                    resource: reference()?,
                    destination: destination.as_str().to_owned(),
                    name: focused.ok_or_else(unexpected)?.name.as_str().to_owned(),
                },
                FilesKeyAction::Trash => Request::Trash {
                    resource: reference()?,
                },
                FilesKeyAction::ShowTrash => return self.refresh_trash(),
                FilesKeyAction::Restore(id) => {
                    match self.request(Request::Restore {
                        trash_id: id.to_string(),
                        destination: None,
                        name: None,
                    })? {
                        Reply::Changed { .. } => return self.refresh_after_restore(app),
                        Reply::RestoreConflict { destination } => {
                            let item = self
                                .trash
                                .iter()
                                .find(|item| item.id == id)
                                .ok_or_else(unexpected)?;
                            let target = destination
                                .as_deref()
                                .and_then(|path| Location::parse(path).ok())
                                .unwrap_or_else(|| item.original_location.clone());
                            let parent = target.parent().unwrap_or_else(Location::root);
                            let name = target
                                .file_name()
                                .and_then(|name| FileName::parse(name).ok())
                                .ok_or_else(unexpected)?;
                            self.keys.begin_restore_as(id, parent, &name);
                            self.restore_conflict = true;
                            return Ok(());
                        }
                        _ => return Err(unexpected()),
                    }
                }
                FilesKeyAction::RestoreAs(id, destination, name) => {
                    let reply = self.request(Request::Restore {
                        trash_id: id.to_string(),
                        destination: Some(destination.as_str().to_owned()),
                        name: Some(name.as_str().to_owned()),
                    })?;
                    match reply {
                        Reply::Changed { .. } => return self.refresh_after_restore(app),
                        Reply::RestoreConflict { .. } => {
                            self.keys.begin_restore_as(id, destination, &name);
                            self.restore_conflict = true;
                            return Ok(());
                        }
                        _ => return Err(unexpected()),
                    }
                }
            },
        };
        let duplicate_id = match self.request(request)? {
            Reply::Changed { entry } if duplicate => {
                Some(parse_id(&entry.id).ok_or_else(unexpected)?)
            }
            Reply::Changed { .. } | Reply::Trashed { .. } => None,
            Reply::Conflict => {
                self.copy_conflict = true;
                return Ok(());
            }
            _ => return Err(unexpected()),
        };
        self.refresh(app, app.state.location.clone())?;
        if let Some(id) = duplicate_id {
            if app.state.entries.iter().any(|entry| entry.id == id) {
                app.state.select(id, false).map_err(|_| unexpected())?;
            }
        }
        Ok(())
    }

    fn refresh_after_restore(&mut self, app: &mut FilesApp) -> io::Result<()> {
        // The restore was acknowledged. Drop old choices before either readback.
        self.trash.clear();
        self.refresh(app, app.state.location.clone())?;
        self.refresh_trash()
    }

    fn refresh_trash(&mut self) -> io::Result<()> {
        self.trash.clear();
        let Reply::TrashListed { entries } = self.request(Request::List {
            directory: String::new(),
            trash: true,
            after: None,
            before: None,
        })?
        else {
            return Err(unexpected());
        };
        self.trash = entries
            .into_iter()
            .map(TryInto::try_into)
            .collect::<io::Result<_>>()?;
        Ok(())
    }

    /// Draws the bottom overlay and returns its top edge, so the caller can
    /// keep the panes, and the focused row, above it. Passive overlays yield
    /// rows before they cover that focused row; an active name editor and the
    /// selected trash row retain their own visible focus line.
    pub(super) fn draw_overlay(
        &mut self,
        canvas: &mut impl FilesCanvas,
        width: i32,
        height: i32,
        locale: Locale,
    ) -> i32 {
        self.trash_pointer_rows.clear();
        self.search_rows.clear();
        self.search_scroll_bounds = None;
        let mut drawn_trash = Vec::new();
        let mut drawn_search = Vec::new();
        let active_overlay = self.reconciliation_required
            || self.keys.name_input().is_some()
            || self.keys.in_trash();
        let message = |key| {
            crate::localization::text(locale, key)
                .unwrap_or_default()
                .to_owned()
        };
        // Messages wrap instead of being cut; paths and file text do not.
        let text_width = width - 12;
        let wrapped_in =
            |key, rows| crate::surface_canvas::wrap_caption(&message(key), text_width, rows);
        let wrapped = |key| wrapped_in(key, MAX_CAPTION_ROWS);
        let extra_caption_rows = |key| wrapped(key).len().saturating_sub(1);
        let (caption, lines) = if self.reconciliation_required {
            (
                "files.error.partial_failure",
                // Both messages are wrapped below with the caption.
                Vec::new(),
            )
        } else if let Some((name, invalid)) = self.keys.name_input() {
            let caption = if self.keys.choosing_search_query() {
                if invalid {
                    "files.owner.search_empty_query"
                } else {
                    "files.owner.search_query"
                }
            } else if invalid {
                "files.error.invalid_name"
            } else if self.restore_conflict {
                "files.error.conflict"
            } else if self.keys.choosing_destination() {
                "files.owner.move_destination"
            } else if self.keys.choosing_copy_destination() {
                "files.owner.copy_destination"
            } else {
                "files.owner.name"
            };
            (caption, vec![name.to_owned()])
        } else if self.keys.in_trash() {
            let selected = self.keys.trash_selection(&self.trash);
            let focus = self
                .trash
                .iter()
                .position(|entry| Some(entry.id) == selected)
                .unwrap_or(0);
            let caption = if self.rejected {
                "files.error.permission"
            } else {
                "files.owner.trash"
            };
            let visible = overlay_line_capacity(height)
                .saturating_sub(extra_caption_rows(caption))
                .clamp(1, MAX_TRASH_VISIBLE_LINES)
                .min(self.trash.len());
            let start = focus.saturating_sub(visible.saturating_sub(1));
            let lines = self
                .trash
                .iter()
                .skip(start)
                .take(visible)
                .map(|entry| {
                    drawn_trash.push(entry.id);
                    let mark = if Some(entry.id) == selected { ">" } else { " " };
                    format!("{mark} {}", entry.original_location.as_str())
                })
                .collect();
            (caption, lines)
        } else if self.copy_conflict {
            ("files.error.conflict", Vec::new())
        } else if self.rejected {
            ("files.error.permission", Vec::new())
        } else if let Some(results) = &self.search_results {
            if results.is_empty() {
                self.search_start = 0;
                self.search_visible = 0;
                self.search_selectable.clear();
                ("files.owner.search_no_results", Vec::new())
            } else {
                let caption_rows = extra_caption_rows("files.owner.search_results") as i32;
                let capacity = ((height
                    - MIN_PANE_HEIGHT_WITH_FOCUSED_ROW
                    - OVERLAY_CAPTION_HEIGHT
                    - OVERLAY_LINE_HEIGHT * caption_rows)
                    / OVERLAY_LINE_HEIGHT)
                    .clamp(0, MAX_TRASH_VISIBLE_LINES as i32)
                    as usize;
                self.search_visible = capacity.min(results.len());
                self.search_start = self
                    .search_start
                    .min(results.len().saturating_sub(self.search_visible));
                let row_width = width.saturating_sub(12);
                self.search_selectable = results
                    .iter()
                    .enumerate()
                    .filter_map(|(index, entry)| {
                        (entry.kind == EntryKind::File
                            && crate::surface_canvas::caption_shows_filename(
                                entry.child_location().as_str(),
                                row_width,
                            ))
                        .then_some(index)
                    })
                    .collect();
                let lines = results
                    .iter()
                    .enumerate()
                    .skip(self.search_start)
                    .take(self.search_visible)
                    .map(|(index, entry)| {
                        drawn_search.push(index);
                        entry.child_location().as_str().to_owned()
                    })
                    .collect();
                ("files.owner.search_results", lines)
            }
        } else if !self.preview.is_empty() {
            (
                "files.owner.preview",
                self.preview
                    .iter()
                    .take(
                        overlay_line_capacity(height)
                            .saturating_sub(extra_caption_rows("files.owner.preview")),
                    )
                    .cloned()
                    .collect(),
            )
        } else if self.has_previous_page || self.has_next_page {
            ("files.owner.page_navigation", Vec::new())
        } else {
            ("files.owner.shortcuts", Vec::new())
        };
        // A message that has no room for all its rows keeps fewer, the last
        // one ending in an ellipsis: a hint is never hidden where one row
        // fits beside the list, and an active overlay stays on the surface.
        let mut lines = lines;
        let room = if active_overlay {
            height
        } else {
            height.saturating_sub(MIN_PANE_HEIGHT_WITH_FOCUSED_ROW)
        };
        let mut max_rows = MAX_CAPTION_ROWS;
        let caption = loop {
            let rows = wrapped_in(caption, max_rows);
            if self.reconciliation_required {
                lines = [
                    wrapped_in("files.error.partial_close", max_rows),
                    wrapped_in("files.error.partial_check", max_rows),
                ]
                .concat();
            }
            let needed = OVERLAY_CAPTION_HEIGHT
                + OVERLAY_LINE_HEIGHT * (rows.len() + lines.len() - 1) as i32;
            if max_rows == 1 || room >= needed {
                break rows;
            }
            max_rows -= 1;
        };
        let lines_height = OVERLAY_LINE_HEIGHT * lines.len() as i32;
        let lines_offset = OVERLAY_LINE_HEIGHT * (caption.len() as i32 - 1);
        let overlay_height = OVERLAY_CAPTION_HEIGHT + lines_offset + lines_height;
        if !active_overlay
            && height.saturating_sub(overlay_height) < MIN_PANE_HEIGHT_WITH_FOCUSED_ROW
        {
            self.search_focus = None;
            self.search_visible = 0;
            return height;
        }
        let top = (height - overlay_height).max(0);
        if self.search_results.is_some() && self.search_visible > 0 {
            self.search_scroll_bounds = Some(FilesCanvasRect::new(
                6,
                top + 14 + lines_offset,
                width - 12,
                OVERLAY_LINE_HEIGHT * lines.len() as i32,
            ));
        }
        canvas.fill_rect(
            FilesCanvasRect::new(0, top, width, height - top),
            ColorRole::Canvas,
        );
        for (index, row) in caption.iter().enumerate() {
            canvas.text(
                FilesCanvasRect::new(
                    6,
                    top + 2 + OVERLAY_LINE_HEIGHT * index as i32,
                    width - 12,
                    12,
                ),
                row,
                TypeRole::Caption,
                ColorRole::TextSecondary,
            );
        }

        for (index, line) in lines.iter().enumerate() {
            let row = FilesCanvasRect::new(
                6,
                top + 14 + lines_offset + OVERLAY_LINE_HEIGHT * index as i32,
                width - 12,
                OVERLAY_LINE_HEIGHT,
            );
            if let Some(&result_index) = drawn_search.get(index) {
                if self.search_selectable.binary_search(&result_index).is_ok() {
                    self.search_rows.push((result_index, row));
                }
                if self.search_focus == Some(result_index)
                    && self
                        .search_rows
                        .iter()
                        .any(|(visible, _)| *visible == result_index)
                {
                    canvas.frame_rect(row, ColorRole::Focus);
                }
            }
            canvas.text(row, line, TypeRole::Caption, ColorRole::TextSecondary);
            if let Some(&id) = drawn_trash.get(index) {
                if row.width > 0 && row.y + row.height <= height {
                    self.trash_pointer_rows.push((id, row));
                }
            }
        }
        self.search_focus = self
            .search_focus
            .filter(|index| self.search_rows.iter().any(|(row, _)| row == index));
        top
    }
}

fn reconciliation_input_disposition(kind: &SurfaceInputKind) -> InputDisposition {
    match kind {
        SurfaceInputKind::Key {
            code,
            pressed: true,
        } if *code == crate::key_input::ESC => InputDisposition::Close,
        _ => InputDisposition::Unchanged,
    }
}

/// Widths of the pointer buttons in one row. Each button first gets the room
/// its label needs (label, text inset and gap), so no label is cut while the
/// row can hold them all; the rest of the row is shared out evenly. The
/// widths depend on every label, not only the enabled ones, so a button stays
/// where it is when another one is enabled or disabled. A row too narrow for
/// all labels falls back to equal cells.
fn pointer_cells(available: i32, locale: Locale, buttons: &[(u16, &str, bool)]) -> Vec<i32> {
    let count = buttons.len().max(1) as i32;
    let natural: Vec<i32> = buttons
        .iter()
        .map(|&(_, key, _)| {
            crate::localization::text(locale, key)
                .map_or(0, crate::surface_canvas::caption_text_width)
                + 12
        })
        .collect();
    let total: i32 = natural.iter().sum();
    if total > available {
        return vec![available / count; buttons.len()];
    }
    let spare = available - total;
    natural
        .iter()
        .enumerate()
        .map(|(index, width)| width + spare / count + i32::from((index as i32) < spare % count))
        .collect()
}

fn overlay_line_capacity(height: i32) -> usize {
    height
        .saturating_sub(MIN_PANE_HEIGHT_WITH_FOCUSED_ROW + OVERLAY_CAPTION_HEIGHT)
        .max(0) as usize
        / OVERLAY_LINE_HEIGHT as usize
}

fn unexpected() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

#[cfg(test)]
#[path = "surface_owner_view_fit_tests.rs"]
mod fit_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner_channel::{dispatch, encode_message, read_message, MAX_REPLY, MAX_REQUEST};
    use crate::{CapabilityGrant, CapabilityRight, CapabilitySet, FilesService, InMemoryProvider};
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::thread;

    #[derive(Default)]
    struct OverlayCanvas {
        fills: Vec<FilesCanvasRect>,
        texts: Vec<String>,
    }

    impl crate::FilesCanvas for OverlayCanvas {
        fn fill_rect(&mut self, bounds: FilesCanvasRect, _: ColorRole) {
            self.fills.push(bounds);
        }

        fn frame_rect(&mut self, _: FilesCanvasRect, _: ColorRole) {}

        fn text(&mut self, _: FilesCanvasRect, value: &str, _: TypeRole, _: ColorRole) {
            self.texts.push(value.to_owned());
        }
    }

    fn key_input_state(code: u16, pressed: bool) -> SurfaceInputEvent {
        SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation: 1,
            sequence: u64::from(code),
            kind: SurfaceInputKind::Key { code, pressed },
        }
    }

    fn key_input(code: u16) -> SurfaceInputEvent {
        key_input_state(code, true)
    }

    fn pointer_input(bounds: FilesCanvasRect) -> SurfaceInputEvent {
        SurfaceInputEvent {
            kind: SurfaceInputKind::PointerButton {
                button: 1,
                pressed: true,
                x: (bounds.x + bounds.width / 2) as u16,
                y: (bounds.y + bounds.height / 2) as u16,
            },
            ..key_input(0)
        }
    }

    fn draw_and_press(view: &mut OwnerView, app: &mut FilesApp, code: u16) -> InputDisposition {
        let mut canvas = OverlayCanvas::default();
        view.draw_pointer_controls(&mut canvas, app, 320, 200, Locale::JaJp);
        let rect = view
            .pointer_controls
            .iter()
            .find(|(control, _)| *control == code)
            .expect("requested Files pointer control is not drawn")
            .1;
        view.on_input(app, pointer_input(rect)).unwrap()
    }

    #[test]
    fn narrow_files_view_keeps_a_pointer_exit_from_each_mode() {
        let (stream, mut owner) = UnixStream::pair().unwrap();
        let owner = thread::spawn(move || {
            let request = read_message(&mut owner, MAX_REQUEST).unwrap();
            assert!(matches!(request, Request::List { trash: true, .. }));
            let reply = Reply::TrashListed {
                entries: Vec::new(),
            };
            owner
                .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                .unwrap();
        });
        let mut view = OwnerView::new(stream);
        let mut app = FilesApp::new(Location::root());
        let press_visible_button = |view: &mut OwnerView, app: &mut FilesApp, label| {
            let mut canvas = OverlayCanvas::default();
            assert_eq!(view.pointer_strip_height(260, 200), POINTER_ROW_HEIGHT);
            view.draw_pointer_controls(&mut canvas, app, 260, 200, Locale::JaJp);
            assert_eq!(
                canvas.texts,
                [crate::localization::text(Locale::JaJp, label).unwrap()]
            );
            let [(code, bounds)] = view.pointer_controls.as_slice() else {
                panic!("expected a single visible pointer control");
            };
            assert_eq!(*code, 1);
            let input = SurfaceInputEvent {
                kind: SurfaceInputKind::PointerButton {
                    button: 1,
                    pressed: true,
                    x: bounds.x as u16,
                    y: bounds.y as u16,
                },
                ..key_input(0)
            };
            view.on_input(app, input).unwrap()
        };

        assert_eq!(
            view.on_input(&mut app, key_input(49)).unwrap(),
            InputDisposition::StateChanged
        );
        assert!(view.name_input().is_some());
        assert_eq!(
            press_visible_button(&mut view, &mut app, "files.pointer.cancel"),
            InputDisposition::StateChanged
        );
        assert!(view.name_input().is_none());

        assert_eq!(
            view.on_input(&mut app, key_input(20)).unwrap(),
            InputDisposition::StateChanged
        );
        owner.join().unwrap();
        assert!(view.keys.in_trash());
        assert_eq!(
            press_visible_button(&mut view, &mut app, "files.pointer.back"),
            InputDisposition::StateChanged
        );
        assert!(!view.keys.in_trash());
        assert_eq!(
            press_visible_button(&mut view, &mut app, "files.pointer.close"),
            InputDisposition::Close
        );
    }

    #[test]
    fn primary_press_selects_the_drawn_resource_after_wheel_scroll() {
        let (stream, _owner) = UnixStream::pair().unwrap();
        let mut view = OwnerView::new(stream);
        let mut app = FilesApp::new(Location::root());
        let mut provider = InMemoryProvider::new();
        for index in 0..8 {
            provider
                .insert_file(&Location::parse(&format!("row-{index}")).unwrap(), b"x")
                .unwrap();
        }
        let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]);
        app.state.entries = FilesService::new(provider, rights)
            .list(&Location::root())
            .unwrap();
        let original = app.state.entries[0].id;
        app.state.select(original, false).unwrap();
        view.set_panes_bounds(FilesCanvasRect::new(0, 0, 320, 110));
        let click = |button, pressed, x, y| SurfaceInputEvent {
            kind: SurfaceInputKind::PointerButton {
                button,
                pressed,
                x,
                y,
            },
            ..key_input(0)
        };
        let wheel = SurfaceInputEvent {
            kind: SurfaceInputKind::PointerWheel {
                x: 110,
                y: 60,
                horizontal: 0,
                vertical: -120,
            },
            ..key_input(0)
        };
        view.on_input(&mut app, wheel).unwrap();
        for input in [
            click(2, true, 110, 60),
            click(1, false, 110, 60),
            click(1, true, 10, 60),
        ] {
            assert_eq!(
                view.on_input(&mut app, input).unwrap(),
                InputDisposition::Unchanged
            );
        }
        assert_eq!(app.state.focused, Some(original));
        let open_label = crate::localization::text(Locale::EnUs, "files.pointer.open").unwrap();
        let mut canvas = OverlayCanvas::default();
        view.draw_pointer_controls(&mut canvas, &app, 320, 200, Locale::EnUs);
        assert!(!canvas.texts.iter().any(|label| label == open_label));
        assert_eq!(
            view.on_input(&mut app, click(1, true, 110, 60)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(app.state.focused, Some(app.state.entries[3].id));
        assert_eq!(view.resource_scroll(), Some(3));
        view.draw_pointer_controls(&mut canvas, &app, 320, 200, Locale::EnUs);
        assert!(canvas.texts.iter().any(|label| label == open_label));
        let mut japanese = OverlayCanvas::default();
        view.draw_pointer_controls(&mut japanese, &app, 320, 200, Locale::JaJp);
        for key in [
            "files.pointer.open",
            "files.pointer.rename",
            "files.pointer.move",
            "files.pointer.copy",
        ] {
            assert!(japanese
                .texts
                .iter()
                .any(|caption| Some(caption.as_str())
                    == crate::localization::text(Locale::JaJp, key)));
        }
        let press = |view: &mut OwnerView, app: &mut FilesApp, code| {
            let button = view
                .pointer_controls
                .iter()
                .find(|(key, _)| *key == code)
                .unwrap_or_else(|| panic!("missing visible Files control {code}"))
                .1;
            view.on_input(app, click(1, true, button.x as u16, button.y as u16))
                .unwrap()
        };
        for (code, name) in [(19, "row-3"), (50, ""), (46, "")] {
            assert_eq!(
                press(&mut view, &mut app, code),
                InputDisposition::StateChanged
            );
            assert_eq!(view.name_input(), Some((name, false)));
            view.draw_pointer_controls(&mut canvas, &app, 320, 200, Locale::EnUs);
            assert_eq!(
                press(&mut view, &mut app, 1),
                InputDisposition::StateChanged
            );
            assert!(view.name_input().is_none());
            view.resource_scroll = Some(3);
            view.draw_pointer_controls(&mut canvas, &app, 320, 200, Locale::EnUs);
        }
        assert!(view.pointer_controls.iter().any(|(code, _)| *code == 32));
        assert!(view.pointer_controls.iter().any(|(code, _)| *code == 111));
        let new = view
            .pointer_controls
            .iter()
            .find(|(code, _)| *code == 49)
            .unwrap()
            .1;
        assert_eq!(
            view.on_input(&mut app, click(1, true, new.x as u16, new.y as u16))
                .unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(view.name_input(), Some(("", false)));
    }

    #[test]
    fn wheel_scrolls_the_drawn_resources_without_changing_selection() {
        let (stream, _owner) = UnixStream::pair().unwrap();
        let mut view = OwnerView::new(stream);
        let mut app = FilesApp::new(Location::root());
        let mut provider = InMemoryProvider::new();
        for index in 0..8 {
            provider
                .insert_file(&Location::parse(&format!("row-{index}")).unwrap(), b"x")
                .unwrap();
        }
        let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]);
        app.state.entries = FilesService::new(provider, rights)
            .list(&Location::root())
            .unwrap();
        let selected = app.state.entries[0].id;
        app.state.select(selected, false).unwrap();
        view.panes_bounds = Some(FilesCanvasRect::new(0, 0, 320, 110));
        let wheel = |x, vertical| SurfaceInputEvent {
            kind: SurfaceInputKind::PointerWheel {
                x,
                y: 60,
                horizontal: 0,
                vertical,
            },
            ..key_input(0)
        };
        assert_eq!(
            view.on_input(&mut app, wheel(10, -120)).unwrap(),
            InputDisposition::Unchanged
        );
        assert_eq!(
            view.on_input(&mut app, wheel(110, -60)).unwrap(),
            InputDisposition::Unchanged
        );
        for x in [10, 110] {
            let motion = SurfaceInputEvent {
                kind: SurfaceInputKind::PointerMotion { x, y: 60 },
                ..key_input(0)
            };
            assert_eq!(
                view.on_input(&mut app, motion).unwrap(),
                InputDisposition::Unchanged
            );
        }
        assert_eq!(
            view.on_input(&mut app, wheel(110, -60)).unwrap(),
            InputDisposition::Unchanged
        );
        assert_eq!(
            view.on_input(&mut app, wheel(110, -60)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(view.resource_scroll, Some(3));
        assert_eq!(app.state.focused, Some(selected));
        let mut canvas = OverlayCanvas::default();
        crate::canvas::draw_three_pane_at(
            &mut canvas,
            view.panes_bounds.unwrap(),
            &app.state.layout(),
            "",
            Locale::EnUs,
            view.resource_scroll(),
        );
        assert!(canvas.texts.iter().any(|text| text.ends_with("row-3")));

        assert_eq!(
            view.on_input(&mut app, wheel(110, 120)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(view.resource_scroll, Some(0));
        assert_eq!(
            view.on_input(&mut app, wheel(110, 60)).unwrap(),
            InputDisposition::Unchanged
        );
        assert_eq!(
            view.on_input(&mut app, wheel(110, -120)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(view.resource_scroll, Some(3));

        assert_eq!(
            view.on_input(&mut app, wheel(110, -32768)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(view.resource_scroll, Some(5));
        assert_eq!(
            view.on_input(&mut app, wheel(110, -60)).unwrap(),
            InputDisposition::Unchanged
        );
        assert_eq!(
            view.on_input(&mut app, wheel(110, 120)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(view.resource_scroll, Some(2));
    }

    #[test]
    fn preview_overlay_leaves_height_for_the_focused_resource_row() {
        let (client, _owner) = UnixStream::pair().unwrap();
        let mut view = OwnerView::new(client);
        view.preview = (0..8).map(|index| format!("preview-{index}")).collect();
        let mut canvas = OverlayCanvas::default();

        let top = view.draw_overlay(&mut canvas, 320, 104, Locale::EnUs);

        assert!(
            top >= 67,
            "preview overlay starts at {top}, leaving too little height for a focused row"
        );
        assert_eq!(canvas.fills[0].y, top);
        assert_eq!(
            canvas
                .texts
                .iter()
                .filter(|line| line.starts_with("preview-"))
                .count(),
            1
        );
        assert!(canvas.texts.iter().any(|line| line == "preview-0"));
        assert!(!canvas.texts.iter().any(|line| line == "preview-1"));
    }

    #[test]
    fn passive_preview_is_not_drawn_when_it_cannot_preserve_the_focused_row() {
        let (client, _owner) = UnixStream::pair().unwrap();
        let mut view = OwnerView::new(client);
        view.preview = vec!["preview-0".into(), "preview-1".into()];
        let mut canvas = OverlayCanvas::default();

        let top = view.draw_overlay(&mut canvas, 320, 80, Locale::EnUs);

        assert_eq!(top, 80);
        assert!(canvas.fills.is_empty());
        assert!(canvas.texts.is_empty());
    }

    #[test]
    fn trash_overlay_keeps_the_selected_row_visible_in_a_limited_height() {
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let request = read_message(&mut owner, MAX_REQUEST).unwrap();
            assert!(matches!(request, Request::List { trash: true, .. }));
            owner
                .write_all(
                    &encode_message(&Reply::TrashListed { entries: vec![] }, MAX_REPLY).unwrap(),
                )
                .unwrap();
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        assert_eq!(
            view.on_input(&mut app, key_input(20)).unwrap(),
            InputDisposition::StateChanged
        );
        server.join().unwrap();
        view.trash = (0..8)
            .map(|index| TrashEntry {
                id: crate::ResourceId(index + 1),
                original_location: Location::parse(&format!("deleted-{index}")).unwrap(),
                kind: crate::EntryKind::File,
                size_bytes: Some(1),
                deleted_at: index as i64,
            })
            .collect();
        for _ in 0..4 {
            assert_eq!(
                view.on_input(&mut app, key_input(108)).unwrap(),
                InputDisposition::StateChanged
            );
        }
        let mut canvas = OverlayCanvas::default();

        let top = view.draw_overlay(&mut canvas, 320, 104, Locale::EnUs);

        assert!(top >= MIN_PANE_HEIGHT_WITH_FOCUSED_ROW);
        assert!(
            canvas.texts.iter().any(|line| line == "> deleted-4"),
            "the selected trash row disappeared: {:?}",
            canvas.texts
        );
        assert_eq!(
            canvas
                .texts
                .iter()
                .filter(|line| line.contains("deleted-"))
                .count(),
            1
        );
        assert_eq!(view.trash_pointer_rows.len(), 1);
        let (id, bounds) = view.trash_pointer_rows[0];
        assert_eq!(id, crate::ResourceId(5));
        assert_eq!((bounds.x, bounds.y, bounds.height), (6, top + 14, 12));

        // A denied restore may leave the user in the trash. The warning
        // must not take away the rows needed to choose another item.
        view.rejected = true;
        canvas.texts.clear();
        view.draw_overlay(&mut canvas, 320, 180, Locale::EnUs);
        // The warning wraps onto as many rows as it needs at this width.
        assert!(canvas
            .texts
            .join(" ")
            .contains(crate::localization::text(Locale::EnUs, "files.error.permission").unwrap()));
        assert!(view.trash_pointer_rows.len() > 1);
        let (first_id, first_row) = view.trash_pointer_rows[0];
        assert_ne!(first_id, id);
        let click = |button, pressed| SurfaceInputEvent {
            kind: SurfaceInputKind::PointerButton {
                button,
                pressed,
                x: first_row.x as u16,
                y: first_row.y as u16,
            },
            ..key_input(0)
        };
        for event in [click(2, true), click(1, false)] {
            assert_eq!(
                view.on_input(&mut app, event).unwrap(),
                InputDisposition::Unchanged
            );
            assert_eq!(view.keys.trash_selection(&view.trash), Some(id));
        }
        assert_eq!(
            view.on_input(&mut app, click(1, true)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(view.keys.trash_selection(&view.trash), Some(first_id));
        assert!(!view.rejected);
        view.rejected = true;

        view.draw_overlay(&mut canvas, 320, 180, Locale::EnUs);
        let (_, row) = view.trash_pointer_rows[0];
        let wheel = |x, vertical| SurfaceInputEvent {
            kind: SurfaceInputKind::PointerWheel {
                x,
                y: row.y as u16,
                horizontal: 0,
                vertical,
            },
            ..key_input(0)
        };
        assert_eq!(
            view.on_input(&mut app, wheel(0, -120)).unwrap(),
            InputDisposition::Unchanged
        );
        assert_eq!(view.keys.trash_selection(&view.trash), Some(first_id));
        assert_eq!(
            view.on_input(&mut app, wheel(row.x as u16, -60)).unwrap(),
            InputDisposition::Unchanged
        );
        for x in [0, row.x as u16] {
            let motion = SurfaceInputEvent {
                kind: SurfaceInputKind::PointerMotion { x, y: row.y as u16 },
                ..key_input(0)
            };
            assert_eq!(
                view.on_input(&mut app, motion).unwrap(),
                InputDisposition::Unchanged
            );
        }
        assert_eq!(
            view.on_input(&mut app, wheel(row.x as u16, -60)).unwrap(),
            InputDisposition::Unchanged
        );
        assert_eq!(view.keys.trash_selection(&view.trash), Some(first_id));
        assert_eq!(
            view.on_input(&mut app, wheel(row.x as u16, -60)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(
            view.keys.trash_selection(&view.trash),
            Some(crate::ResourceId(4))
        );
        assert!(!view.rejected);

        view.keys.begin_restore_as(
            id,
            Location::root(),
            &FileName::parse("restore.txt").unwrap(),
        );
        view.draw_overlay(&mut canvas, 320, 104, Locale::EnUs);
        assert!(
            view.trash_pointer_rows.is_empty(),
            "the name editor covered the old trash row"
        );
    }

    #[test]
    fn files_name_editor_resets_shift_and_stops_batching_on_new_focus() {
        let (client, _owner) = UnixStream::pair().unwrap();
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        let press = |code, focus_generation| SurfaceInputEvent {
            focus_generation,
            ..key_input(code)
        };

        view.on_input(&mut app, press(49, 1)).unwrap(); // Open the new-folder editor.
        view.on_input(&mut app, press(42, 1)).unwrap(); // Left Shift stays held.
        assert!(view.accepts_waiting_name_input(&press(30, 1)));
        view.on_input(&mut app, press(30, 1)).unwrap();
        assert_eq!(view.name_input(), Some(("A", false)));

        let first_new_focus = press(18, 2);
        assert!(!view.accepts_waiting_name_input(&first_new_focus));
        view.on_input(&mut app, first_new_focus).unwrap();
        assert_eq!(view.name_input(), Some(("Ae", false)));

        view.on_input(&mut app, press(54, 2)).unwrap(); // New Right Shift applies.
        assert!(view.accepts_waiting_name_input(&press(49, 2)));
        view.on_input(&mut app, press(49, 2)).unwrap();
        assert_eq!(view.name_input(), Some(("AeN", false)));
    }

    #[test]
    fn active_name_editor_keeps_its_input_line_visible_at_low_height() {
        let (client, _owner) = UnixStream::pair().unwrap();
        let mut view = OwnerView::new(client);
        view.keys.begin_restore_as(
            crate::ResourceId(1),
            Location::root(),
            &FileName::parse("restore.txt").unwrap(),
        );
        let mut canvas = OverlayCanvas::default();

        let top = view.draw_overlay(&mut canvas, 320, 84, Locale::EnUs);

        assert!(top >= 0);
        assert!(canvas.texts.iter().any(|line| line == "restore.txt"));
        assert!(canvas.fills[0].height <= 28);
    }

    #[test]
    fn pointer_pages_use_owner_cursors_from_any_visible_row() {
        let mut provider = InMemoryProvider::new();
        for index in 0..70 {
            provider
                .insert_file(&Location::parse(&format!("item-{index:03}")).unwrap(), b"x")
                .unwrap();
        }
        let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]);
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            for _ in 0..3 {
                let request = read_message(&mut owner, MAX_REQUEST).unwrap();
                let reply = dispatch(&mut service, request);
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        view.refresh(&mut app, Location::root()).unwrap();
        let select_page = |view: &mut OwnerView, app: &mut FilesApp, code| {
            let target = view
                .pointer_controls
                .iter()
                .find(|(key, _)| *key == code)
                .unwrap()
                .1;
            view.on_input(
                app,
                SurfaceInputEvent {
                    kind: SurfaceInputKind::PointerButton {
                        button: 1,
                        pressed: true,
                        x: target.x as u16,
                        y: target.y as u16,
                    },
                    ..key_input(0)
                },
            )
            .unwrap()
        };
        let mut canvas = OverlayCanvas::default();
        view.draw_pointer_controls(&mut canvas, &app, 320, 200, Locale::EnUs);
        assert!(canvas.texts.iter().any(|text| text == "Next"));
        assert_eq!(
            select_page(&mut view, &mut app, POINTER_NEXT_PAGE),
            InputDisposition::StateChanged
        );
        assert_eq!(app.state.entries.first().unwrap().name.as_str(), "item-064");
        assert_eq!(
            app.state.focused,
            app.state.entries.first().map(|entry| entry.id)
        );
        assert_eq!(
            select_page(&mut view, &mut app, POINTER_NEXT_PAGE),
            InputDisposition::Unchanged
        );
        let mut canvas = OverlayCanvas::default();
        view.draw_pointer_controls(&mut canvas, &app, 320, 200, Locale::EnUs);
        assert!(canvas.texts.iter().any(|text| text == "Prev"));
        assert_eq!(
            select_page(&mut view, &mut app, POINTER_PREVIOUS_PAGE),
            InputDisposition::StateChanged
        );
        assert_eq!(app.state.entries.first().unwrap().name.as_str(), "item-000");
        assert_eq!(
            app.state.focused,
            app.state.entries.last().map(|entry| entry.id)
        );
        server.join().unwrap();
    }

    #[test]
    fn reconciliation_reply_is_not_permission_denied_and_locks_operations_until_close() {
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let request = read_message::<Request>(&mut owner, MAX_REQUEST).unwrap();
            assert!(matches!(request, Request::Trash { .. }));
            owner
                .write_all(&encode_message(&Reply::ReconciliationRequired, MAX_REPLY).unwrap())
                .unwrap();
        });

        let mut view = OwnerView::new(client);
        let error = view
            .request(Request::Trash {
                resource: Reference {
                    location: "document.txt".into(),
                    id: "00000000000000000000000000000001".into(),
                },
            })
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(view.reconciliation_required);
        assert!(!view.rejected);

        assert_eq!(
            view.on_input(&mut FilesApp::new(Location::root()), key_input(111))
                .unwrap(),
            InputDisposition::Unchanged
        );
        assert_eq!(
            view.on_input(
                &mut FilesApp::new(Location::root()),
                key_input(crate::key_input::ESC)
            )
            .unwrap(),
            InputDisposition::Close
        );
        let app = FilesApp::new(Location::root());
        let mut canvas = OverlayCanvas::default();
        view.draw_pointer_controls(&mut canvas, &app, 320, 200, Locale::EnUs);
        let [(crate::key_input::ESC, bounds)] = view.pointer_controls.as_slice() else {
            panic!("only the close control may be shown during reconciliation");
        };
        assert_eq!(
            view.on_input(&mut FilesApp::new(Location::root()), pointer_input(*bounds))
                .unwrap(),
            InputDisposition::Close
        );
        server.join().unwrap();
    }

    #[test]
    fn owner_view_loads_directory_pages_on_navigation_and_escape_stops_at_the_current_page() {
        let mut provider = InMemoryProvider::new();
        for index in 0..130 {
            provider
                .insert_file(&Location::parse(&format!("item-{index:03}")).unwrap(), b"x")
                .unwrap();
        }
        let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]);
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            for _ in 0..4 {
                let request = read_message(&mut owner, MAX_REQUEST).unwrap();
                let reply = dispatch(&mut service, request);
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
        });

        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        view.refresh(&mut app, Location::root()).unwrap();
        assert_eq!(app.state.entries.len(), crate::DIRECTORY_PAGE_SIZE);
        assert_eq!(app.state.entries.first().unwrap().name.as_str(), "item-000");

        let last = app.state.entries.last().unwrap().id;
        app.state.select(last, false).unwrap();
        assert_eq!(
            view.on_input(&mut app, key_input(108)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(app.state.entries.first().unwrap().name.as_str(), "item-064");

        let last = app.state.entries.last().unwrap().id;
        app.state.select(last, false).unwrap();
        assert_eq!(
            view.on_input(&mut app, key_input(108)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(app.state.entries.len(), 2);
        assert_eq!(app.state.entries.first().unwrap().name.as_str(), "item-128");
        assert!(!view.has_next_page);
        assert!(view.has_previous_page);

        let first = app.state.entries.first().unwrap().id;
        app.state.select(first, false).unwrap();
        assert_eq!(
            view.on_input(&mut app, key_input(103)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(app.state.entries.first().unwrap().name.as_str(), "item-064");
        assert_eq!(
            view.on_input(&mut app, key_input(1)).unwrap(),
            InputDisposition::Close
        );
        server.join().unwrap();
    }

    #[test]
    fn rejected_page_clears_the_cached_listing_and_shows_permission_feedback() {
        let mut provider = InMemoryProvider::new();
        for index in 0..=crate::DIRECTORY_PAGE_SIZE {
            let item = Location::parse(&format!("item-{index:03}")).unwrap();
            provider.insert_file(&item, b"x").unwrap();
        }
        let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]);
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            let initial = read_message(&mut owner, MAX_REQUEST).unwrap();
            let first = dispatch(&mut service, initial);
            owner
                .write_all(&encode_message(&first, MAX_REPLY).unwrap())
                .unwrap();
            let next = read_message::<Request>(&mut owner, MAX_REQUEST).unwrap();
            assert!(matches!(next, Request::List { after: Some(_), .. }));
            owner
                .write_all(&encode_message(&Reply::Rejected, MAX_REPLY).unwrap())
                .unwrap();
        });

        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        view.refresh(&mut app, Location::root()).unwrap();
        app.state
            .select(app.state.entries.last().unwrap().id, false)
            .unwrap();
        assert_eq!(
            view.on_input(&mut app, key_input(108)).unwrap(),
            InputDisposition::StateChanged
        );
        assert!(app.state.entries.is_empty());
        assert_eq!(app.state.focused, None);
        let mut canvas = OverlayCanvas::default();
        view.draw_overlay(&mut canvas, 320, 160, Locale::EnUs);
        let message = crate::localization::text(Locale::EnUs, "files.error.permission").unwrap();
        assert!(canvas.texts.join(" ").contains(message));
        assert_eq!(
            view.on_input(&mut app, key_input(108)).unwrap(),
            InputDisposition::Unchanged
        );
        server.join().unwrap();
    }

    #[test]
    fn owner_view_reloads_the_first_page_if_the_next_page_has_disappeared() {
        use crate::FilesystemProvider;

        let mut provider = InMemoryProvider::new();
        for index in 0..=crate::DIRECTORY_PAGE_SIZE {
            provider
                .insert_file(&Location::parse(&format!("item-{index:03}")).unwrap(), b"x")
                .unwrap();
        }
        let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]);
        let (client, mut owner) = UnixStream::pair().unwrap();
        let timeout = Some(std::time::Duration::from_secs(2));
        owner.set_read_timeout(timeout).unwrap();
        client.set_read_timeout(timeout).unwrap();
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            for index in 0..3 {
                let request = read_message(&mut owner, MAX_REQUEST).unwrap();
                let Request::List { after, before, .. } = &request else {
                    panic!("expected a directory listing");
                };
                assert_eq!(after.is_some(), index == 1);
                assert!(before.is_none());
                if index == 1 {
                    let tail = Location::parse(&format!("item-{:03}", crate::DIRECTORY_PAGE_SIZE))
                        .unwrap();
                    service.provider_mut().trash(&tail).unwrap();
                }
                let reply = dispatch(&mut service, request);
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        view.refresh(&mut app, Location::root()).unwrap();
        assert!(view.has_next_page);
        let edge = app.state.entries.last().unwrap().id;
        app.state.select(edge, false).unwrap();

        assert_eq!(
            view.on_input(&mut app, key_input(108)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(app.state.entries.len(), crate::DIRECTORY_PAGE_SIZE);
        assert_eq!(app.state.focused, Some(app.state.entries[0].id));
        assert!(!view.has_previous_page);
        assert!(!view.has_next_page);
        server.join().unwrap();
    }

    #[test]
    fn owner_view_stops_after_a_single_refetch_of_a_now_empty_directory() {
        use crate::owner_channel::PageCursor;

        let (client, mut owner) = UnixStream::pair().unwrap();
        let timeout = Some(std::time::Duration::from_secs(2));
        owner.set_read_timeout(timeout).unwrap();
        client.set_read_timeout(timeout).unwrap();
        let server = thread::spawn(move || {
            for paginated in [true, false] {
                let request = read_message(&mut owner, MAX_REQUEST).unwrap();
                let Request::List {
                    directory,
                    after,
                    before,
                    ..
                } = request
                else {
                    panic!("expected a directory listing");
                };
                assert_eq!(directory, "archive");
                assert!(after.is_none());
                assert_eq!(before.is_some(), paginated);
                let reply = Reply::Listed {
                    entries: Vec::new(),
                    has_previous: false,
                    has_next: false,
                };
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        let archive = Location::parse("archive").unwrap();
        view.load_page(
            &mut app,
            archive.clone(),
            None,
            Some(PageCursor {
                folder: false,
                name: "old.txt".into(),
            }),
            Some(true),
        )
        .unwrap();
        assert_eq!(app.state.location, archive);
        assert_eq!(app.state.load_state, ViewLoadState::Empty);
        assert_eq!(app.state.focused, None);
        assert!(!view.has_previous_page);
        assert!(!view.has_next_page);
        server.join().unwrap();
    }

    #[test]
    fn duplicate_key_creates_and_focuses_a_copy_through_the_owner_channel() {
        assert_duplicate_through_owner(|_, _| key_input(32));
    }

    #[test]
    fn duplicate_button_creates_and_focuses_a_copy_through_the_owner_channel() {
        assert_duplicate_through_owner(|view, app| {
            view.set_panes_bounds(FilesCanvasRect::new(0, 0, 320, 110));
            let mut canvas = OverlayCanvas::default();
            view.draw_pointer_controls(&mut canvas, app, 320, 200, Locale::JaJp);
            assert!(canvas.texts.iter().any(|text| text == "複製"));
            let (_, target) = view
                .pointer_controls
                .iter()
                .find(|(code, _)| *code == 32)
                .unwrap();
            SurfaceInputEvent {
                kind: SurfaceInputKind::PointerButton {
                    button: 1,
                    pressed: true,
                    x: target.x as u16,
                    y: target.y as u16,
                },
                ..key_input(0)
            }
        });
    }

    fn assert_duplicate_through_owner(
        input: impl FnOnce(&mut OwnerView, &FilesApp) -> SurfaceInputEvent,
    ) {
        let mut provider = InMemoryProvider::new();
        provider
            .insert_file(&Location::parse("document.txt").unwrap(), b"body")
            .unwrap();
        let rights = CapabilitySet::from_grants(
            [
                CapabilityRight::Enumerate,
                CapabilityRight::Read,
                CapabilityRight::Create,
            ]
            .into_iter()
            .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            let first = read_message(&mut owner, MAX_REQUEST).unwrap();
            assert!(matches!(first, Request::List { trash: false, .. }));
            let reply = dispatch(&mut service, first);
            owner
                .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                .unwrap();

            let duplicate = read_message(&mut owner, MAX_REQUEST).unwrap();
            assert!(
                matches!(&duplicate, Request::Duplicate { resource } if resource.location == "document.txt")
            );
            let reply = dispatch(&mut service, duplicate);
            owner
                .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                .unwrap();

            let refresh = read_message(&mut owner, MAX_REQUEST).unwrap();
            assert!(matches!(refresh, Request::List { trash: false, .. }));
            let reply = dispatch(&mut service, refresh);
            owner
                .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                .unwrap();
            service
        });

        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        view.refresh(&mut app, Location::root()).unwrap();
        let source = app.state.entries[0].id;
        app.state.select(source, false).unwrap();

        let event = input(&mut view, &app);
        assert_eq!(
            view.on_input(&mut app, event).unwrap(),
            InputDisposition::StateChanged
        );
        let copy = app
            .state
            .entries
            .iter()
            .find(|entry| entry.name.as_str() == "document copy.txt")
            .expect("duplicate was not returned to the product view");
        assert_ne!(copy.id, source);
        assert_eq!(app.state.focused, Some(copy.id));
        let mut service = server.join().unwrap();
        let original = app
            .state
            .entries
            .iter()
            .find(|entry| entry.id == source)
            .unwrap();
        for entry in [original, copy] {
            assert_eq!(
                service.open_file(entry, crate::Actor::User).unwrap().0,
                b"body"
            );
        }
    }

    #[test]
    fn moving_by_keyboard_reopens_the_same_resource_through_the_owner() {
        let archive = Location::parse("archive").unwrap();
        let document = Location::parse("document.txt").unwrap();
        let mut provider = InMemoryProvider::new();
        provider.insert_folder(&archive).unwrap();
        provider.insert_file(&document, b"move fixture").unwrap();
        let rights = CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(document.clone(), CapabilityRight::Read),
            CapabilityGrant::allow(document, CapabilityRight::Move),
            CapabilityGrant::allow(archive.clone(), CapabilityRight::Create),
            CapabilityGrant::allow(
                Location::parse("archive/document.txt").unwrap(),
                CapabilityRight::Read,
            ),
        ]);
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            for _ in 0..5 {
                let request = read_message(&mut owner, MAX_REQUEST).unwrap();
                let reply = dispatch(&mut service, request);
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
        });

        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        view.refresh(&mut app, Location::root()).unwrap();
        let folder = app.state.entries[0].id;
        let source = app.state.entries[1].id;
        app.state.select(source, false).unwrap();
        view.on_input(&mut app, key_input(50)).unwrap(); // M
        for code in [30, 19, 46, 35, 23, 47, 18] {
            view.on_input(&mut app, key_input(code)).unwrap(); // archive
        }
        assert_eq!(view.name_input(), Some(("archive", false)));
        view.on_input(&mut app, key_input(28)).unwrap(); // Enter
        assert_eq!(app.state.entries.len(), 1);
        assert!(app.state.selected.is_empty());

        app.state.select(folder, false).unwrap();
        view.on_input(&mut app, key_input(28)).unwrap();
        assert_eq!(app.state.location, archive);
        assert_eq!(app.state.entries[0].id, source);
        app.state.select(source, false).unwrap();
        view.on_input(&mut app, key_input(28)).unwrap();
        assert_eq!(view.preview, ["move fixture"]);
        server.join().unwrap();
    }

    #[test]
    fn files_search_draws_only_owner_results_and_clears_them_after_denial() {
        let mut provider = InMemoryProvider::new();
        let visible = Location::parse("report").unwrap();
        provider.insert_file(&visible, b"unsearchable body").unwrap();
        provider
            .insert_file(&Location::parse("secret-report").unwrap(), b"")
            .unwrap();
        let rights = CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(visible, CapabilityRight::Read),
        ]);
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            for granted in [true, false] {
                let Request::Search { query } = read_message(&mut owner, MAX_REQUEST).unwrap()
                else {
                    panic!("Files search request");
                };
                assert_eq!(query, "r");
                let reply = crate::owner_channel::dispatch_search(&mut service, &query, &mut || {
                    if granted {
                        Ok(())
                    } else {
                        Err(io::ErrorKind::PermissionDenied.into())
                    }
                });
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        draw_and_press(&mut view, &mut app, crate::key_input::F3);
        view.on_input(&mut app, key_input(19)).unwrap();
        draw_and_press(&mut view, &mut app, 28);

        let mut canvas = OverlayCanvas::default();
        view.draw_overlay(&mut canvas, 320, 200, Locale::EnUs);
        assert!(canvas.texts.iter().any(|text| text == "report"));
        assert!(!canvas.texts.iter().any(|text| text.contains("secret")));
        assert!(app.state.selected.is_empty());

        for code in [crate::key_input::F3, 19, 28] {
            view.on_input(&mut app, key_input(code)).unwrap();
        }
        let mut canvas = OverlayCanvas::default();
        view.draw_overlay(&mut canvas, 320, 200, Locale::JaJp);
        assert!(view.rejected);
        assert!(!canvas.texts.iter().any(|text| text.contains("report")));
        server.join().unwrap();
    }

    #[test]
    fn home_selected_file_uses_one_parameterless_request_and_never_previews_a_denied_entry() {
        for granted in [false, true] {
            let (client, mut owner) = UnixStream::pair().unwrap();
            let server = thread::spawn(move || {
                assert!(matches!(
                    read_message(&mut owner, MAX_REQUEST).unwrap(),
                    Request::OpenHomeItem
                ));
                let reply = if granted {
                    Reply::HomeFileOpened {
                        name: "report.txt".into(),
                        contents: b"exact preview".to_vec(),
                    }
                } else {
                    Reply::Rejected
                };
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
                assert!(matches!(
                    read_message(&mut owner, MAX_REQUEST).unwrap(),
                    Request::List { ref directory, .. } if directory.is_empty()
                ));
                let root = Reply::Listed { entries: Vec::new(), has_previous: false, has_next: false };
                owner.write_all(&encode_message(&root, MAX_REPLY).unwrap()).unwrap();
            });
            let mut view = OwnerView::new(client);
            let mut app = FilesApp::new(Location::root());
            view.open_home_item(&mut app).unwrap();
            let mut canvas = OverlayCanvas::default();
            view.draw_overlay(&mut canvas, 320, 200, Locale::EnUs);
            for label in ["report.txt", "exact preview"] {
                assert_eq!(canvas.texts.iter().any(|text| text == label), granted);
            }
            assert_eq!(view.rejected, !granted);
            server.join().unwrap();
        }
    }

    #[test]
    fn home_selected_folder_uses_the_verified_first_page_without_reopening_the_path() {
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            assert!(matches!(
                read_message(&mut owner, MAX_REQUEST).unwrap(),
                Request::OpenHomeItem
            ));
            let page = Reply::HomeFolderOpened {
                directory: "projects".into(),
                entries: vec![crate::owner_channel::Entry {
                    id: ResourceId(4).to_string(),
                    name: "original.txt".into(),
                    parent: "projects".into(),
                    kind: crate::owner_channel::Kind::File,
                    size: Some(4),
                }],
                has_next: true,
            };
            owner
                .write_all(&encode_message(&page, MAX_REPLY).unwrap())
                .unwrap();
            owner
                .set_read_timeout(Some(std::time::Duration::from_secs(1)))
                .unwrap();
            assert!(read_message::<Request>(&mut owner, MAX_REQUEST).is_err());
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        view.open_home_item(&mut app).unwrap();
        assert_eq!(
            app.state.entries[0].child_location().as_str(),
            "projects/original.txt"
        );
        assert!(view.has_next_page);
        drop(view);
        server.join().unwrap();
    }

    #[test]
    fn search_result_preview_reads_the_selected_owner_reference_and_clears_denial() {
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            for (filename, id, reply) in [
                (
                    "nested/second-report",
                    2,
                    Reply::Read {
                        contents: b"second report".to_vec(),
                    },
                ),
                ("reports/…", 1, Reply::Rejected),
            ] {
                let Request::Search { query } = read_message(&mut owner, MAX_REQUEST).unwrap()
                else {
                    panic!("expected the search query");
                };
                assert_eq!(query, "r");
                let make_entry =
                    |id: ResourceId, name: &str, parent: &str| crate::owner_channel::Entry {
                        id: id.to_string(),
                        name: name.into(),
                        parent: parent.into(),
                        kind: crate::owner_channel::Kind::File,
                        size: Some(0),
                    };
                let entries = if id == 1 {
                    vec![make_entry(ResourceId(1), "…", "reports")]
                } else {
                    vec![
                        make_entry(ResourceId(1), "first-report", ""),
                        make_entry(ResourceId(2), "second-report", "nested"),
                    ]
                };
                let hits = Reply::SearchResults { entries };
                owner
                    .write_all(&encode_message(&hits, MAX_REPLY).unwrap())
                    .unwrap();
                let Request::Read { resource } = read_message(&mut owner, MAX_REQUEST).unwrap()
                else {
                    panic!("expected Read for the selected search result");
                };
                assert_eq!(resource.location, filename);
                assert_eq!(resource.id, ResourceId(id).to_string());
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        let mut canvas = OverlayCanvas::default();
        for code in [crate::key_input::F3, 19, ENTER] {
            view.on_input(&mut app, key_input(code)).unwrap();
        }
        view.draw_overlay(&mut canvas, 320, 200, Locale::EnUs);
        assert_eq!(
            view.on_input(&mut app, key_input(ENTER)).unwrap(),
            InputDisposition::Unchanged,
            "submitting the search must not also start a read"
        );
        view.on_input(&mut app, key_input(DOWN)).unwrap();
        assert_eq!(view.search_focus, Some(0));
        view.on_input(&mut app, key_input(DOWN)).unwrap();
        assert_eq!(view.search_focus, Some(1));
        for width in [13, 17] {
            let top = view.draw_overlay(&mut canvas, width, 200, Locale::EnUs);
            assert!(view.search_rows.is_empty());
            let row = FilesCanvasRect::new(6, top + 14, width - 12, OVERLAY_LINE_HEIGHT);
            assert_eq!(
                view.on_input(&mut app, pointer_input(row)).unwrap(),
                InputDisposition::Unchanged
            );
            for code in [DOWN, ENTER] {
                assert_eq!(
                    view.on_input(&mut app, key_input(code)).unwrap(),
                    InputDisposition::Unchanged
                );
            }
        }
        // The root file has text at this width. The nested hit shows only its
        // parent path, so it is still unavailable to pointer and keyboard focus.
        view.draw_overlay(&mut canvas, 67, 200, Locale::EnUs);
        assert_eq!(
            view.search_rows
                .iter()
                .map(|(index, _)| *index)
                .collect::<Vec<_>>(),
            [0]
        );
        view.draw_overlay(&mut canvas, 320, 70, Locale::EnUs);
        assert_eq!(
            view.on_input(&mut app, key_input(ENTER)).unwrap(),
            InputDisposition::Unchanged
        );
        view.draw_overlay(&mut canvas, 320, 200, Locale::EnUs);
        view.on_input(&mut app, key_input(UP)).unwrap();
        assert_eq!(view.search_focus, Some(1));
        view.on_input(&mut app, key_input(UP)).unwrap();
        assert_eq!(view.search_focus, Some(0));
        let (_, second_row) = view.search_rows[1];
        view.on_input(&mut app, pointer_input(second_row)).unwrap();
        view.on_input(&mut app, key_input(KEYPAD_ENTER)).unwrap();
        assert_eq!(view.preview, ["second report"]);
        assert!(app.state.selected.is_empty());

        for code in [crate::key_input::F3, 19, ENTER] {
            view.on_input(&mut app, key_input(code)).unwrap();
        }
        view.draw_overlay(&mut canvas, 320, 200, Locale::JaJp);
        view.on_input(&mut app, key_input(DOWN)).unwrap();
        view.on_input(&mut app, key_input(ENTER)).unwrap();
        assert!(view.rejected);
        assert!(view.preview.is_empty());
        assert!(view.search_results.is_none());
        assert!(app.state.selected.is_empty());
        server.join().unwrap();
    }

    #[test]
    fn search_results_scroll_past_the_visible_window_and_open_the_selected_entry() {
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            assert!(matches!(
                read_message::<Request>(&mut owner, MAX_REQUEST).unwrap(),
                Request::Search { query } if query == "r"
            ));
            let entries = (0..12)
                .map(|index| crate::owner_channel::Entry {
                    id: ResourceId(index + 1).to_string(),
                    name: format!("result-{index:02}.txt"),
                    parent: String::new(),
                    kind: crate::owner_channel::Kind::File,
                    size: Some(1),
                })
                .collect();
            owner
                .write_all(&encode_message(&Reply::SearchResults { entries }, MAX_REPLY).unwrap())
                .unwrap();
            owner
                .set_read_timeout(Some(std::time::Duration::from_secs(1)))
                .unwrap();
            let Request::Read { resource } = read_message(&mut owner, MAX_REQUEST).unwrap() else {
                panic!("expected Read for the eighth search result");
            };
            assert_eq!(resource.id, ResourceId(8).to_string());
            assert_eq!(resource.location, "result-07.txt");
            owner
                .write_all(
                    &encode_message(
                        &Reply::Read {
                            contents: b"selected result".to_vec(),
                        },
                        MAX_REPLY,
                    )
                    .unwrap(),
                )
                .unwrap();
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        let mut canvas = OverlayCanvas::default();
        for code in [crate::key_input::F3, 19, ENTER] {
            view.on_input(&mut app, key_input(code)).unwrap();
        }
        view.draw_overlay(&mut canvas, 320, 200, Locale::EnUs);
        let visible = view.search_rows.len();
        assert!(visible > 0 && visible < 12);
        for _ in 0..=visible {
            view.on_input(&mut app, key_input(DOWN)).unwrap();
        }
        assert_eq!(view.search_focus, Some(visible));
        view.draw_overlay(&mut canvas, 320, 200, Locale::EnUs);
        assert!(view.search_rows.iter().any(|(index, _)| *index == visible));
        let bounds = view.search_scroll_bounds.unwrap();
        let wheel = SurfaceInputEvent {
            kind: SurfaceInputKind::PointerWheel {
                x: (bounds.x + 1) as u16,
                y: (bounds.y + 1) as u16,
                horizontal: 0,
                vertical: -120,
            },
            ..key_input(0)
        };
        assert_eq!(
            view.on_input(&mut app, wheel).unwrap(),
            InputDisposition::StateChanged
        );
        view.draw_overlay(&mut canvas, 320, 200, Locale::EnUs);
        assert!(view.search_start > 1);
        assert!(view.search_rows.iter().any(|(index, _)| *index == visible));
        view.on_input(&mut app, key_input(ENTER)).unwrap();
        assert_eq!(view.preview, ["selected result"]);
        server.join().unwrap();
    }

    #[test]
    fn search_down_reveals_the_next_selectable_result_after_clipped_rows() {
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            assert!(matches!(
                read_message::<Request>(&mut owner, MAX_REQUEST).unwrap(),
                Request::Search { query } if query == "r"
            ));
            let entries = (0..12)
                .map(|index| crate::owner_channel::Entry {
                    id: ResourceId(index + 1).to_string(),
                    name: if index == 11 {
                        "result-11.txt".into()
                    } else {
                        format!("result-{index:02}.txt")
                    },
                    parent: if index == 11 {
                        String::new()
                    } else {
                        "a".repeat(180)
                    },
                    kind: crate::owner_channel::Kind::File,
                    size: Some(1),
                })
                .collect();
            owner
                .write_all(&encode_message(&Reply::SearchResults { entries }, MAX_REPLY).unwrap())
                .unwrap();
            let Request::Read { resource } = read_message(&mut owner, MAX_REQUEST).unwrap() else {
                panic!("expected Read for the only selectable search result");
            };
            assert_eq!(resource.id, ResourceId(12).to_string());
            assert_eq!(resource.location, "result-11.txt");
            owner
                .write_all(
                    &encode_message(
                        &Reply::Read {
                            contents: b"later selectable result".to_vec(),
                        },
                        MAX_REPLY,
                    )
                    .unwrap(),
                )
                .unwrap();
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        let mut canvas = OverlayCanvas::default();
        for code in [crate::key_input::F3, 19, ENTER] {
            view.on_input(&mut app, key_input(code)).unwrap();
        }
        view.draw_overlay(&mut canvas, 320, 200, Locale::EnUs);
        assert!(view.search_rows.is_empty());
        view.draw_pointer_controls(&mut canvas, &app, 320, 200, Locale::EnUs);
        assert!(view.pointer_controls.iter().any(|(code, _)| *code == DOWN));

        assert_eq!(
            view.on_input(&mut app, key_input(DOWN)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(view.search_focus, Some(11));
        assert!(view.search_start > 0);
        view.draw_overlay(&mut canvas, 320, 200, Locale::EnUs);
        assert_eq!(
            view.search_rows
                .iter()
                .map(|(index, _)| *index)
                .collect::<Vec<_>>(),
            [11]
        );
        view.on_input(&mut app, key_input(ENTER)).unwrap();
        assert_eq!(view.preview, ["later selectable result"]);
        server.join().unwrap();
    }

    #[test]
    fn search_results_release_shift_before_same_generation_requery() {
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            assert!(matches!(
                read_message::<Request>(&mut owner, MAX_REQUEST).unwrap(),
                Request::Search { query } if query == "R"
            ));
            let result = crate::owner_channel::Entry {
                id: ResourceId(1).to_string(),
                name: "result.txt".into(),
                parent: String::new(),
                kind: crate::owner_channel::Kind::File,
                size: Some(1),
            };
            owner
                .write_all(
                    &encode_message(
                        &Reply::SearchResults {
                            entries: vec![result],
                        },
                        MAX_REPLY,
                    )
                    .unwrap(),
                )
                .unwrap();
            assert!(matches!(
                read_message::<Request>(&mut owner, MAX_REQUEST).unwrap(),
                Request::Search { query } if query == "r"
            ));
            owner
                .write_all(
                    &encode_message(
                        &Reply::SearchResults {
                            entries: Vec::new(),
                        },
                        MAX_REPLY,
                    )
                    .unwrap(),
                )
                .unwrap();
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        for input in [
            key_input(crate::key_input::F3),
            key_input_state(42, true),
            key_input(19),
            key_input(ENTER),
        ] {
            view.on_input(&mut app, input).unwrap();
        }
        let mut canvas = OverlayCanvas::default();
        view.draw_overlay(&mut canvas, 320, 200, Locale::EnUs);
        assert_eq!(
            view.on_input(&mut app, key_input_state(42, false)).unwrap(),
            InputDisposition::Unchanged
        );
        assert_eq!(
            view.on_input(&mut app, key_input(111)).unwrap(),
            InputDisposition::Unchanged,
            "the search modal still blocks file operations"
        );
        for code in [ESC, crate::key_input::F3, 19, ENTER] {
            view.on_input(&mut app, key_input(code)).unwrap();
        }
        assert_eq!(view.search_results, Some(Vec::new()));
        server.join().unwrap();
    }

    #[test]
    fn search_results_consume_background_file_operation_keys() {
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            assert!(matches!(
                read_message::<Request>(&mut owner, MAX_REQUEST).unwrap(),
                Request::Search { query } if query == "r"
            ));
            let result = crate::owner_channel::Entry {
                id: ResourceId(1).to_string(),
                name: "result.txt".into(),
                parent: String::new(),
                kind: crate::owner_channel::Kind::File,
                size: Some(1),
            };
            owner
                .write_all(
                    &encode_message(
                        &Reply::SearchResults {
                            entries: vec![result],
                        },
                        MAX_REPLY,
                    )
                    .unwrap(),
                )
                .unwrap();
            owner
                .set_read_timeout(Some(std::time::Duration::from_millis(250)))
                .unwrap();
            match read_message::<Request>(&mut owner, MAX_REQUEST) {
                Ok(request) => {
                    owner
                        .write_all(&encode_message(&Reply::Rejected, MAX_REPLY).unwrap())
                        .unwrap();
                    Some(request)
                }
                Err(_) => None,
            }
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        let background = FileEntry {
            id: ResourceId(900),
            name: FileName::parse("background.txt").unwrap(),
            location: Location::root(),
            kind: EntryKind::File,
            size_bytes: Some(1),
            created_at: None,
            modified_at: None,
            tags: Vec::new(),
            availability: crate::EntryAvailability::Available,
        };
        app.state.entries = vec![background.clone()];
        app.state.focused = Some(background.id);
        app.state.selected.insert(background.id);
        for code in [crate::key_input::F3, 19, ENTER] {
            view.on_input(&mut app, key_input(code)).unwrap();
        }
        let mut canvas = OverlayCanvas::default();
        view.draw_overlay(&mut canvas, 320, 200, Locale::EnUs);

        assert_eq!(
            view.on_input(&mut app, key_input(111)).unwrap(),
            InputDisposition::Unchanged
        );
        assert!(view.search_results.is_some());
        assert_eq!(app.state.focused, Some(background.id));
        assert!(app.state.selected.contains(&background.id));
        assert!(server.join().unwrap().is_none());
    }

    #[test]
    fn dismissing_empty_search_results_returns_to_the_file_list() {
        let (client, _owner) = UnixStream::pair().unwrap();
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        let mut canvas = OverlayCanvas::default();
        view.search_results = Some(Vec::new());
        assert_eq!(
            view.on_input(&mut app, key_input(ESC)).unwrap(),
            InputDisposition::StateChanged
        );
        assert!(view.search_results.is_none());

        view.search_results = Some(Vec::new());
        view.draw_pointer_controls(&mut canvas, &app, 220, 200, Locale::JaJp);
        let [(ESC, back)] = view.pointer_controls.as_slice() else {
            panic!("compact search overlay must show Back");
        };
        assert_eq!(
            view.on_input(&mut app, pointer_input(*back)).unwrap(),
            InputDisposition::StateChanged
        );
        assert!(view.search_results.is_none());
        assert_eq!(
            view.on_input(&mut app, key_input(ESC)).unwrap(),
            InputDisposition::Close
        );
    }

    #[test]
    fn copy_to_a_folder_with_the_same_name_reports_a_conflict_on_the_surface() {
        let mut provider = InMemoryProvider::new();
        provider
            .insert_folder(&Location::parse("archive").unwrap())
            .unwrap();
        provider
            .insert_file(&Location::parse("document.txt").unwrap(), b"source")
            .unwrap();
        provider
            .insert_file(
                &Location::parse("archive/document.txt").unwrap(),
                b"existing",
            )
            .unwrap();
        let rights = CapabilitySet::from_grants(
            [
                CapabilityRight::Enumerate,
                CapabilityRight::Read,
                CapabilityRight::Create,
            ]
            .into_iter()
            .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            for index in 0..2 {
                let request = read_message(&mut owner, MAX_REQUEST).unwrap();
                if index == 0 {
                    assert!(matches!(request, Request::List { trash: false, .. }));
                } else {
                    assert!(matches!(
                        &request,
                        Request::Copy {
                            destination,
                            name,
                            ..
                        } if destination == "archive" && name == "document.txt"
                    ));
                }
                let reply = dispatch(&mut service, request);
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
        });

        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        view.refresh(&mut app, Location::root()).unwrap();
        let source = app
            .state
            .entries
            .iter()
            .find(|entry| entry.name.as_str() == "document.txt")
            .unwrap()
            .id;
        app.state.select(source, false).unwrap();

        view.apply(
            &mut app,
            BrokeredFilesKeyAction::CopyTo(Location::parse("archive").unwrap()),
        )
        .unwrap();
        assert!(view.copy_conflict);
        let mut canvas = OverlayCanvas::default();
        view.draw_overlay(&mut canvas, 320, 160, Locale::EnUs);
        assert!(canvas.texts.iter().any(|line| {
            line == crate::localization::text(Locale::EnUs, "files.error.conflict").unwrap()
        }));
        server.join().unwrap();
    }

    #[test]
    fn rejected_trash_refresh_discards_the_previous_rows() {
        use crate::FilesystemProvider;

        let mut provider = InMemoryProvider::new();
        let path = Location::parse("report.txt").unwrap();
        provider.insert_file(&path, b"trash fixture").unwrap();
        let trashed = provider.trash(&path).unwrap();
        let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]);
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            let first = read_message(&mut owner, MAX_REQUEST).unwrap();
            let listed = dispatch(&mut service, first);
            owner
                .write_all(&encode_message(&listed, MAX_REPLY).unwrap())
                .unwrap();
            let next = read_message::<Request>(&mut owner, MAX_REQUEST).unwrap();
            assert!(matches!(next, Request::List { trash: true, .. }));
            owner
                .write_all(&encode_message(&Reply::Rejected, MAX_REPLY).unwrap())
                .unwrap();
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        view.on_input(&mut app, key_input(20)).unwrap(); // T
        assert_eq!(view.trash[0].id, trashed.id);
        view.on_input(&mut app, key_input(1)).unwrap(); // Escape
        view.on_input(&mut app, key_input(20)).unwrap();
        assert!(view.rejected);
        assert!(view.trash.is_empty());
        assert_eq!(
            view.on_input(&mut app, key_input(28)).unwrap(),
            InputDisposition::Unchanged
        );
        server.join().unwrap();
    }

    #[test]
    fn completed_restore_is_not_left_selectable_when_folder_readback_is_rejected() {
        use crate::FilesystemProvider;

        let mut provider = InMemoryProvider::new();
        let path = Location::parse("report.txt").unwrap();
        provider.insert_file(&path, b"restore fixture").unwrap();
        let trashed = provider.trash(&path).unwrap();
        let rights = CapabilitySet::from_grants(
            [CapabilityRight::Enumerate, CapabilityRight::Restore]
                .into_iter()
                .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            for _ in 0..2 {
                let request = read_message(&mut owner, MAX_REQUEST).unwrap();
                let reply = dispatch(&mut service, request);
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
            let readback = read_message::<Request>(&mut owner, MAX_REQUEST).unwrap();
            assert!(matches!(readback, Request::List { trash: false, .. }));
            owner
                .write_all(&encode_message(&Reply::Rejected, MAX_REPLY).unwrap())
                .unwrap();
            let provider = service.provider_mut();
            assert_eq!(provider.metadata(&path).unwrap().id, trashed.id);
            assert_eq!(provider.read_file(&path, 64).unwrap(), b"restore fixture");
            assert!(provider.list_trash().unwrap().is_empty());
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        view.on_input(&mut app, key_input(20)).unwrap(); // T
        assert_eq!(view.trash[0].id, trashed.id);
        view.on_input(&mut app, key_input(28)).unwrap(); // Enter
        assert!(view.rejected);
        assert!(view.trash.is_empty());
        assert_eq!(
            view.on_input(&mut app, key_input(28)).unwrap(),
            InputDisposition::Unchanged
        );
        server.join().unwrap();
    }

    #[test]
    fn files_pointer_restores_the_drawn_trash_selection_through_the_owner() {
        use crate::FilesystemProvider;

        let mut provider = InMemoryProvider::new();
        let first = Location::parse("first.txt").unwrap();
        let second = Location::parse("second.txt").unwrap();
        provider.insert_file(&first, b"stay in trash").unwrap();
        provider.insert_file(&second, b"restore this").unwrap();
        let first = provider.trash(&first).unwrap();
        let second = provider.trash(&second).unwrap();
        let rights = CapabilitySet::from_grants(
            [
                CapabilityRight::Enumerate,
                CapabilityRight::Read,
                CapabilityRight::Restore,
            ]
            .into_iter()
            .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut service = FilesService::new(provider, rights);
            for index in 0..5 {
                let request = read_message(&mut owner, MAX_REQUEST).unwrap();
                match index {
                    0 | 3 => assert!(matches!(request, Request::List { trash: false, .. })),
                    1 | 4 => assert!(matches!(request, Request::List { trash: true, .. })),
                    2 => assert!(matches!(
                        &request,
                        Request::Restore { trash_id, destination: None, name: None }
                            if trash_id == &second.id.to_string()
                    )),
                    _ => unreachable!(),
                }
                let reply = dispatch(&mut service, request);
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
            service
        });

        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        view.refresh(&mut app, Location::root()).unwrap();
        assert_eq!(
            draw_and_press(&mut view, &mut app, 20),
            InputDisposition::StateChanged
        );
        let mut canvas = OverlayCanvas::default();
        view.draw_overlay(&mut canvas, 320, 180, Locale::JaJp);
        let target = view
            .trash_pointer_rows
            .iter()
            .find(|(id, _)| *id == second.id)
            .unwrap()
            .1;
        view.on_input(&mut app, pointer_input(target)).unwrap();
        assert_eq!(view.keys.trash_selection(&view.trash), Some(second.id));
        assert_eq!(
            draw_and_press(&mut view, &mut app, 28),
            InputDisposition::StateChanged
        );
        assert_eq!(
            view.trash.iter().map(|item| item.id).collect::<Vec<_>>(),
            [first.id]
        );
        let [restored] = app.state.entries.as_slice() else {
            panic!("expected only the selected file to be restored");
        };
        assert_eq!(restored.id, second.id);
        assert_eq!(
            server
                .join()
                .unwrap()
                .open_file(restored, crate::Actor::User)
                .unwrap()
                .0,
            b"restore this"
        );
    }

    #[test]
    fn files_pointer_keeps_back_but_removes_restore_when_trash_becomes_empty() {
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let request = read_message(&mut owner, MAX_REQUEST).unwrap();
            assert!(matches!(request, Request::List { trash: true, .. }));
            let reply = Reply::TrashListed { entries: vec![] };
            owner
                .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                .unwrap();
        });
        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        assert_eq!(
            draw_and_press(&mut view, &mut app, 20),
            InputDisposition::StateChanged
        );
        server.join().unwrap();
        view.trash.push(TrashEntry {
            id: crate::ResourceId(1),
            original_location: Location::parse("restored.txt").unwrap(),
            kind: crate::EntryKind::File,
            size_bytes: Some(1),
            deleted_at: 0,
        });
        let mut canvas = OverlayCanvas::default();
        view.draw_pointer_controls(&mut canvas, &app, 320, 200, Locale::JaJp);
        let former_restore = view
            .pointer_controls
            .iter()
            .find(|(code, _)| *code == 28)
            .unwrap()
            .1;

        view.trash.clear();
        let mut canvas = OverlayCanvas::default();
        view.draw_pointer_controls(&mut canvas, &app, 320, 200, Locale::JaJp);
        assert_eq!(
            view.pointer_controls
                .iter()
                .map(|(code, _)| *code)
                .collect::<Vec<_>>(),
            [1]
        );
        assert_eq!(
            canvas.texts,
            [crate::localization::text(Locale::JaJp, "files.pointer.back").unwrap()]
        );
        assert_eq!(
            view.on_input(&mut app, pointer_input(former_restore))
                .unwrap(),
            InputDisposition::Unchanged
        );
        assert!(view.keys.in_trash());
        assert_eq!(
            draw_and_press(&mut view, &mut app, 1),
            InputDisposition::StateChanged
        );
        assert!(!view.keys.in_trash());
    }

    #[test]
    fn typed_restore_conflict_resolves_with_an_alternate_name_and_the_original_id() {
        assert_restore_conflict(|view, app, code| view.on_input(app, key_input(code)).unwrap());
    }

    #[test]
    fn pointer_restore_conflict_keeps_the_alternate_name_editor_available() {
        assert_restore_conflict(draw_and_press);
    }

    fn assert_restore_conflict(
        press: impl Fn(&mut OwnerView, &mut FilesApp, u16) -> InputDisposition,
    ) {
        use crate::FilesystemProvider;
        use std::fs;

        struct TestDirectory(PathBuf);
        impl Drop for TestDirectory {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let root = std::env::temp_dir().join(format!(
            "nagi-files-owner-restore-fallback-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("archive")).unwrap();
        fs::write(root.join("archive/report.txt"), b"old").unwrap();
        let mut setup = crate::SandboxProvider::new(&root).unwrap();
        let trashed = setup
            .trash(&Location::parse("archive/report.txt").unwrap())
            .unwrap();
        drop(setup);
        fs::remove_dir(root.join("archive")).unwrap();
        fs::write(root.join("report.txt"), b"current").unwrap();
        let root = TestDirectory(root);
        let server_root = root.0.clone();
        let rights = CapabilitySet::from_grants(
            [CapabilityRight::Enumerate, CapabilityRight::Restore]
                .into_iter()
                .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let (client, mut owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut service =
                FilesService::new(crate::SandboxProvider::new(server_root).unwrap(), rights);
            for index in 0..7 {
                let request = read_message(&mut owner, MAX_REQUEST).unwrap();
                if index == 3 {
                    assert!(matches!(
                        &request,
                        Request::Restore {
                            destination: Some(destination),
                            name: Some(name),
                            ..
                        } if destination.is_empty() && name == "report.txt"
                    ));
                }
                if index == 4 {
                    assert!(matches!(
                        &request,
                        Request::Restore {
                            destination: Some(destination),
                            name: Some(name),
                            ..
                        } if destination.is_empty() && name == "new.txt"
                    ));
                }
                let reply = dispatch(&mut service, request);
                owner
                    .write_all(&encode_message(&reply, MAX_REPLY).unwrap())
                    .unwrap();
            }
        });

        let mut view = OwnerView::new(client);
        let mut app = FilesApp::new(Location::root());
        view.refresh(&mut app, Location::root()).unwrap();
        assert_eq!(
            press(&mut view, &mut app, 20),
            InputDisposition::StateChanged
        );
        assert_eq!(
            press(&mut view, &mut app, 28),
            InputDisposition::StateChanged
        );
        assert!(view.keys.in_trash());
        assert_eq!(view.keys.name_input(), Some(("report.txt", false)));
        assert!(view.restore_conflict);
        assert_eq!(view.trash[0].id, trashed.id);
        assert_eq!(
            press(&mut view, &mut app, 28),
            InputDisposition::StateChanged
        );
        assert!(view.restore_conflict);
        assert_eq!(view.keys.name_input(), Some(("report.txt", false)));
        assert_eq!(view.trash[0].id, trashed.id);
        for _ in 0.."report.txt".len() {
            view.on_input(&mut app, key_input(14)).unwrap(); // Backspace
        }
        for code in [49, 18, 17, 52, 20, 45, 20] {
            view.on_input(&mut app, key_input(code)).unwrap(); // new.txt
        }
        assert_eq!(view.name_input(), Some(("new.txt", false)));
        press(&mut view, &mut app, 28);
        assert!(!view.restore_conflict);
        assert!(view.trash.is_empty());
        assert!(app
            .state
            .entries
            .iter()
            .any(|entry| entry.id == trashed.id && entry.name.as_str() == "new.txt"));
        assert_eq!(fs::read(root.0.join("report.txt")).unwrap(), b"current");
        assert_eq!(fs::read(root.0.join("new.txt")).unwrap(), b"old");
        server.join().unwrap();
    }
}
