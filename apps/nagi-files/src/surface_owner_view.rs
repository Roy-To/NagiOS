//! Files view state driven by the exclusively assigned PID 1 connection.

use std::{io, os::unix::net::UnixStream};

use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind};
use nagi_ui::{ColorRole, TypeRole};

use crate::key_input::{FilesKeyAction, FilesKeys};
use crate::localization::Locale;
use crate::owner_channel::{exchange, Reference, Reply, Request};
use crate::{FilesApp, FilesCanvas, FilesCanvasRect, Location, TrashEntry, ViewLoadState};

use super::InputDisposition;

pub(super) struct OwnerView {
    channel: UnixStream,
    keys: FilesKeys,
    trash: Vec<TrashEntry>,
    preview: Vec<String>,
    rejected: bool,
}

impl OwnerView {
    pub(super) fn new(channel: UnixStream) -> Self {
        Self {
            channel,
            keys: FilesKeys::for_brokered_view(),
            trash: Vec::new(),
            preview: Vec::new(),
            rejected: false,
        }
    }

    pub(super) fn refresh(&mut self, app: &mut FilesApp, directory: Location) -> io::Result<()> {
        let request = Request::List {
            directory: directory.as_str().to_owned(),
            trash: false,
        };
        let Reply::Listed { entries } = self.request(request)? else {
            return Err(unexpected());
        };
        let entries = entries
            .into_iter()
            .map(|entry| entry.into_file())
            .collect::<io::Result<Vec<_>>>()?;
        app.state.navigate_to(directory);
        app.state.load_state = if entries.is_empty() {
            ViewLoadState::Empty
        } else {
            ViewLoadState::Ready
        };
        app.state.entries = entries;
        Ok(())
    }

    fn request(&mut self, request: Request) -> io::Result<Reply> {
        match exchange(&mut self.channel, &request)? {
            Reply::Rejected => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            reply => Ok(reply),
        }
    }

    pub(super) fn on_input(
        &mut self,
        app: &mut FilesApp,
        input: SurfaceInputEvent,
    ) -> io::Result<InputDisposition> {
        let SurfaceInputKind::Key { code, pressed } = input.kind else {
            return Ok(InputDisposition::Unchanged);
        };
        let input = nagi_abi::InputEvent {
            event_type: nagi_abi::INPUT_EVENT_KEY,
            code,
            value: i32::from(pressed),
        };
        let action = self.keys.on_event(input, &app.state, &self.trash);
        if action == FilesKeyAction::Ignored {
            return Ok(InputDisposition::Unchanged);
        }
        if action == FilesKeyAction::Close {
            return Ok(InputDisposition::Close);
        }
        self.preview.clear();
        self.rejected = false;
        if let Err(error) = self.apply(app, action) {
            if error.kind() != io::ErrorKind::PermissionDenied {
                return Err(error);
            }
            self.rejected = true;
        }
        Ok(InputDisposition::StateChanged)
    }

    fn apply(&mut self, app: &mut FilesApp, action: FilesKeyAction) -> io::Result<()> {
        use FilesKeyAction::*;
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
            Ignored | Close | Redraw => return Ok(()),
            Select(id) => return app.state.select(id, false).map_err(|_| unexpected()),
            OpenFolder(location) => return self.refresh(app, location),
            Parent => {
                let parent = app.state.location.parent().unwrap_or_else(Location::root);
                return self.refresh(app, parent);
            }
            RejectSymlink | RestoreAs(..) => {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            OpenFile => {
                let Reply::Read { contents } = self.request(Request::Read {
                    resource: reference()?,
                })?
                else {
                    return Err(unexpected());
                };
                self.preview = String::from_utf8_lossy(&contents)
                    .lines()
                    .take(7)
                    .map(|line| {
                        line.chars()
                            .filter(|character| !character.is_control())
                            .take(100)
                            .collect()
                    })
                    .collect();
                return Ok(());
            }
            CreateFolder(name) => Request::Create {
                parent: app.state.location.as_str().to_owned(),
                name: name.as_str().to_owned(),
            },
            Rename(name) => Request::Rename {
                resource: reference()?,
                name: name.as_str().to_owned(),
            },
            MoveTo(destination) => Request::Move {
                resource: reference()?,
                destination: destination.as_str().to_owned(),
                name: focused.ok_or_else(unexpected)?.name.as_str().to_owned(),
            },
            Trash => Request::Trash {
                resource: reference()?,
            },
            ShowTrash => return self.refresh_trash(),
            Restore(id) => {
                if !matches!(
                    self.request(Request::Restore {
                        trash_id: id.to_string()
                    })?,
                    Reply::Changed { .. }
                ) {
                    return Err(unexpected());
                }
                let directory = app.state.location.clone();
                self.refresh(app, directory)?;
                return self.refresh_trash();
            }
        };
        if !matches!(
            self.request(request)?,
            Reply::Changed { .. } | Reply::Trashed { .. }
        ) {
            return Err(unexpected());
        }
        self.refresh(app, app.state.location.clone())
    }

    fn refresh_trash(&mut self) -> io::Result<()> {
        let Reply::TrashListed { entries } = self.request(Request::List {
            directory: String::new(),
            trash: true,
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

    pub(super) fn draw_overlay(
        &self,
        canvas: &mut impl FilesCanvas,
        width: i32,
        height: i32,
        locale: Locale,
    ) {
        let (caption, lines) = if let Some((name, invalid)) = self.keys.name_input() {
            let caption = if invalid {
                "files.error.invalid_name"
            } else if self.keys.choosing_destination() {
                "files.owner.move_destination"
            } else {
                "files.owner.name"
            };
            (caption, vec![name.to_owned()])
        } else if self.rejected {
            ("files.error.permission", Vec::new())
        } else if self.keys.in_trash() {
            let selected = self.keys.trash_selection(&self.trash);
            let focus = self
                .trash
                .iter()
                .position(|entry| Some(entry.id) == selected)
                .unwrap_or(0);
            let lines = self
                .trash
                .iter()
                .skip(focus.saturating_sub(6))
                .take(7)
                .map(|entry| {
                    let mark = if Some(entry.id) == selected { ">" } else { " " };
                    format!("{mark} {}", entry.original_location.as_str())
                })
                .collect();
            ("files.owner.trash", lines)
        } else if !self.preview.is_empty() {
            ("files.owner.preview", self.preview.clone())
        } else {
            ("files.owner.shortcuts", Vec::new())
        };
        let caption = crate::localization::text(locale, caption).unwrap_or_default();
        let top = (height - 16 - 12 * lines.len() as i32).max(0);
        canvas.fill_rect(
            FilesCanvasRect::new(0, top, width, height - top),
            ColorRole::Canvas,
        );
        canvas.text(
            FilesCanvasRect::new(6, top + 2, width - 12, 12),
            caption,
            TypeRole::Caption,
            ColorRole::TextSecondary,
        );
        for (index, line) in lines.iter().enumerate() {
            canvas.text(
                FilesCanvasRect::new(6, top + 14 + 12 * index as i32, width - 12, 12),
                line,
                TypeRole::Caption,
                ColorRole::TextSecondary,
            );
        }
    }
}

fn unexpected() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}
