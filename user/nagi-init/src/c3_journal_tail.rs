//! Decide whether the bytes after the last valid record are one record whose
//! append did not finish (#1119).
//!
//! Only missing length qualifies. Bytes that are all present but wrong, bytes
//! that no append could have started, and anything longer than one record are
//! damage, and the journal stays unreadable.
//!
//! The declared scope length says how long the record should be, and it can be
//! damaged together with the checksum. So it is believed only where the rest of
//! the record agrees with it: the kind, the scope's own fields, the place of
//! the boot ID and the part of the checksum that is there.

use super::{
    BOOT_JOURNAL_VERSION, CHECKSUM_LEN, HEADER_LEN, JOURNAL_MAGIC, JOURNAL_VERSION,
    MAX_SCOPE_FIELD_LEN, MAX_SCOPE_SNAPSHOT_LEN, MAX_SERVICE_ID_LEN, V5_EXTENSION_HEADER_LEN,
    V5_LAUNCH_EVIDENCE_LEN,
};
use sha2::{Digest, Sha256};

const BOOT_ID_LEN: usize = 16;
/// No unfinished record is this long.
pub(super) const MAX_RECORD_LEN: usize = HEADER_LEN
    + MAX_SERVICE_ID_LEN
    + V5_EXTENSION_HEADER_LEN
    + MAX_SCOPE_SNAPSHOT_LEN
    + BOOT_ID_LEN
    + CHECKSUM_LEN;

/// True when `tail` is a proper prefix of the record with `revision`.
/// `last_boot` is the boot that wrote the record before it.
pub(super) fn is_cut_short(
    tail: &[u8],
    service_id: &str,
    revision: u64,
    last_boot: &[u8; BOOT_ID_LEN],
) -> bool {
    let magic = tail.len().min(JOURNAL_MAGIC.len());
    if tail.is_empty() || tail[..magic] != JOURNAL_MAGIC[..magic] {
        return false;
    }
    // A damaged length can swallow a later record. Match its header, since
    // the same magic bytes can occur inside a scope digest or a checksum.
    if tail[1..]
        .windows(JOURNAL_MAGIC.len())
        .enumerate()
        .any(|(at, bytes)| {
            bytes == JOURNAL_MAGIC && looks_like_later_header(&tail[at + 1..], service_id, revision)
        })
    {
        return false;
    }
    let boot_id_len = match tail.get(8) {
        None => return true,
        Some(&BOOT_JOURNAL_VERSION) => BOOT_ID_LEN,
        Some(&JOURNAL_VERSION) => 0,
        Some(_) => return false,
    };
    // Kinds are Intent to PriorBootClearedWithClaim. A genesis record (4) is
    // only ever the first one.
    let possible_states = match tail.get(9) {
        None => return true,
        Some(1 | 2) => 1..=3,
        Some(3) => 0..=0,
        Some(5 | 6) => 2..=2,
        Some(_) => return false,
    };
    if tail
        .get(10)
        .is_some_and(|state| !possible_states.contains(state))
    {
        return false;
    }
    let service_id_len = (service_id.len() as u16).to_le_bytes();
    let service_id_end = HEADER_LEN + service_id.len();
    if !agrees(tail, 11, &service_id_len)
        || !agrees(tail, 13, &revision.to_le_bytes())
        || !agrees(tail, HEADER_LEN, service_id.as_bytes())
    {
        return false;
    }

    let scope_len_at = service_id_end + V5_LAUNCH_EVIDENCE_LEN;
    let scope_at = service_id_end + V5_EXTENSION_HEADER_LEN;
    let Some(scope_len) = tail.get(scope_len_at..scope_at) else {
        return true;
    };
    let scope_len = u32::from_le_bytes([scope_len[0], scope_len[1], scope_len[2], scope_len[3]]);
    let scope_len = scope_len as usize;
    let body_end = scope_at + scope_len + boot_id_len;
    if scope_len > MAX_SCOPE_SNAPSHOT_LEN || tail.len() >= body_end + CHECKSUM_LEN {
        return false;
    }

    // Reservations and prior-boot clears never carry a scope. Launch evidence
    // always comes with one, and without evidence only a quarantine may.
    let scope_allowed = match (tail[9], tail[service_id_end]) {
        (1 | 2, 0) => scope_len == 0 || (boot_id_len != 0 && tail[10] == 3),
        (1 | 2, 1 | 2) => scope_len != 0,
        (_, 0) => scope_len == 0,
        _ => false,
    };
    let after_header = &tail[scope_at..];
    let scope = &after_header[..scope_len.min(after_header.len())];
    let boot_id_at = after_header
        .windows(BOOT_ID_LEN)
        .position(|bytes| bytes == last_boot);
    if !scope_allowed
        || (scope_len != 0 && !scope_fields_fit(scope, scope_len))
        || boot_id_at.is_some_and(|at| at != scope_len)
    {
        return false;
    }
    tail.len() <= body_end || Sha256::digest(&tail[..body_end]).starts_with(&tail[body_end..])
}

