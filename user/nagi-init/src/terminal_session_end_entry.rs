//! Boot-test inputs for Terminal's Session end (P4b of
//! `docs/architecture/terminal-0.2-launch-design.md`).
//!
//! Only PID 1 built with `--cfg linux_dev_terminal_session_end` contains them.
//! No product or release build sets it. Even then nothing happens unless the
//! kernel command line names one entry.

use nagi_profile_volume_notes_owner::{AppStorageKind, AppStorageOwners};

const ARGUMENT: &str = "nagi.dev_terminal_session_end=";

/// F12. Terminal gives it no meaning, so a test cannot press it by accident
/// while typing commands.
pub(crate) const REVOKE_KEY: u16 = 88;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Entry {
    /// F12 in an open Terminal revokes the signed-in Session.
    RevokeWhileOpen,
    /// Sign-out finds that Terminal's storage could not be ended.
    FailStorageEnd,
}

#[cfg(linux_dev_terminal_session_end)]
pub(crate) fn selected() -> std::io::Result<Option<Entry>> {
    parse(&std::fs::read_to_string("/proc/cmdline")?).map_err(std::io::Error::other)
}

pub(crate) fn parse(command_line: &str) -> Result<Option<Entry>, &'static str> {
    let mut selected = None;
    for value in command_line
        .split_ascii_whitespace()
        .filter_map(|argument| argument.strip_prefix(ARGUMENT))
    {
        let entry = match value {
            "revoke-while-open" => Entry::RevokeWhileOpen,
            "fail-storage-end" => Entry::FailStorageEnd,
            _ => return Err("unknown Terminal Session end entry"),
        };
        if selected.replace(entry).is_some() {
            return Err("duplicate Terminal Session end entry");
        }
    }
    Ok(selected)
}

/// The revocation for one opened app. It only ends the Session: noticing that
/// and cleaning up stay with the product code under test.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum RevokeWhileOpen {
    Off,
    Armed,
    Requested,
}

impl RevokeWhileOpen {
    pub(crate) fn new(entry: Option<Entry>, app_is_terminal: bool) -> Self {
        if app_is_terminal && entry == Some(Entry::RevokeWhileOpen) {
            Self::Armed
        } else {
            Self::Off
        }
    }

    /// Whether this key belongs to the test and must not reach the app.
    pub(crate) fn takes_key(&mut self, code: u16, pressed: bool) -> bool {
        if *self == Self::Off || code != REVOKE_KEY {
            return false;
        }
        if pressed {
            *self = Self::Requested;
        }
        true
    }

    /// Revoke once after the key. A refused attempt, such as one during an app
    /// frame, is repeated on the next call.
    pub(crate) fn run(&mut self, revoke: impl FnOnce() -> bool) -> bool {
        if *self != Self::Requested || !revoke() {
            return false;
        }
        *self = Self::Off;
        true
    }
}

/// Leave Terminal's owner as a failed end leaves it: ended and detached, and
/// not replaced for the next Session. The attachment itself is closed, so the
/// test input never keeps storage open.
pub(crate) fn end_only_terminal(owners: &mut AppStorageOwners) {
    for owner in owners.owners_mut() {
        if owner.kind() == AppStorageKind::Terminal {
            let _ = owner.end();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_profile_volume_notes_owner::ProfileVolumeNotesOwnerStatus::{Ended, Pending};

    #[test]
    fn an_entry_is_chosen_only_by_its_exact_argument() {
        for command_line in [
            "",
            "console=ttyS0 quiet",
            "nagi.dev_ws10=revoke-session",
            "xnagi.dev_terminal_session_end=revoke-while-open",
        ] {
            assert_eq!(parse(command_line), Ok(None), "{command_line}");
        }
        assert_eq!(
            parse("quiet nagi.dev_terminal_session_end=revoke-while-open\n"),
            Ok(Some(Entry::RevokeWhileOpen))
        );
        assert_eq!(
            parse("nagi.dev_terminal_session_end=fail-storage-end quiet"),
            Ok(Some(Entry::FailStorageEnd))
        );
    }

    #[test]
    fn a_wrong_or_repeated_entry_is_an_error() {
        for command_line in [
            "nagi.dev_terminal_session_end=",
            "nagi.dev_terminal_session_end=revoke",
            "nagi.dev_terminal_session_end=fail-storage-end nagi.dev_terminal_session_end=fail-storage-end",
            "nagi.dev_terminal_session_end=fail-storage-end nagi.dev_terminal_session_end=revoke-while-open",
        ] {
            assert!(parse(command_line).is_err(), "{command_line}");
        }
    }

    #[test]
    fn only_an_open_terminal_with_the_entry_can_revoke() {
        for (entry, app_is_terminal) in [
            (None, true),
            (Some(Entry::FailStorageEnd), true),
            (Some(Entry::RevokeWhileOpen), false),
        ] {
            let mut revoke = RevokeWhileOpen::new(entry, app_is_terminal);
            assert!(!revoke.takes_key(REVOKE_KEY, true));
            assert!(!revoke.run(|| panic!("revoked without the entry")));
        }
    }

    #[test]
    fn the_key_revokes_once_and_other_keys_reach_terminal() {
        let mut revoke = RevokeWhileOpen::new(Some(Entry::RevokeWhileOpen), true);
        assert!(!revoke.takes_key(30, true));
        assert!(revoke.takes_key(REVOKE_KEY, false));
        assert!(!revoke.run(|| panic!("revoked before the key")));

        assert!(revoke.takes_key(REVOKE_KEY, true));
        assert!(revoke.run(|| true));
        assert!(!revoke.run(|| panic!("revoked twice")));
    }

    #[test]
    fn a_refused_revocation_is_tried_again() {
        let mut revoke = RevokeWhileOpen::new(Some(Entry::RevokeWhileOpen), true);
        assert!(revoke.takes_key(REVOKE_KEY, true));
        assert!(!revoke.run(|| false));
        assert!(revoke.run(|| true));
    }

    #[test]
    fn only_terminal_is_refused_after_the_next_sign_out() {
        fn assert_only_terminal_ended(owners: &mut AppStorageOwners) {
            assert!(owners.terminal_is_refused());
            for owner in owners.owners_mut() {
                let expected = if owner.kind() == AppStorageKind::Terminal {
                    Ended
                } else {
                    Pending
                };
                assert_eq!(owner.status(), expected, "{:?}", owner.kind());
            }
            assert_eq!(owners.user_files().status(), Pending);
        }

        let mut owners = AppStorageOwners::pending();
        end_only_terminal(&mut owners);
        assert_only_terminal_ended(&mut owners);
        for _ in 0..2 {
            owners.end_for_next_session().unwrap();
            assert_only_terminal_ended(&mut owners);
        }
    }
}
