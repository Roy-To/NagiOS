//! Development-only decoding of the boot runner's initramfs descriptor.

use std::io::Read;

const MAX_DESCRIPTOR_BYTES: u64 = 192;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct JournalSelection {
    pub(crate) attempt: String,
    system_sha256: String,
    pub(crate) mode: JournalMode,
}

impl JournalSelection {
    pub(crate) fn directory_name(&self) -> String {
        format!("c3-identity-trial-{}-{}", self.system_sha256, self.attempt)
    }

    pub(crate) fn durable_readback_message(&self, filesystem_uuid: &str) -> String {
        let mode = match self.mode {
            JournalMode::Trial => "trial",
            JournalMode::Confirmed => "confirmed",
        };
        format!(
            "NAGI_DEV_AB_C3_READBACK system_sha256={} journal_attempt={} mode={mode} data_uuid={filesystem_uuid}",
            self.system_sha256, self.attempt
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum JournalMode {
    Trial,
    Confirmed,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum SelectionError {
    Read,
    Invalid,
    WrongSystem,
}

/// The expected digest comes from the signed metadata of the verified System mount.
pub(crate) fn read_for_system(
    reader: impl Read,
    verified_system_sha256: &str,
) -> Result<JournalSelection, SelectionError> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_DESCRIPTOR_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| SelectionError::Read)?;
    if bytes.len() as u64 > MAX_DESCRIPTOR_BYTES {
        return Err(SelectionError::Invalid);
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| SelectionError::Invalid)?;
    let mut lines = text.split('\n');
    let (Some("nagi-development-ab 1"), Some(system), Some(attempt), Some(mode), Some(""), None) = (
        lines.next(),
        lines.next(),
        lines.next(),
        lines.next(),
        lines.next(),
        lines.next(),
    ) else {
        return Err(SelectionError::Invalid);
    };
    let digest = system
        .strip_prefix("system-sha256=")
        .filter(|value| value.len() == 64 && value.bytes().all(is_lower_hex))
        .ok_or(SelectionError::Invalid)?;
    let attempt = attempt
        .strip_prefix("journal-attempt=")
        .filter(|value| is_attempt_id(value))
        .ok_or(SelectionError::Invalid)?;
    let mode = match mode {
        "mode=trial" => JournalMode::Trial,
        "mode=confirmed" => JournalMode::Confirmed,
        _ => return Err(SelectionError::Invalid),
    };
    if digest != verified_system_sha256 {
        return Err(SelectionError::WrongSystem);
    }
    Ok(JournalSelection {
        attempt: attempt.into(),
        system_sha256: digest.into(),
        mode,
    })
}

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

fn is_attempt_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => byte == b'4',
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => is_lower_hex(byte),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const ATTEMPT: &str = "d938c13a-620d-4bf3-9871-56c4c1fa377d";

    fn input(mode: &str) -> String {
        format!(
            "nagi-development-ab 1\nsystem-sha256={DIGEST}\njournal-attempt={ATTEMPT}\nmode={mode}\n"
        )
    }

    #[test]
    fn decodes_current_trial_and_reopened_confirmed_journal() {
        for (mode, expected) in [
            ("trial", JournalMode::Trial),
            ("confirmed", JournalMode::Confirmed),
        ] {
            let parsed = read_for_system(input(mode).as_bytes(), DIGEST).unwrap();
            assert_eq!(parsed.attempt, ATTEMPT);
            assert_eq!(
                parsed.directory_name(),
                format!("c3-identity-trial-{DIGEST}-{ATTEMPT}")
            );
            assert_eq!(parsed.mode, expected);
            let data_uuid = "675f8a0e-2d74-4c5a-ad9d-dd5ad8f20c12";
            assert_eq!(
                parsed.durable_readback_message(data_uuid),
                format!("NAGI_DEV_AB_C3_READBACK system_sha256={DIGEST} journal_attempt={ATTEMPT} mode={mode} data_uuid={data_uuid}")
            );
        }
    }

    #[test]
    fn rejects_a_different_verified_system() {
        assert_eq!(
            read_for_system(input("trial").as_bytes(), &"b".repeat(64)),
            Err(SelectionError::WrongSystem)
        );
    }

    #[test]
    fn rejects_noncatalog_input_shapes_and_unbounded_reads() {
        let valid = input("trial");
        for invalid in [
            input("shared"),
            valid.replace(ATTEMPT, "../shared"),
            valid.replace(ATTEMPT, "d938c13a-620d-0bf3-9871-56c4c1fa377d"),
            valid.replace(DIGEST, &DIGEST.to_uppercase()),
            valid.trim_end().into(),
            format!("{valid}mode=confirmed\n"),
            "x".repeat(193),
        ] {
            assert_eq!(
                read_for_system(invalid.as_bytes(), DIGEST),
                Err(SelectionError::Invalid)
            );
        }
        assert_eq!(
            read_for_system(std::io::repeat(b'x'), DIGEST),
            Err(SelectionError::Invalid)
        );
    }
}