fn looks_like_later_header(bytes: &[u8], service_id: &str, revision: u64) -> bool {
    if !matches!(bytes.get(8), Some(&JOURNAL_VERSION | &BOOT_JOURNAL_VERSION)) {
        return false;
    }
    let state_matches = match (bytes.get(9), bytes.get(10)) {
        (Some(1 | 2), Some(1..=3)) | (Some(3), Some(0)) | (Some(5 | 6), Some(2)) => true,
        _ => false,
    };
    let Some(found_revision) = bytes.get(13..21) else {
        return false;
    };
    state_matches
        && agrees(bytes, 11, &(service_id.len() as u16).to_le_bytes())
        && u64::from_le_bytes(found_revision.try_into().expect("eight revision bytes")) > revision
        && agrees(bytes, HEADER_LEN, service_id.as_bytes())
}

/// Whether the scope fields present in `scope` can add up to `scope_len` bytes.
/// Every text field carries its own length, so a whole scope has one length.
fn scope_fields_fit(scope: &[u8], scope_len: usize) -> bool {
    // Fixed bytes after each text field, as `encode_scope_snapshot` writes them:
    // principal, caller context, role, package, entry.
    const FIXED_AFTER: [usize; 5] = [0, 8, 1 + 8, 8, 32 + 32 + 8 + 4 + 4];
    let mut at = 0;
    for (index, fixed) in FIXED_AFTER.iter().enumerate() {
        let Some(length) = scope.get(at..at + 2) else {
            let least: usize = FIXED_AFTER[index..].iter().map(|fixed| 3 + fixed).sum();
            return at + least <= scope_len;
        };
        let length = usize::from(u16::from_le_bytes([length[0], length[1]]));
        if length == 0 || length > MAX_SCOPE_FIELD_LEN {
            return false;
        }
        at += 2 + length + fixed;
    }
    at == scope_len
}

