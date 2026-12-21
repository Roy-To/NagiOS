//! Files view state driven by the exclusively assigned PID 1 connection.

use std::{io, os::unix::net::UnixStream};

use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind};
use nagi_ui::{ColorRole, TypeRole};

use crate::key_input::{FilesKeyAction, FilesKeys};
use crate::localization::Locale;
use crate::owner_channel::{exchange, Reference, Reply, Request};
use crate::{
    FileName, FilesApp, FilesCanvas, FilesCanvasRect, Location, TrashEntry, ViewLoadState,
};

use super::InputDisposition;

pub(super) struct OwnerView {
    channel: UnixStream,
    keys: FilesKeys,
    trash: Vec<TrashEntry>,
    preview: Vec<String>,
    rejected: bool,
    reconciliation_required: bool,
    restore_conflict: bool,
    has_previous_page: bool,
    has_next_page: bool,
}

impl OwnerView {
    pub(super) fn new(channel: UnixStream) -> Self {
        Self {
            channel,
            keys: FilesKeys::for_brokered_view(),
            trash: Vec::new(),
            preview: Vec::new(),
            rejected: false,
            reconciliation_required: false,
            restore_conflict: false,
            has_previous_page: false,
            has_next_page: false,
        }
    }

    pub(super) fn refresh(&mut self, app: &mut FilesApp, directory: Location) -> io::Result<()> {
        self.load_page(app, directory, None, None, None)
    }

    fn load_page(
        &mut self,
        app: &mut FilesApp,
        directory: Location,
        after: Option<crate::owner_channel::PageCursor>,
        before: Option<crate::owner_channel::PageCursor>,
        focus_last: Option<bool>,
    ) -> io::Result<()> {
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
                Err(io::Error::from(io::ErrorKind::Interrupted))
            }
            reply => Ok(reply),
        }
    }

    pub(super) fn on_input(
        &mut self,
        app: &mut FilesApp,
        input: SurfaceInputEvent,
    ) -> io::Result<InputDisposition> {
        if self.reconciliation_required {
            return Ok(reconciliation_input_disposition(&input.kind));
        }
        if let SurfaceInputKind::Key {
            code,
            pressed: true,
        } = &input.kind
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
                    let cursor = app
                        .state
                        .entries
                        .last()
                        .map(crate::owner_channel::PageCursor::from_file_entry)
                        .ok_or_else(unexpected)?;
                    self.preview.clear();
                    self.rejected = false;
                    self.restore_conflict = false;
                    self.load_page(
                        app,
                        app.state.location.clone(),
                        Some(cursor),
                        None,
                        Some(false),
                    )?;
                    return Ok(InputDisposition::StateChanged);
                }
                if *code == 103 && self.has_previous_page && focused_row == Some(0) {
                    let cursor = app
                        .state
                        .entries
                        .first()
                        .map(crate::owner_channel::PageCursor::from_file_entry)
                        .ok_or_else(unexpected)?;
                    self.preview.clear();
                    self.rejected = false;
                    self.restore_conflict = false;
                    self.load_page(
                        app,
                        app.state.location.clone(),
                        None,
                        Some(cursor),
                        Some(true),
                    )?;
                    return Ok(InputDisposition::StateChanged);
                }
            }
        }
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
            RejectSymlink => return Err(io::Error::from(io::ErrorKind::PermissionDenied)),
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
                match self.request(Request::Restore {
                    trash_id: id.to_string(),
                    destination: None,
                    name: None,
                })? {
                    Reply::Changed { .. } => {
                        let directory = app.state.location.clone();
                        self.refresh(app, directory)?;
                        return self.refresh_trash();
                    }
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
            RestoreAs(id, destination, name) => {
                let reply = self.request(Request::Restore {
                    trash_id: id.to_string(),
                    destination: Some(destination.as_str().to_owned()),
                    name: Some(name.as_str().to_owned()),
                })?;
                match reply {
                    Reply::Changed { .. } => {
                        let directory = app.state.location.clone();
                        self.refresh(app, directory)?;
                        return self.refresh_trash();
                    }
                    Reply::RestoreConflict { .. } => {
                        self.keys.begin_restore_as(id, destination, &name);
                        self.restore_conflict = true;
                        return Ok(());
                    }
                    _ => return Err(unexpected()),
                }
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

    pub(super) fn draw_overlay(
        &self,
        canvas: &mut impl FilesCanvas,
        width: i32,
        height: i32,
        locale: Locale,
    ) {
        let message = |key| {
            crate::localization::text(locale, key)
                .unwrap_or_default()
                .to_owned()
        };
        let (caption, lines) = if self.reconciliation_required {
            (
                "files.error.partial_failure",
                vec![
                    message("files.error.partial_close"),
                    message("files.error.partial_check"),
                ],
            )
        } else if let Some((name, invalid)) = self.keys.name_input() {
            let caption = if invalid {
                "files.error.invalid_name"
            } else if self.restore_conflict {
                "files.error.conflict"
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
        } else if self.has_previous_page || self.has_next_page {
            ("files.owner.page_navigation", Vec::new())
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

fn reconciliation_input_disposition(kind: &SurfaceInputKind) -> InputDisposition {
    match kind {
        SurfaceInputKind::Key {
            code,
            pressed: true,
        } if *code == crate::key_input::ESC => InputDisposition::Close,
        _ => InputDisposition::Unchanged,
    }
}

fn unexpected() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner_channel::{dispatch, encode_message, read_message, MAX_REPLY, MAX_REQUEST};
    use crate::{CapabilityGrant, CapabilityRight, CapabilitySet, FilesService, InMemoryProvider};
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::thread;

    fn key_input(code: u16) -> SurfaceInputEvent {
        SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation: 1,
            sequence: u64::from(code),
            kind: SurfaceInputKind::Key {
                code,
                pressed: true,
            },
        }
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
    fn typed_restore_conflict_opens_the_existing_alternate_name_editor() {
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
            for index in 0..4 {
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
            view.on_input(&mut app, key_input(20)).unwrap(),
            InputDisposition::StateChanged
        );
        assert_eq!(
            view.on_input(&mut app, key_input(28)).unwrap(),
            InputDisposition::StateChanged
        );
        assert!(view.keys.in_trash());
        assert_eq!(view.keys.name_input(), Some(("report.txt", false)));
        assert!(view.restore_conflict);
        assert_eq!(view.trash[0].id, trashed.id);
        assert_eq!(
            view.on_input(&mut app, key_input(28)).unwrap(),
            InputDisposition::StateChanged
        );
        assert!(view.restore_conflict);
        server.join().unwrap();
    }
}
