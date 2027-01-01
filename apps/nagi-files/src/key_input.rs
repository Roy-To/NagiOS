//! Files keyboard mapping shared by the owner-backed views. Key codes are Linux evdev values.

use crate::{EntryKind, FileName, FilesViewState, Location, ResourceId, TrashEntry};
use nagi_abi::{InputEvent, INPUT_EVENT_KEY};

pub(super) const ESC: u16 = 1;
const BACKSPACE: u16 = 14;
pub(super) const ENTER: u16 = 28;
pub(super) const KEYPAD_ENTER: u16 = 96;
const HOME: u16 = 102;
pub(super) const UP: u16 = 103;
const END: u16 = 107;
pub(super) const DOWN: u16 = 108;
const DELETE: u16 = 111;
const C: u16 = 46;
const D: u16 = 32;
const N: u16 = 49;
const M: u16 = 50;
const R: u16 = 19;
const F2: u16 = 60;
pub(super) const F3: u16 = 61;
const T: u16 = 20;
const NAME_LIMIT: usize = 255;

#[derive(Debug, Eq, PartialEq)]
pub enum FilesKeyAction {
    Ignored,
    Redraw,
    Select(ResourceId),
    OpenFolder(Location),
    OpenFile,
    RejectSymlink,
    Parent,
    CreateFolder(FileName),
    Rename(FileName),
    MoveTo(Location),
    Trash,
    ShowTrash,
    Restore(ResourceId),
    RestoreAs(ResourceId, Location, FileName),
    Close,
}

/// Actions accepted only by the owner-backed product view.
///
/// `FilesKeyAction` is shared with the legacy PID 1 console and therefore keeps
/// its existing public variants. Copy and duplicate are exposed only through
/// the brokered surface.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum BrokeredFilesKeyAction {
    Shared(FilesKeyAction),
    CopyTo(Location),
    Duplicate,
    Search(String),
    RequestPermanentDelete(ResourceId),
}

#[derive(Debug)]
enum Purpose {
    Create,
    Rename,
    Move,
    Copy,
    Search,
    RestoreAs(ResourceId, Location),
}

#[derive(Debug)]
struct NameEdit {
    purpose: Purpose,
    text: String,
    invalid: bool,
}

#[derive(Default, Debug)]
pub struct FilesKeys {
    in_trash: bool,
    allow_move: bool,
    trash_row: usize,
    left_shift: bool,
    right_shift: bool,
    name: Option<NameEdit>,
}

impl FilesKeys {
    pub fn for_brokered_view() -> Self {
        Self {
            allow_move: true,
            ..Self::default()
        }
    }

    pub fn choosing_destination(&self) -> bool {
        self.name
            .as_ref()
            .is_some_and(|edit| matches!(edit.purpose, Purpose::Move))
    }

    pub fn choosing_copy_destination(&self) -> bool {
        self.name
            .as_ref()
            .is_some_and(|edit| matches!(edit.purpose, Purpose::Copy))
    }

    pub(crate) fn choosing_search_query(&self) -> bool {
        self.name
            .as_ref()
            .is_some_and(|edit| matches!(edit.purpose, Purpose::Search))
    }

    pub fn in_trash(&self) -> bool {
        self.in_trash
    }

    pub fn name_input(&self) -> Option<(&str, bool)> {
        self.name
            .as_ref()
            .map(|edit| (edit.text.as_str(), edit.invalid))
    }

    pub(crate) fn clear_shift(&mut self) {
        self.left_shift = false;
        self.right_shift = false;
    }

    /// Whether an open name editor takes this key without submitting it.
    pub(crate) fn only_edits_name(&self, code: u16) -> bool {
        self.name.is_some()
            && (code == BACKSPACE
                || matches!(code, 42 | 54)
                || name_char(code, self.left_shift || self.right_shift).is_some())
    }

    pub fn begin_restore_as(&mut self, id: ResourceId, parent: Location, name: &FileName) {
        self.edit_name(Purpose::RestoreAs(id, parent), name.as_str());
    }

