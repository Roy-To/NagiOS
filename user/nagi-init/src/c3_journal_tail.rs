//! Decide whether the bytes after the last valid record are one record whose
//! append did not finish (#1119).
//!
//! Only missing length qualifies. Bytes that are all present but wrong, bytes
//! that no append could have started, and anything longer than one record are
//! damage, and the journal stays unreadable.

use super::{
    BOOT_JOURNAL_VERSION, CHECKSUM_LEN, HEADER_LEN, JOURNAL_MAGIC, JOURNAL_VERSION,
    MAX_SCOPE_SNAPSHOT_LEN, MAX_SERVICE_ID_LEN, V5_EXTENSION_HEADER_LEN, V5_LAUNCH_EVIDENCE_LEN,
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
pub(super) fn is_cut_short(tail: &[u8], service_id: &str, revision: u64) -> bool {
    let magic = tail.len().min(JOURNAL_MAGIC.len());
    if tail.is_empty() || tail[..magic] != JOURNAL_MAGIC[..magic] {
        return false;
    }
    // Another record starts further on, so this one is not the last. A damaged
    // length could otherwise make it swallow the records after it.
    if tail[1..]
        .windows(JOURNAL_MAGIC.len())
        .any(|bytes| bytes == JOURNAL_MAGIC)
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
    if tail
        .get(9)
        .is_some_and(|kind| !matches!(kind, 1..=3 | 5..=6))
        || tail.get(10).is_some_and(|state| *state > 3)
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
    let trailer = boot_id_len + CHECKSUM_LEN;
    if scope_len > MAX_SCOPE_SNAPSHOT_LEN || tail.len() >= scope_at + scope_len + trailer {
        return false;
    }
    // A damaged length can make a complete record look short. If the checksum
    // fits once the length matches the bytes present, nothing is missing.
    let Some(present) = tail.len().checked_sub(scope_at + trailer) else {
        return true;
    };
    let (body, checksum) = tail.split_at(tail.len() - CHECKSUM_LEN);
    let mut body = body.to_vec();
    body[scope_len_at..scope_at].copy_from_slice(&(present as u32).to_le_bytes());
    let actual: [u8; CHECKSUM_LEN] = Sha256::digest(&body).into();
    actual != checksum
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

    fn record(version: u8, kind: u8, revision: u64, scope: &[u8]) -> Vec<u8> {
        let mut bytes = JOURNAL_MAGIC.to_vec();
        bytes.extend([version, kind, 1]);
        bytes.extend((SERVICE.len() as u16).to_le_bytes());
        bytes.extend(revision.to_le_bytes());
        bytes.resize(HEADER_LEN, 3);
        bytes.extend(SERVICE.as_bytes());
        bytes.extend([0; V5_LAUNCH_EVIDENCE_LEN]);
        bytes.extend((scope.len() as u32).to_le_bytes());
        bytes.extend(scope);
        if version == BOOT_JOURNAL_VERSION {
            bytes.extend([9; BOOT_ID_LEN]);
        }
        let checksum: [u8; CHECKSUM_LEN] = Sha256::digest(&bytes).into();
        bytes.extend(checksum);
        bytes
    }

    #[test]
    fn every_proper_prefix_is_cut_short_and_the_whole_record_is_not() {
        for version in [JOURNAL_VERSION, BOOT_JOURNAL_VERSION] {
            for scope in [&[][..], &[7; 214]] {
                let whole = record(version, 1, 5, scope);
                assert!(!is_cut_short(&[], SERVICE, 5));
                for length in 1..whole.len() {
                    assert!(is_cut_short(&whole[..length], SERVICE, 5), "{length}");
                }
                assert!(!is_cut_short(&whole, SERVICE, 5));
            }
        }
    }

    #[test]
    fn a_complete_record_with_any_damaged_byte_is_not_cut_short() {
        for scope in [&[][..], &[7; 214]] {
            let whole = record(BOOT_JOURNAL_VERSION, 1, 5, scope);
            for at in 0..whole.len() {
                for bit in 0..8 {
                    let mut damaged = whole.clone();
                    damaged[at] ^= 1 << bit;
                    assert!(!is_cut_short(&damaged, SERVICE, 5), "byte {at} bit {bit}");
                }
            }
        }
    }

    #[test]
    fn a_damaged_length_does_not_swallow_the_records_after_it() {
        let mut bytes = record(BOOT_JOURNAL_VERSION, 1, 5, &[7; 214]);
        let scope_len_at = HEADER_LEN + SERVICE.len() + V5_LAUNCH_EVIDENCE_LEN;
        bytes[scope_len_at + 1] = 0x20;
        for revision in 6..9 {
            bytes.extend(record(BOOT_JOURNAL_VERSION, 1, revision, &[7; 214]));
            assert!(!is_cut_short(&bytes, SERVICE, 5));
        }
    }

    #[test]
    fn bytes_no_append_could_have_started_are_not_cut_short() {
        let whole = record(BOOT_JOURNAL_VERSION, 1, 5, &[7; 214]);
        let prefix = &whole[..150];
        assert!(!is_cut_short(prefix, SERVICE, 6), "wrong revision");
        assert!(!is_cut_short(prefix, "nagi.tesu", 5), "other service");
        assert!(!is_cut_short(&[0; 62], SERVICE, 5), "zeros");
        let genesis = record(JOURNAL_VERSION, 4, 5, &[]);
        assert!(!is_cut_short(&genesis[..62], SERVICE, 5), "genesis");
        let mut two = whole.clone();
        two.extend(&whole[..62]);
        assert!(!is_cut_short(&two, SERVICE, 5), "more than one record");
    }
}