/// Compare the part of `expected` that `tail` reaches.
fn agrees(tail: &[u8], at: usize, expected: &[u8]) -> bool {
    tail.iter()
        .skip(at)
        .zip(expected)
        .all(|(found, expected)| found == expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE: &str = "nagi.test";

    const BOOT: [u8; BOOT_ID_LEN] = [9; BOOT_ID_LEN];
    const SCOPE_LEN_AT: usize = HEADER_LEN + SERVICE.len() + V5_LAUNCH_EVIDENCE_LEN;

    fn cut_short(tail: &[u8]) -> bool {
        is_cut_short(tail, SERVICE, 5, &BOOT)
    }

    fn scope() -> Vec<u8> {
        let mut bytes = Vec::new();
        for (text, fixed) in [
            ("service:fixture", 0),
            ("caller_fixture", 8),
            ("system_service", 9),
            ("org.nagi.fixture", 8),
            ("bin/fixture-service", 80),
        ] {
            bytes.extend((text.len() as u16).to_le_bytes());
            bytes.extend(text.as_bytes());
            bytes.resize(bytes.len() + fixed, 7);
        }
        bytes
    }

    fn record(version: u8, kind: u8, revision: u64, scope: &[u8]) -> Vec<u8> {
        let state = [0, 1, 1, 0, 0, 2, 2][usize::from(kind)];
        record_in_state(version, kind, state, revision, scope)
    }

    fn record_in_state(version: u8, kind: u8, state: u8, revision: u64, scope: &[u8]) -> Vec<u8> {
        let mut bytes = JOURNAL_MAGIC.to_vec();
        bytes.extend([version, kind, state]);
        bytes.extend((SERVICE.len() as u16).to_le_bytes());
        bytes.extend(revision.to_le_bytes());
        bytes.resize(HEADER_LEN, 3);
        bytes.extend(SERVICE.as_bytes());
        bytes.push(u8::from(!scope.is_empty() && state != 3));
        bytes.resize(SCOPE_LEN_AT, 0);
        bytes.extend((scope.len() as u32).to_le_bytes());
        bytes.extend(scope);
        if version == BOOT_JOURNAL_VERSION {
            bytes.extend(BOOT);
        }
        let checksum: [u8; CHECKSUM_LEN] = Sha256::digest(&bytes).into();
        bytes.extend(checksum);
        bytes
    }

    /// One record of every shape PID 1 appends after the first record.
    fn records() -> Vec<Vec<u8>> {
        let mut records = vec![
            record(JOURNAL_VERSION, 1, 5, &[]),
            record(JOURNAL_VERSION, 2, 5, &scope()),
            record_in_state(BOOT_JOURNAL_VERSION, 2, 3, 5, &[]),
            record_in_state(BOOT_JOURNAL_VERSION, 2, 3, 5, &scope()),
        ];
        for kind in [1, 2, 3, 5, 6] {
            records.push(record(BOOT_JOURNAL_VERSION, kind, 5, &[]));
        }
        for kind in [1, 2] {
            records.push(record(BOOT_JOURNAL_VERSION, kind, 5, &scope()));
        }
        records
    }

    #[test]
    fn every_proper_prefix_is_cut_short_and_the_whole_record_is_not() {
        for whole in records() {
            assert!(!cut_short(&[]));
            for length in 1..whole.len() {
                assert!(cut_short(&whole[..length]), "{length} of {whole:?}");
            }
            assert!(!cut_short(&whole));
        }
    }

    #[test]
    fn a_complete_record_with_any_damaged_byte_is_not_cut_short() {
        for whole in records() {
            for at in 0..whole.len() {
                for bit in 0..8 {
                    let mut damaged = whole.clone();
                    damaged[at] ^= 1 << bit;
                    assert!(!cut_short(&damaged), "byte {at} bit {bit}");
                }
            }
        }
    }

    #[test]
    fn a_complete_record_with_a_damaged_length_and_checksum_is_not_cut_short() {
        for whole in records() {
            let checksum_at = whole.len() - CHECKSUM_LEN;
            for length in (0..1024).chain([MAX_SCOPE_SNAPSHOT_LEN as u32]) {
                for damage in [checksum_at..checksum_at + 1, checksum_at..whole.len()] {
                    let mut damaged = whole.clone();
                    damaged[SCOPE_LEN_AT..][..4].copy_from_slice(&length.to_le_bytes());
                    damaged[damage].iter_mut().for_each(|byte| *byte ^= 0x80);
                    assert!(!cut_short(&damaged), "length {length} of {whole:?}");
                    // The first record of a boot follows one of another boot, so
                    // its boot ID is not known. It is never a quarantine.
                    if whole[10] != 3 {
                        assert!(!is_cut_short(&damaged, SERVICE, 5, &[4; BOOT_ID_LEN]));
                    }
                }
            }
        }
    }

    #[test]
    fn a_length_that_also_agrees_with_a_damaged_scope_is_not_believed() {
        let mut damaged = record(BOOT_JOURNAL_VERSION, 1, 5, &scope());
        let scope_at = SCOPE_LEN_AT + 4;
        let entry_len_at = scope_at + scope().len() - 80 - "bin/fixture-service".len() - 2;
        damaged[SCOPE_LEN_AT] += 40;
        damaged[entry_len_at] += 40;
        *damaged.last_mut().unwrap() ^= 0x80;
        assert!(!cut_short(&damaged));
    }

    #[test]
    fn a_cut_checksum_must_match_as_far_as_it_goes() {
        for whole in records() {
            let mut damaged = whole[..whole.len() - 1].to_vec();
            damaged[whole.len() - CHECKSUM_LEN] ^= 1;
            assert!(!cut_short(&damaged));
        }
    }

    #[test]
    fn a_cut_scope_with_magic_inside_a_digest_is_still_an_unfinished_record() {
        let mut scope = scope();
        let digest_at = scope.len() - 80;
        scope[digest_at..digest_at + JOURNAL_MAGIC.len()].copy_from_slice(JOURNAL_MAGIC);
        let whole = record(BOOT_JOURNAL_VERSION, 1, 5, &scope);
        let scope_at = SCOPE_LEN_AT + 4;
        for end in scope_at + digest_at + JOURNAL_MAGIC.len()..whole.len() {
            assert!(cut_short(&whole[..end]), "prefix length {end}");
        }

        // A later header can begin at that same offset even if the current
        // record's length claims the offset is inside the digest.
        let mut damaged = whole[..scope_at + digest_at].to_vec();
        damaged.extend_from_slice(&record(BOOT_JOURNAL_VERSION, 1, 6, &[])[..HEADER_LEN]);
        assert!(!cut_short(&damaged));
    }

    #[test]
    fn a_damaged_length_does_not_swallow_the_records_after_it() {
        let mut bytes = record(BOOT_JOURNAL_VERSION, 1, 5, &scope());
        bytes[SCOPE_LEN_AT + 1] = 0x20;
        for revision in 6..9 {
            bytes.extend(record(BOOT_JOURNAL_VERSION, 1, revision, &scope()));
            assert!(!cut_short(&bytes));
        }
    }

    #[test]
    fn a_state_its_kind_never_has_is_not_cut_short() {
        for kind in [1, 2, 3, 5, 6] {
            for state in 0..=4 {
                let possible = match kind {
                    1 | 2 => matches!(state, 1..=3),
                    3 => state == 0,
                    _ => state == 2,
                };
                let mut tail = JOURNAL_MAGIC.to_vec();
                tail.extend([BOOT_JOURNAL_VERSION, kind, state]);
                assert_eq!(cut_short(&tail), possible, "kind {kind} state {state}");
            }
        }
    }

    #[test]
    fn bytes_no_append_could_have_started_are_not_cut_short() {
        let whole = record(BOOT_JOURNAL_VERSION, 1, 5, &scope());
        let prefix = &whole[..150];
        assert!(!is_cut_short(prefix, SERVICE, 6, &BOOT), "wrong revision");
        assert!(
            !is_cut_short(prefix, "nagi.tesu", 5, &BOOT),
            "other service"
        );
        assert!(!cut_short(&[0; 62]), "zeros");
        let genesis = record(JOURNAL_VERSION, 4, 5, &[]);
        assert!(!cut_short(&genesis[..62]), "genesis");
        let mut two = whole.clone();
        two.extend(&whole[..62]);
        assert!(!cut_short(&two), "more than one record");
    }
}