    pub fn on_event(
        &mut self,
        event: InputEvent,
        state: &FilesViewState,
        trash: &[TrashEntry],
    ) -> FilesKeyAction {
        match self.on_event_internal(event, state, trash, false) {
            BrokeredFilesKeyAction::Shared(action) => action,
            BrokeredFilesKeyAction::CopyTo(_)
            | BrokeredFilesKeyAction::Duplicate
            | BrokeredFilesKeyAction::Search(_)
            | BrokeredFilesKeyAction::RequestPermanentDelete(_) => {
                FilesKeyAction::Ignored
            }
        }
    }

    pub(crate) fn on_brokered_event(
        &mut self,
        event: InputEvent,
        state: &FilesViewState,
        trash: &[TrashEntry],
    ) -> BrokeredFilesKeyAction {
        self.on_event_internal(event, state, trash, true)
    }

    fn on_event_internal(
        &mut self,
        event: InputEvent,
        state: &FilesViewState,
        trash: &[TrashEntry],
        allow_brokered_actions: bool,
    ) -> BrokeredFilesKeyAction {
        use BrokeredFilesKeyAction::Shared;
        use FilesKeyAction as Public;
        if event.event_type != INPUT_EVENT_KEY {
            return Shared(Public::Ignored);
        }
        match event.code {
            42 => {
                self.left_shift = event.value != 0;
                return Shared(Public::Ignored);
            }
            54 => {
                self.right_shift = event.value != 0;
                return Shared(Public::Ignored);
            }
            _ => {}
        }
        let shift = self.left_shift || self.right_shift;
        let repeatable = matches!(event.code, UP | DOWN)
            || (self.name.is_some()
                && (event.code == BACKSPACE || name_char(event.code, shift).is_some()));
        if event.value != 1 && !(event.value == 2 && repeatable) {
            return Shared(Public::Ignored);
        }
        if self.name.is_some() {
            return self.edit_key(event.code, shift);
        }
        if self.in_trash {
            return match event.code {
                ESC | BACKSPACE | T => {
                    self.in_trash = false;
                    Shared(Public::Redraw)
                }
                UP | DOWN if !trash.is_empty() => {
                    self.trash_row = move_row(
                        Some(self.trash_row.min(trash.len() - 1)),
                        trash.len(),
                        event.code == DOWN,
                    );
                    Shared(Public::Redraw)
                }
                HOME | END if !trash.is_empty() => {
                    self.trash_row = edge_row(trash.len(), event.code == END);
                    Shared(Public::Redraw)
                }
                DELETE if allow_brokered_actions => self
                    .trash_selection(trash)
                    .map_or(
                        Shared(Public::Ignored),
                        BrokeredFilesKeyAction::RequestPermanentDelete,
                    ),
                ENTER | KEYPAD_ENTER => self
                    .trash_selection(trash)
                    .map_or(Shared(Public::Ignored), |id| Shared(Public::Restore(id))),
                _ => Shared(Public::Ignored),
            };
        }

        let focused = state
            .focused
            .and_then(|id| state.entries.iter().position(|entry| entry.id == id));
        let current = focused.and_then(|row| state.entries.get(row));
        match event.code {
            ESC => Shared(Public::Close),
            BACKSPACE if !state.location.is_root() => Shared(Public::Parent),
            UP | DOWN if !state.entries.is_empty() => {
                let index = move_row(focused, state.entries.len(), event.code == DOWN);
                Shared(Public::Select(state.entries[index].id))
            }
            HOME | END if !state.entries.is_empty() => Shared(Public::Select(
                state.entries[edge_row(state.entries.len(), event.code == END)].id,
            )),
            ENTER | KEYPAD_ENTER => match current {
                Some(entry) if entry.kind == EntryKind::Folder => {
                    Shared(Public::OpenFolder(entry.child_location()))
                }
                Some(entry) if entry.kind == EntryKind::Symlink => Shared(Public::RejectSymlink),
                Some(_) => Shared(Public::OpenFile),
                None => Shared(Public::Ignored),
            },
            N => {
                self.edit_name(Purpose::Create, "");
                Shared(Public::Redraw)
            }
            R | F2 => match current {
                Some(entry) => {
                    self.edit_name(Purpose::Rename, entry.name.as_str());
                    Shared(Public::Redraw)
                }
                None => Shared(Public::Ignored),
            },
            M if self.allow_move && current.is_some() => {
                self.edit_name(Purpose::Move, "");
                Shared(Public::Redraw)
            }
            C if allow_brokered_actions && current.is_some() => {
                self.edit_name(Purpose::Copy, "");
                Shared(Public::Redraw)
            }
            D if allow_brokered_actions && current.is_some() => BrokeredFilesKeyAction::Duplicate,
            F3 if allow_brokered_actions => {
                self.edit_name(Purpose::Search, "");
                Shared(Public::Redraw)
            }
            DELETE if current.is_some() => Shared(Public::Trash),
            T => {
                self.in_trash = true;
                self.trash_row = 0;
                Shared(Public::ShowTrash)
            }
            _ => Shared(Public::Ignored),
        }
    }

