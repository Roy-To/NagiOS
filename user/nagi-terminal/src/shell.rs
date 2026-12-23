//! Workspace commands (design §2.2–2.4, §5.2). They act only on logical paths
//! inside Terminal's own area and confirm before deleting or replacing.

use crate::commands::CommandId;
use crate::messages::format;
use crate::terminal::{Outcome, Pending, Terminal};
use crate::workspace::{resolve, EntryKind, Workspace, WorkspaceError, LIST_LIMIT, READ_LIMIT};

impl Terminal {
    pub(crate) fn run_workspace(&mut self, id: CommandId, args: &[String]) -> Outcome {
        let workspace = self.workspace.take().expect("checked by the caller");
        let outcome = self.workspace_command(workspace.as_ref(), id, args);
        self.workspace = Some(workspace);
        outcome
    }

    fn workspace_command(&mut self, ws: &dyn Workspace, id: CommandId, args: &[String]) -> Outcome {
        let name = crate::commands::COMMANDS
            .iter()
            .find(|spec| spec.id == id)
            .expect("in table")
            .name;
        let arity_ok = match id {
            CommandId::Pwd => args.is_empty(),
            CommandId::Cd | CommandId::Ls => args.len() <= 1,
            CommandId::Cp | CommandId::Mv => args.len() == 2,
            _ => !args.is_empty(),
        };
        if !arity_ok {
            self.error(&format(
                self.locale(),
                "terminal.workspace.wrong_operands",
                name,
            ));
            return Outcome::Failed;
        }
        let mut paths = Vec::new();
        for arg in args {
            match resolve(&self.cwd, arg) {
                Ok(path) => paths.push(path),
                Err(error) => return self.fail(arg, error),
            }
        }
        match id {
            CommandId::Pwd => {
                let cwd = self.cwd.clone();
                self.output(&cwd);
                Outcome::Succeeded
            }
            CommandId::Cd => {
                let target = paths.pop().unwrap_or_else(|| "/".to_owned());
                match ws.kind(&target) {
                    Ok(Some(EntryKind::Directory)) => {
                        self.cwd = target;
                        Outcome::Succeeded
                    }
                    Ok(Some(_)) => self.fail(&target, WorkspaceError::NotADirectory),
                    Ok(None) => self.fail(&target, WorkspaceError::NotFound),
                    Err(error) => self.fail(&target, error),
                }
            }
            CommandId::Ls => self.list(ws, paths.pop().unwrap_or_else(|| self.cwd.clone())),
            CommandId::Cat => self.each(&paths, |t, path| {
                let (bytes, more) = ws.read(path)?;
                let text = String::from_utf8_lossy(&bytes);
                t.output(text.strip_suffix('\n').unwrap_or(&text));
                if more {
                    t.notice_with("terminal.workspace.cat_truncated", &READ_LIMIT.to_string());
                }
                Ok(())
            }),
            CommandId::Mkdir => self.each(&paths, |_, path| ws.create_dir(path)),
            CommandId::Touch => self.each(&paths, |_, path| ws.create_file(path)),
            CommandId::Rm => {
                for path in &paths {
                    match ws.kind(path) {
                        Ok(Some(EntryKind::Directory)) => {
                            return self.fail(path, WorkspaceError::IsADirectory)
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => return self.fail(path, WorkspaceError::NotFound),
                        Err(error) => return self.fail(path, error),
                    }
                }
                let mut targets: Vec<String> = Vec::new();
                for path in paths {
                    if !targets.contains(&path) {
                        targets.push(path);
                    }
                }
                if let [only] = targets.as_slice() {
                    let only = only.clone();
                    return self.confirm(
                        "terminal.confirm.delete",
                        &only,
                        Pending::Remove(targets),
                    );
                }
                // One target per line, so a name with ", " cannot look like two.
                for target in &targets {
                    self.output(target);
                }
                let count = targets.len().to_string();
                self.confirm(
                    "terminal.confirm.delete_many",
                    &count,
                    Pending::Remove(targets),
                )
            }
            CommandId::Cp | CommandId::Mv => {
                let (from, to) = (paths[0].clone(), paths[1].clone());
                self.transfer(ws, id == CommandId::Cp, from, to)
            }
            _ => unreachable!("only workspace commands reach here"),
        }
    }

    fn list(&mut self, ws: &dyn Workspace, path: String) -> Outcome {
        match ws.kind(&path) {
            Ok(Some(EntryKind::Directory)) => {}
            Ok(Some(_)) => {
                let name = path.rsplit('/').next().unwrap_or_default().to_owned();
                self.output(&name);
                return Outcome::Succeeded;
            }
            Ok(None) => return self.fail(&path, WorkspaceError::NotFound),
            Err(error) => return self.fail(&path, error),
        }
        match ws.list(&path) {
            Ok((entries, more)) => {
                for (name, kind) in entries {
                    let suffix = if kind == EntryKind::Directory {
                        "/"
                    } else {
                        ""
                    };
                    self.output(&format!("{name}{suffix}"));
                }
                if more {
                    self.notice_with("terminal.workspace.ls_truncated", &LIST_LIMIT.to_string());
                }
                Outcome::Succeeded
            }
            Err(error) => self.fail(&path, error),
        }
    }

    fn transfer(
        &mut self,
        ws: &dyn Workspace,
        copy: bool,
        from: String,
        mut to: String,
    ) -> Outcome {
        match ws.kind(&from) {
            Ok(Some(EntryKind::Directory)) if copy => {
                return self.fail(&from, WorkspaceError::IsADirectory)
            }
            Ok(Some(EntryKind::Other)) if copy => {
                return self.fail(&from, WorkspaceError::NotAFile)
            }
            Ok(Some(_)) => {}
            Ok(None) => return self.fail(&from, WorkspaceError::NotFound),
            Err(error) => return self.fail(&from, error),
        }
        let existing = match ws.kind(&to) {
            Ok(Some(EntryKind::Directory)) => {
                let name = from.rsplit('/').next().unwrap_or_default();
                to = if to == "/" {
                    format!("/{name}")
                } else {
                    format!("{to}/{name}")
                };
                match ws.kind(&to) {
                    Ok(kind) => kind,
                    Err(error) => return self.fail(&to, error),
                }
            }
            Ok(kind) => kind,
            Err(error) => return self.fail(&to, error),
        };
        if from == to {
            self.error(&format(self.locale(), "terminal.workspace.same_path", &to));
            return Outcome::Failed;
        }
        if existing.is_some() {
            match ws.same_file(&from, &to) {
                Ok(true) => return self.fail(&to, WorkspaceError::SameFile),
                Ok(false) => {}
                Err(error) => return self.fail(&to, error),
            }
        }
        let pending = if copy {
            Pending::Copy {
                from,
                to: to.clone(),
            }
        } else {
            Pending::Move {
                from,
                to: to.clone(),
            }
        };
        match existing {
            Some(EntryKind::Directory) => self.fail(&to, WorkspaceError::IsADirectory),
            Some(_) => self.confirm("terminal.confirm.replace", &to, pending),
            None => self.execute(ws, pending),
        }
    }

    /// Runs a step after the user typed `y`.
    pub(crate) fn run_pending(&mut self, pending: Pending) -> Outcome {
        let workspace = self
            .workspace
            .take()
            .expect("pending steps need a workspace");
        let outcome = self.execute(workspace.as_ref(), pending);
        self.workspace = Some(workspace);
        outcome
    }

    fn execute(&mut self, ws: &dyn Workspace, pending: Pending) -> Outcome {
        match &pending {
            Pending::Remove(paths) => self.each(paths, |_, path| ws.remove_file(path)),
            Pending::Move { from, to } => match ws.rename(from, to) {
                Ok(()) => {
                    // Keep the current location when its folder moved.
                    if self.cwd == *from {
                        self.cwd = to.clone();
                    } else if let Some(rest) = self.cwd.strip_prefix(&format!("{from}/")) {
                        self.cwd = format!("{to}/{rest}");
                    }
                    Outcome::Succeeded
                }
                Err(error) => self.fail(from, error),
            },
            Pending::Copy { from, to } => match ws.copy_file(from, to) {
                Ok(()) => Outcome::Succeeded,
                Err(WorkspaceError::Failed) => {
                    // The destination may hold part of the copy; say so (design §5.2).
                    self.error(&format(
                        self.locale(),
                        "terminal.workspace.copy_incomplete",
                        to,
                    ));
                    Outcome::Failed
                }
                Err(WorkspaceError::SameFile) => self.fail(to, WorkspaceError::SameFile),
                Err(error) => self.fail(from, error),
            },
        }
    }

    /// Runs `step` for each path, reporting each failure; succeeds only if all did.
    fn each(
        &mut self,
        paths: &[String],
        mut step: impl FnMut(&mut Self, &str) -> Result<(), WorkspaceError>,
    ) -> Outcome {
        let mut outcome = Outcome::Succeeded;
        for path in paths {
            if let Err(error) = step(self, path) {
                outcome = self.fail(path, error);
            }
        }
        outcome
    }

    fn fail(&mut self, path: &str, error: WorkspaceError) -> Outcome {
        let key = match error {
            WorkspaceError::NotFound => "terminal.workspace.not_found",
            WorkspaceError::NotADirectory => "terminal.workspace.not_a_directory",
            WorkspaceError::IsADirectory => "terminal.workspace.is_a_directory",
            WorkspaceError::AlreadyExists => "terminal.workspace.already_exists",
            WorkspaceError::TooLarge => "terminal.workspace.too_large",
            WorkspaceError::Link => "terminal.workspace.link",
            WorkspaceError::PathTooLong => "terminal.workspace.path_too_long",
            WorkspaceError::NotAFile => "terminal.workspace.not_a_file",
            WorkspaceError::SameFile => "terminal.workspace.same_file",
            WorkspaceError::Failed => "terminal.workspace.failed",
        };
        self.error(&format(self.locale(), key, path));
        Outcome::Failed
    }
}
