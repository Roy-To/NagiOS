//! The fixed command table. A word that is not in this table is never run:
//! there is no PATH search and no execution of a file named by a path.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandId {
    Help,
    Echo,
    Clear,
    History,
    Exit,
    Pwd,
    Cd,
    Ls,
    Cat,
    Mkdir,
    Touch,
    Cp,
    Mv,
    Rm,
    NagiVersion,
    NagiSession,
    NagiPermissionList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// Terminal's screen and in-memory history only.
    Basic,
    /// Terminal's own storage area only.
    Workspace,
    /// Read through public service contracts with Terminal's own permissions.
    Diagnostics,
}

/// How a command is confirmed before it changes anything (`TERM-009`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    None,
    ConfirmAlways,
    ConfirmOnOverwrite,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub id: CommandId,
    /// The command words, separated by one space (`nagi permission list`).
    pub name: &'static str,
    pub category: Category,
    pub risk: Risk,
    /// `--json` is accepted only by diagnostics commands.
    pub json: bool,
    pub summary_key: &'static str,
}

const fn spec(
    id: CommandId,
    name: &'static str,
    category: Category,
    risk: Risk,
    summary_key: &'static str,
) -> CommandSpec {
    let json = matches!(category, Category::Diagnostics);
    CommandSpec {
        id,
        name,
        category,
        risk,
        json,
        summary_key,
    }
}

use Category::{Basic, Diagnostics, Workspace};
use CommandId as C;

pub const COMMANDS: &[CommandSpec] = &[
    spec(C::Help, "help", Basic, Risk::None, "terminal.summary.help"),
    spec(C::Echo, "echo", Basic, Risk::None, "terminal.summary.echo"),
    spec(
        C::Clear,
        "clear",
        Basic,
        Risk::None,
        "terminal.summary.clear",
    ),
    spec(
        C::History,
        "history",
        Basic,
        Risk::None,
        "terminal.summary.history",
    ),
    spec(C::Exit, "exit", Basic, Risk::None, "terminal.summary.exit"),
    spec(C::Pwd, "pwd", Workspace, Risk::None, "terminal.summary.pwd"),
    spec(C::Cd, "cd", Workspace, Risk::None, "terminal.summary.cd"),
    spec(C::Ls, "ls", Workspace, Risk::None, "terminal.summary.ls"),
    spec(C::Cat, "cat", Workspace, Risk::None, "terminal.summary.cat"),
    spec(
        C::Mkdir,
        "mkdir",
        Workspace,
        Risk::None,
        "terminal.summary.mkdir",
    ),
    spec(
        C::Touch,
        "touch",
        Workspace,
        Risk::None,
        "terminal.summary.touch",
    ),
    spec(
        C::Cp,
        "cp",
        Workspace,
        Risk::ConfirmOnOverwrite,
        "terminal.summary.cp",
    ),
    spec(
        C::Mv,
        "mv",
        Workspace,
        Risk::ConfirmOnOverwrite,
        "terminal.summary.mv",
    ),
    spec(
        C::Rm,
        "rm",
        Workspace,
        Risk::ConfirmAlways,
        "terminal.summary.rm",
    ),
    spec(
        C::NagiVersion,
        "nagi version",
        Diagnostics,
        Risk::None,
        "terminal.summary.nagi_version",
    ),
    spec(
        C::NagiSession,
        "nagi session",
        Diagnostics,
        Risk::None,
        "terminal.summary.nagi_session",
    ),
    spec(
        C::NagiPermissionList,
        "nagi permission list",
        Diagnostics,
        Risk::None,
        "terminal.summary.nagi_permission_list",
    ),
];

pub enum Lookup<'a> {
    Found {
        spec: &'static CommandSpec,
        args: &'a [String],
    },
    Unknown,
}

/// Finds the longest table entry whose words exactly start `words`.
pub fn lookup(words: &[String]) -> Lookup<'_> {
    let mut best: Option<(&'static CommandSpec, usize)> = None;
    for spec in COMMANDS {
        let count = spec.name.split(' ').count();
        let matches = words.len() >= count && spec.name.split(' ').zip(words).all(|(a, b)| a == b);
        if matches && best.is_none_or(|(_, n)| count > n) {
            best = Some((spec, count));
        }
    }
    match best {
        Some((spec, count)) => Lookup::Found {
            spec,
            args: &words[count..],
        },
        None => Lookup::Unknown,
    }
}