    pub fn trash_selection(&self, entries: &[TrashEntry]) -> Option<ResourceId> {
        entries
            .get(self.trash_row.min(entries.len().saturating_sub(1)))
            .map(|entry| entry.id)
    }

    pub(crate) fn select_trash(&mut self, entries: &[TrashEntry], id: ResourceId) -> bool {
        if !self.in_trash || self.name.is_some() || self.trash_selection(entries) == Some(id) {
            return false;
        }
        let Some(row) = entries.iter().position(|entry| entry.id == id) else {
            return false;
        };
        self.trash_row = row;
        true
    }

    fn edit_name(&mut self, purpose: Purpose, text: &str) {
        self.name = Some(NameEdit {
            purpose,
            text: text.to_owned(),
            invalid: false,
        });
    }

    fn edit_key(&mut self, code: u16, shift: bool) -> BrokeredFilesKeyAction {
        use BrokeredFilesKeyAction::Shared;
        use FilesKeyAction as Public;
        let Some(edit) = self.name.as_mut() else {
            return Shared(Public::Ignored);
        };
        match code {
            ESC => {
                self.name = None;
                Shared(Public::Redraw)
            }
            ENTER | KEYPAD_ENTER => {
                if matches!(edit.purpose, Purpose::Search) {
                    let query = edit.text.trim();
                    if query.is_empty() {
                        edit.invalid = true;
                        return Shared(Public::Redraw);
                    }
                    let query = query.to_owned();
                    self.name = None;
                    return BrokeredFilesKeyAction::Search(query);
                }
                if matches!(edit.purpose, Purpose::Move | Purpose::Copy) {
                    let Ok(destination) = Location::parse(&edit.text) else {
                        edit.invalid = true;
                        return Shared(Public::Redraw);
                    };
                    let copy = matches!(edit.purpose, Purpose::Copy);
                    self.name = None;
                    return if copy {
                        BrokeredFilesKeyAction::CopyTo(destination)
                    } else {
                        Shared(Public::MoveTo(destination))
                    };
                }
                let Ok(name) = FileName::parse(&edit.text) else {
                    edit.invalid = true;
                    return Shared(Public::Redraw);
                };
                match self.name.take().map(|edit| edit.purpose) {
                    Some(Purpose::Create) => Shared(Public::CreateFolder(name)),
                    Some(Purpose::Rename) => Shared(Public::Rename(name)),
                    Some(Purpose::RestoreAs(id, parent)) => {
                        Shared(Public::RestoreAs(id, parent, name))
                    }
                    Some(Purpose::Move | Purpose::Copy | Purpose::Search) | None => Shared(Public::Ignored),
                }
            }
            BACKSPACE => {
                edit.text.pop();
                edit.invalid = false;
                Shared(Public::Redraw)
            }
            _ => match name_char(code, shift) {
                Some(character) if edit.text.len() < NAME_LIMIT => {
                    edit.text.push(character);
                    edit.invalid = false;
                    Shared(Public::Redraw)
                }
                _ => Shared(Public::Ignored),
            },
        }
    }
}

fn move_row(current: Option<usize>, len: usize, down: bool) -> usize {
    match current {
        None => 0,
        Some(row) if down => (row + 1).min(len - 1),
        Some(row) => row.saturating_sub(1),
    }
}

fn edge_row(len: usize, last: bool) -> usize {
    if last {
        len - 1
    } else {
        0
    }
}

fn name_char(code: u16, shift: bool) -> Option<char> {
    let (keys, index) = match code {
        2..=11 => (
            if shift { b"!@#$%^&*()" } else { b"1234567890" }.as_slice(),
            code - 2,
        ),
        16..=25 => (b"qwertyuiop".as_slice(), code - 16),
        30..=38 => (b"asdfghjkl".as_slice(), code - 30),
        44..=50 => (b"zxcvbnm".as_slice(), code - 44),
        12 => return Some(if shift { '_' } else { '-' }),
        43 => return Some('\\'),
        52 => return Some('.'),
        53 => return Some('/'),
        57 => return Some(' '),
        _ => return None,
    };
    let character = char::from(keys[usize::from(index)]);
    Some(if shift {
        character.to_ascii_uppercase()
    } else {
        character
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EntryAvailability, FileEntry};

    fn event(code: u16, value: i32) -> InputEvent {
        InputEvent {
            event_type: INPUT_EVENT_KEY,
            code,
            value,
        }
    }

    fn state() -> FilesViewState {
        let mut state = FilesViewState::new(Location::root());
        for (id, name, kind) in [
            (1, "folder", EntryKind::Folder),
            (2, "file", EntryKind::File),
            (3, "link", EntryKind::Symlink),
        ] {
            state.entries.push(FileEntry {
                id: ResourceId(id),
                name: FileName::parse(name).unwrap(),
                location: Location::root(),
                kind,
                size_bytes: None,
                created_at: None,
                modified_at: None,
                tags: Vec::new(),
                availability: EntryAvailability::Available,
            });
        }
        state.focused = Some(ResourceId(1));
        state
    }

    #[test]
    fn browse_select_open_and_reject_symlinks() {
        let mut keys = FilesKeys::default();
        let mut state = state();
        assert_eq!(
            keys.on_event(event(103, 1), &state, &[]),
            FilesKeyAction::Select(ResourceId(1))
        );
        assert_eq!(
            keys.on_event(event(108, 1), &state, &[]),
            FilesKeyAction::Select(ResourceId(2))
        );
        state.focused = Some(ResourceId(2));
        assert_eq!(
            keys.on_event(event(28, 1), &state, &[]),
            FilesKeyAction::OpenFile
        );
        state.focused = Some(ResourceId(3));
        assert_eq!(
            keys.on_event(event(96, 1), &state, &[]),
            FilesKeyAction::RejectSymlink
        );
        state.focused = Some(ResourceId(1));
        assert_eq!(
            keys.on_event(event(28, 1), &state, &[]),
            FilesKeyAction::OpenFolder(Location::parse("folder").unwrap())
        );
    }

    #[test]
    fn duplicate_key_requires_a_selection_and_becomes_text_in_the_name_editor() {
        let mut keys = FilesKeys::default();
        let mut state = state();

        assert_eq!(
            keys.on_brokered_event(event(32, 1), &state, &[]),
            BrokeredFilesKeyAction::Duplicate
        );
        state.focused = None;
        assert_eq!(
            keys.on_brokered_event(event(32, 1), &state, &[]),
            BrokeredFilesKeyAction::Shared(FilesKeyAction::Ignored)
        );

        state.focused = Some(ResourceId(1));
        keys.on_event(event(N, 1), &state, &[]);
        assert_eq!(
            keys.on_brokered_event(event(32, 1), &state, &[]),
            BrokeredFilesKeyAction::Shared(FilesKeyAction::Redraw)
        );
        assert_eq!(keys.name_input(), Some(("d", false)));
    }

    #[test]
    fn copy_key_accepts_a_destination_folder_and_becomes_text_in_the_name_editor() {
        let mut keys = FilesKeys::default();
        let state = state();

        assert_eq!(
            keys.on_brokered_event(event(46, 1), &state, &[]),
            BrokeredFilesKeyAction::Shared(FilesKeyAction::Redraw)
        );
        for code in [30, 19, 46, 35, 23, 47, 18] {
            assert_eq!(
                keys.on_brokered_event(event(code, 1), &state, &[]),
                BrokeredFilesKeyAction::Shared(FilesKeyAction::Redraw)
            );
        }
        assert_eq!(keys.name_input(), Some(("archive", false)));
        assert_eq!(
            keys.on_brokered_event(event(28, 1), &state, &[]),
            BrokeredFilesKeyAction::CopyTo(Location::parse("archive").unwrap())
        );
    }

    #[test]
    fn legacy_console_keys_do_not_gain_copy_or_duplicate_actions() {
        let mut keys = FilesKeys::default();
        let state = state();

        assert_eq!(
            keys.on_event(event(C, 1), &state, &[]),
            FilesKeyAction::Ignored
        );
        assert_eq!(
            keys.on_event(event(D, 1), &state, &[]),
            FilesKeyAction::Ignored
        );
        assert_eq!(keys.name_input(), None);
    }

    #[test]
    fn name_entry_uses_filename_validation_and_requires_key_down() {
        let mut keys = FilesKeys::default();
        let state = FilesViewState::new(Location::root());
        assert_eq!(
            keys.on_event(event(N, 0), &state, &[]),
            FilesKeyAction::Ignored
        );
        assert_eq!(
            keys.on_event(event(N, 1), &state, &[]),
            FilesKeyAction::Redraw
        );
        keys.on_event(event(30, 1), &state, &[]); // a
        keys.on_event(event(53, 1), &state, &[]); // slash
        assert_eq!(
            keys.on_event(event(28, 1), &state, &[]),
            FilesKeyAction::Redraw
        );
        assert_eq!(keys.name_input().map(|(_, invalid)| invalid), Some(true));
        assert_eq!(
            keys.on_event(event(1, 1), &state, &[]),
            FilesKeyAction::Redraw
        );
        assert_eq!(keys.name_input(), None);
    }

    #[test]
    fn home_and_end_select_the_first_and_last_row() {
        let mut keys = FilesKeys::default();
        let mut state = state();
        assert_eq!(
            keys.on_event(event(107, 1), &state, &[]),
            FilesKeyAction::Select(ResourceId(3))
        );
        state.focused = Some(ResourceId(3));
        assert_eq!(
            keys.on_event(event(102, 1), &state, &[]),
            FilesKeyAction::Select(ResourceId(1))
        );
        let empty = FilesViewState::new(Location::root());
        for code in [102, 107] {
            assert_eq!(
                keys.on_event(event(code, 1), &empty, &[]),
                FilesKeyAction::Ignored
            );
        }

        // Name entry keeps the keys away from the list.
        keys.on_event(event(N, 1), &state, &[]);
        assert_eq!(
            keys.on_event(event(107, 1), &state, &[]),
            FilesKeyAction::Ignored
        );
    }

    #[test]
    fn home_and_end_move_within_the_trash_list() {
        let trash: Vec<_> = (1..=3)
            .map(|id| TrashEntry {
                id: ResourceId(id),
                original_location: Location::parse(&format!("old-{id}")).unwrap(),
                kind: EntryKind::File,
                size_bytes: None,
                deleted_at: 0,
            })
            .collect();
        let mut keys = FilesKeys::default();
        let state = state();
        keys.on_event(event(T, 1), &state, &trash);
        assert_eq!(
            keys.on_event(event(107, 1), &state, &trash),
            FilesKeyAction::Redraw
        );
        assert_eq!(keys.trash_selection(&trash), Some(ResourceId(3)));
        assert_eq!(
            keys.on_event(event(102, 1), &state, &trash),
            FilesKeyAction::Redraw
        );
        assert_eq!(keys.trash_selection(&trash), Some(ResourceId(1)));
    }
}
